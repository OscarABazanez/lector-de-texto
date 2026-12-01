//! OCR local con PaddleOCR PP-OCRv6 small (un solo modelo para japonés, chino, inglés, español y
//! otras ~40 lenguas latinas) sobre ONNX Runtime. Detector DB → rectángulos girados por línea →
//! reconocedor CTC. Mismo pre y posproceso que RapidOCR, con los ajustes medidos en Lector.

use std::path::Path;

use anyhow::{bail, Context, Result};
use image::{Rgb, RgbImage, RgbaImage};
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::Tensor;

use super::geom::{self, RotRect};
use super::models;

/// Una línea de texto reconocida, en píxeles de la imagen de entrada.
#[derive(Clone, Debug)]
pub struct Line {
    pub rect: RotRect,
    pub text: String,
    pub score: f32,
}

/// Ajustes del detector (medidos con las capturas de prueba): con el lado mayor a 960 px la página
/// inclinada salía completa y el pico de memoria bajaba de +375 a +200 MB.
const DET_MAX_SIDE: f32 = 960.0;
/// Selecciones muy pequeñas se amplían hasta este lado mayor (como mucho ×2).
const DET_MIN_SIDE: f32 = 480.0;
const DET_THRESH: f32 = 0.2;
const BOX_THRESH: f32 = 0.3;
const UNCLIP_RATIO: f32 = 1.6;
const MIN_SIZE: f32 = 3.0;
const MAX_CANDIDATES: usize = 1000;
const REC_HEIGHT: u32 = 48;
/// Ancho mínimo de la entrada del reconocedor (320×48 en PaddleOCR).
const REC_MIN_WIDTH: u32 = 320;
/// Una línea más larga se reduce para no disparar la memoria.
const REC_MAX_WIDTH: u32 = 2400;
const TEXT_SCORE: f32 = 0.5;

pub struct Engine {
    det: Session,
    rec: Session,
    /// Índice 0 = blanco de CTC; el último, el espacio.
    chars: Vec<String>,
    // El entorno debe vivir mientras existan las sesiones.
    _env: ort::environment::Environment,
}

fn session(env: &ort::environment::Environment, path: &Path) -> Result<Session> {
    let err = |e: ort::Error<_>| anyhow::anyhow!("{e}");
    let mut builder = Session::builder(env)?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(err)?
        .with_intra_threads(4)
        .map_err(err)?
        .with_inter_threads(1)
        .map_err(err)?
        .with_memory_pattern(false)
        .map_err(err)?
        // Sin arena: la memoria vuelve al sistema al terminar cada inferencia.
        .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
        .map_err(err)?;
    builder
        .commit_from_file(path)
        .with_context(|| format!("no se pudo cargar {}", path.display()))
}

impl Engine {
    pub fn load(dir: &Path) -> Result<Engine> {
        let env = ort::init().with_name("lector").build().context("no se pudo iniciar ONNX Runtime")?;
        let det = session(&env, &dir.join(models::DET.file))?;
        let rec = session(&env, &dir.join(models::REC.file))?;
        let dict = rec
            .metadata()?
            .custom("character")
            .context("el modelo de reconocimiento no trae su diccionario")?;
        let mut chars: Vec<String> = Vec::with_capacity(20_000);
        chars.push(String::new());
        chars.extend(dict.split('\n').map(|c| c.trim_end_matches('\r').to_owned()));
        chars.push(" ".to_owned());
        Ok(Engine { det, rec, chars, _env: env })
    }

    /// Todas las líneas de texto de la imagen, sin ordenar.
    pub fn recognize(&mut self, img: &RgbaImage) -> Result<Vec<Line>> {
        let (rgb, pad) = padded_rgb(img);
        let boxes = self.detect(&rgb)?;
        let mut lines = Vec::with_capacity(boxes.len());
        for rect in boxes {
            let Some(crop) = crop_line(&rgb, &rect) else { continue };
            let (text, score) = self.read_line(&crop)?;
            if score < TEXT_SCORE || text.trim().is_empty() {
                continue;
            }
            // Coordenadas de la imagen original (sin el relleno de arriba).
            let rect = RotRect { cy: rect.cy - pad as f32, ..rect };
            lines.push(Line { rect, text: text.trim().to_owned(), score });
        }
        Ok(lines)
    }

    fn detect(&mut self, img: &RgbImage) -> Result<Vec<RotRect>> {
        let (w, h) = (img.width() as f32, img.height() as f32);
        let side = w.max(h);
        let ratio = if side > DET_MAX_SIDE {
            DET_MAX_SIDE / side
        } else if side < DET_MIN_SIDE {
            (DET_MIN_SIDE / side).min(2.0)
        } else {
            1.0
        };
        let round32 = |v: f32| (((v * ratio) / 32.0).round() as u32).max(1) * 32;
        let (rw, rh) = (round32(w), round32(h));
        let resized = resize_linear(img, rw, rh);
        let input = chw_bgr(&resized, rw as usize, rh as usize);
        let tensor = Tensor::from_array(([1usize, 3, rh as usize, rw as usize], input))?;
        let outputs = self.det.run(ort::inputs![tensor])?;
        let (shape, prob) = outputs[0].try_extract_tensor::<f32>()?;
        let (mh, mw) = (shape[2] as usize, shape[3] as usize);
        if prob.len() < mh * mw {
            bail!("salida inesperada del detector");
        }
        let prob = &prob[..mh * mw];
        let mask: Vec<u8> = prob.iter().map(|&p| u8::from(p > DET_THRESH)).collect();
        let mask = geom::dilate2(&mask, mw, mh);
        let (sx, sy) = (w / mw as f32, h / mh as f32);
        let mut out = Vec::new();
        for pts in geom::components(&mask, mw, mh, MAX_CANDIDATES) {
            let Some(r) = geom::min_area_rect(&pts) else { continue };
            if r.h < MIN_SIZE {
                continue;
            }
            if box_score(prob, mw, mh, &r) < BOX_THRESH {
                continue;
            }
            // «Unclip»: el detector marca el centro de las letras; se crece en proporción al área.
            let d = r.w * r.h * UNCLIP_RATIO / (2.0 * (r.w + r.h));
            let r = r.grown(d);
            if r.h < MIN_SIZE + 2.0 {
                continue;
            }
            // A la escala de la imagen (el mapa puede tener otra proporción por el redondeo a 32).
            let corners = r.corners().map(|(x, y)| (x * sx, y * sy));
            let Some(r) = geom::min_area_rect(&corners) else { continue };
            if r.w <= 3.0 || r.h <= 3.0 {
                continue;
            }
            out.push(r);
        }
        Ok(out)
    }

    fn read_line(&mut self, crop: &RgbImage) -> Result<(String, f32)> {
        let ratio = crop.width() as f32 / crop.height().max(1) as f32;
        let tw = ((REC_HEIGHT as f32 * ratio).ceil() as u32).clamp(1, REC_MAX_WIDTH);
        let resized = resize_linear(crop, tw, REC_HEIGHT);
        let width = tw.max(REC_MIN_WIDTH) as usize;
        let h = REC_HEIGHT as usize;
        // El relleno queda en 0, que normalizado es gris medio (como PaddleOCR).
        let mut input = vec![0f32; 3 * h * width];
        for (x, y, p) in resized.enumerate_pixels() {
            let (x, y) = (x as usize, y as usize);
            for (c, v) in [p.0[2], p.0[1], p.0[0]].into_iter().enumerate() {
                input[c * h * width + y * width + x] = f32::from(v) / 127.5 - 1.0;
            }
        }
        let tensor = Tensor::from_array(([1usize, 3, h, width], input))?;
        let outputs = self.rec.run(ort::inputs![tensor])?;
        let (shape, probs) = outputs[0].try_extract_tensor::<f32>()?;
        let (steps, classes) = (shape[1] as usize, shape[2] as usize);
        if classes != self.chars.len() {
            bail!("el diccionario ({}) no coincide con el modelo ({classes})", self.chars.len());
        }
        Ok(ctc_decode(&probs[..steps * classes], steps, classes, &self.chars))
    }
}

/// Bilineal sin suavizado, como `cv2.resize(..., INTER_LINEAR)` con el que se entrenaron los
/// modelos. El filtro de `image` suaviza al reducir y el detector une renglones vecinos.
pub fn resize_linear(img: &RgbImage, nw: u32, nh: u32) -> RgbImage {
    let (w, h) = img.dimensions();
    if (w, h) == (nw, nh) {
        return img.clone();
    }
    let (sx, sy) = (w as f32 / nw as f32, h as f32 / nh as f32);
    let axis = |i: u32, scale: f32, len: u32| {
        let f = ((i as f32 + 0.5) * scale - 0.5).max(0.0);
        let i0 = (f.floor() as u32).min(len - 1);
        (i0, (i0 + 1).min(len - 1), f - i0 as f32)
    };
    let cols: Vec<(u32, u32, f32)> = (0..nw).map(|x| axis(x, sx, w)).collect();
    RgbImage::from_fn(nw, nh, |x, y| {
        let (y0, y1, fy) = axis(y, sy, h);
        let (x0, x1, fx) = cols[x as usize];
        let (a, b, c, d) = (img.get_pixel(x0, y0).0, img.get_pixel(x1, y0).0, img.get_pixel(x0, y1).0, img.get_pixel(x1, y1).0);
        let mut out = [0u8; 3];
        for k in 0..3 {
            let top = f32::from(a[k]) * (1.0 - fx) + f32::from(b[k]) * fx;
            let bottom = f32::from(c[k]) * (1.0 - fx) + f32::from(d[k]) * fx;
            out[k] = (top * (1.0 - fy) + bottom * fy).round() as u8;
        }
        Rgb(out)
    })
}

/// Decodificación CTC voraz: el más probable en cada paso, sin repetidos ni blancos.
pub fn ctc_decode(probs: &[f32], steps: usize, classes: usize, chars: &[String]) -> (String, f32) {
    let mut text = String::new();
    let mut confs = Vec::new();
    let mut prev = usize::MAX;
    for t in 0..steps {
        let row = &probs[t * classes..(t + 1) * classes];
        let (idx, p) = row
            .iter()
            .copied()
            .enumerate()
            .fold((0, f32::MIN), |best, (i, p)| if p > best.1 { (i, p) } else { best });
        if idx != prev && idx != 0 {
            text.push_str(&chars[idx]);
            confs.push(p);
        }
        prev = idx;
    }
    let score = if confs.is_empty() { 0.0 } else { confs.iter().sum::<f32>() / confs.len() as f32 };
    (text, score)
}

/// Media de la probabilidad dentro del rectángulo («box score fast» de PaddleOCR).
fn box_score(prob: &[f32], w: usize, h: usize, r: &RotRect) -> f32 {
    let corners = r.corners();
    let xs = corners.map(|c| c.0);
    let ys = corners.map(|c| c.1);
    let fmin = |v: [f32; 4]| v.iter().copied().fold(f32::MAX, f32::min);
    let fmax = |v: [f32; 4]| v.iter().copied().fold(f32::MIN, f32::max);
    let x0 = (fmin(xs).floor().max(0.0)) as usize;
    let x1 = (fmax(xs).ceil() as usize).min(w - 1);
    let y0 = (fmin(ys).floor().max(0.0)) as usize;
    let y1 = (fmax(ys).ceil() as usize).min(h - 1);
    let (mut sum, mut n) = (0f32, 0u32);
    for y in y0..=y1 {
        for x in x0..=x1 {
            if r.grown(0.5).contains(x as f32, y as f32) {
                sum += prob[y * w + x];
                n += 1;
            }
        }
    }
    if n == 0 {
        0.0
    } else {
        sum / n as f32
    }
}

/// Tensor 1×3×H×W en orden BGR (los modelos de Paddle se entrenaron con imágenes de OpenCV),
/// normalizado a [-1, 1].
fn chw_bgr(img: &RgbImage, w: usize, h: usize) -> Vec<f32> {
    let mut out = vec![0f32; 3 * w * h];
    for (x, y, p) in img.enumerate_pixels() {
        let i = y as usize * w + x as usize;
        out[i] = f32::from(p.0[2]) / 127.5 - 1.0;
        out[w * h + i] = f32::from(p.0[1]) / 127.5 - 1.0;
        out[2 * w * h + i] = f32::from(p.0[0]) / 127.5 - 1.0;
    }
    out
}

/// RGB con relleno arriba y abajo si la imagen es muy baja o muy alargada (una sola línea): el
/// detector necesita algo de contexto. Devuelve el relleno de arriba.
fn padded_rgb(img: &RgbaImage) -> (RgbImage, u32) {
    let (w, h) = img.dimensions();
    let want = h.max(32).max(w.div_ceil(8));
    let top = (want - h) / 2;
    let mut out = RgbImage::new(w, want);
    for y in 0..want {
        let sy = y.saturating_sub(top).min(h - 1);
        for x in 0..w {
            let p = img.get_pixel(x, sy).0;
            out.put_pixel(x, y, Rgb([p[0], p[1], p[2]]));
        }
    }
    (out, top)
}

/// La línea enderezada (muestreo bilineal a lo largo del rectángulo girado).
fn crop_line(img: &RgbImage, r: &RotRect) -> Option<RgbImage> {
    let (cw, ch) = (r.w.round() as u32, r.h.round() as u32);
    if cw < 2 || ch < 2 {
        return None;
    }
    let ((ux, uy), (vx, vy)) = r.axes();
    let (iw, ih) = (img.width() as f32, img.height() as f32);
    let sample = |x: f32, y: f32| -> [u8; 3] {
        let x = x.clamp(0.0, iw - 1.0);
        let y = y.clamp(0.0, ih - 1.0);
        let (x0, y0) = (x.floor() as u32, y.floor() as u32);
        let (x1, y1) = ((x0 + 1).min(img.width() - 1), (y0 + 1).min(img.height() - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let px = |xx, yy| img.get_pixel(xx, yy).0;
        let (a, b, c, d) = (px(x0, y0), px(x1, y0), px(x0, y1), px(x1, y1));
        let mut out = [0u8; 3];
        for k in 0..3 {
            let top = f32::from(a[k]) * (1.0 - fx) + f32::from(b[k]) * fx;
            let bottom = f32::from(c[k]) * (1.0 - fx) + f32::from(d[k]) * fx;
            out[k] = (top * (1.0 - fy) + bottom * fy).round() as u8;
        }
        out
    };
    Some(RgbImage::from_fn(cw, ch, |i, j| {
        let a = i as f32 + 0.5 - cw as f32 / 2.0;
        let b = j as f32 + 0.5 - ch as f32 / 2.0;
        Rgb(sample(r.cx + a * ux + b * vx, r.cy + a * uy + b * vy))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodificacion_ctc() {
        let chars: Vec<String> = ["", "a", "b", " "].iter().map(|s| s.to_string()).collect();
        // a a _ b b _ a  → «aba»
        let seq = [1, 1, 0, 2, 2, 0, 1];
        let mut probs = vec![0.0f32; seq.len() * 4];
        for (t, &c) in seq.iter().enumerate() {
            probs[t * 4 + c] = 0.9;
        }
        let (text, score) = ctc_decode(&probs, seq.len(), 4, &chars);
        assert_eq!(text, "aba");
        assert!((score - 0.9).abs() < 1e-6);
    }

    #[test]
    fn relleno_de_una_sola_linea() {
        let img = RgbaImage::new(400, 20);
        let (rgb, top) = padded_rgb(&img);
        assert_eq!(rgb.height(), 50);
        assert_eq!(top, 15);
        let (rgb, top) = padded_rgb(&RgbaImage::new(200, 300));
        assert_eq!((rgb.height(), top), (300, 0));
    }
}
