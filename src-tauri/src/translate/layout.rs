//! De líneas sueltas del OCR a bloques (párrafos) que se traducen juntos, con los colores de
//! fondo y de tinta de cada línea para dibujar la traducción encima.

use image::RgbaImage;
use serde::Serialize;

use super::geom::RotRect;

/// Una línea reconocida (lo que da el OCR).
#[derive(Clone, Debug)]
pub struct SrcLine {
    pub rect: RotRect,
    pub text: String,
    /// Confianza media del reconocedor (0–1).
    pub score: f32,
}

/// Una línea lista para la página: geometría en píxeles de la captura, ángulo en grados.
#[derive(Clone, Debug, Serialize)]
pub struct OutLine {
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub h: f32,
    pub angle: f32,
    /// Fondo en el extremo inicial y en el final de la línea (para un degradado).
    pub bg: [String; 2],
    pub ink: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Block {
    pub id: usize,
    pub lines: Vec<OutLine>,
    /// Texto del bloque en una sola línea, como se manda a traducir.
    pub source: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Layout {
    pub blocks: Vec<Block>,
    /// Furigana: se borra junto con el texto que acompaña, sin traducirla aparte.
    pub erase: Vec<OutLine>,
}

pub fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3000..=0x303F | 0x3040..=0x309F | 0x30A0..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
        | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

fn is_kana(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x309F | 0x30A0..=0x30FF) || c == 'ー'
}

/// Une las líneas de un párrafo: sin espacio entre caracteres japoneses o chinos, y sin el guion
/// de una palabra partida al final de la línea.
pub fn join_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if out.is_empty() {
            out.push_str(line);
            continue;
        }
        let last = out.chars().last().unwrap_or(' ');
        let first = line.chars().next().unwrap_or(' ');
        if last == '-' && first.is_lowercase() && out.chars().rev().nth(1).is_some_and(char::is_alphabetic) {
            out.pop();
        } else if !(is_cjk(last) || is_cjk(first)) {
            out.push(' ');
        }
        out.push_str(line);
    }
    out
}

/// Posición de la línea a lo largo de su normal (para ordenar de arriba abajo, aun inclinadas).
fn normal_pos(r: &RotRect) -> f32 {
    let (_, (vx, vy)) = r.axes();
    r.cx * vx + r.cy * vy
}

/// ¿`next` sigue a `prev` dentro del mismo párrafo? Devuelve la distancia relativa entre ambas.
fn continues(prev: &RotRect, next: &RotRect) -> Option<f32> {
    let da = (prev.angle - next.angle).abs().to_degrees();
    if da > 6.0 {
        return None;
    }
    let (hi, lo) = (prev.h.max(next.h), prev.h.min(next.h));
    if lo < hi * 0.7 {
        return None;
    }
    // Distancia entre líneas medida sobre la normal de la anterior, en alturas de caja. Depende
    // del interlineado de cada texto (0.85–1.35); los saltos de párrafo se cortan después,
    // comparando con la mediana de la captura.
    let (a, b) = prev.local(next.cx, next.cy);
    if b < 0.55 * hi || b > 1.75 * hi {
        return None;
    }
    // Una línea que termina mucho antes que la siguiente cierra su párrafo (o es otra etiqueta de
    // la interfaz: «Jun», «Mostrar traducción»…).
    if prev.w < 0.6 * next.w {
        return None;
    }
    // Deben solaparse a lo largo del texto (columnas vecinas no se mezclan).
    let (pa0, pa1) = (-prev.w / 2.0, prev.w / 2.0);
    let (na0, na1) = (a - next.w / 2.0, a + next.w / 2.0);
    if na1.min(pa1) - na0.max(pa0) <= 0.0 {
        return None;
    }
    Some(b / hi)
}

/// Letras (de cualquier escritura) de la línea.
fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphabetic()).count()
}

/// `min_score`: por debajo de esa confianza la línea suele ser un icono o emoji leído como letras
/// y se deja como está (depende del OCR).
pub fn build(lines: Vec<SrcLine>, img: &RgbaImage, min_score: f32) -> Layout {
    // Fuera iconos y emoji leídos como texto, y símbolos sueltos («Q», «へ», «→»).
    let mut lines: Vec<SrcLine> = lines
        .into_iter()
        .filter(|l| l.score >= min_score && letters(&l.text) >= 2)
        .collect();
    lines.sort_by(|a, b| normal_pos(&a.rect).total_cmp(&normal_pos(&b.rect)));

    // Furigana: kana pequeña sobre el texto.
    let mut heights: Vec<f32> = lines.iter().map(|l| l.rect.h).collect();
    heights.sort_by(f32::total_cmp);
    let median_h = heights.get(heights.len() / 2).copied().unwrap_or(0.0);
    let (ruby, lines): (Vec<SrcLine>, Vec<SrcLine>) = lines
        .into_iter()
        .partition(|l| l.rect.h < median_h * 0.62 && l.text.chars().count() <= 12 && l.text.chars().all(is_kana));

    // Cada línea elige la que la continúa más de cerca (sin depender del orden: una línea curva
    // al final del renglón no rompe el párrafo); si dos eligen la misma, gana la más cercana.
    let n = lines.len();
    let mut next: Vec<Option<(usize, f32)>> = vec![None; n];
    for i in 0..n {
        next[i] = (0..n)
            .filter(|&j| j != i)
            .filter_map(|j| continues(&lines[i].rect, &lines[j].rect).map(|d| (j, d)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
    }
    let mut prev: Vec<Option<(usize, f32)>> = vec![None; n];
    for i in 0..n {
        if let Some((j, d)) = next[i] {
            if prev[j].is_none_or(|(_, pd)| d < pd) {
                prev[j] = Some((i, d));
            }
        }
    }
    for (i, nx) in next.iter_mut().enumerate() {
        if nx.is_some_and(|(j, _)| prev[j].is_none_or(|(p, _)| p != i)) {
            *nx = None;
        }
    }
    // Un salto mucho mayor que el interlineado típico de la captura separa párrafos (o un título
    // del texto que le sigue).
    let mut gaps: Vec<f32> = next.iter().flatten().map(|&(_, d)| d).collect();
    if gaps.len() >= 3 {
        gaps.sort_by(f32::total_cmp);
        // Percentil 30: con pocos renglones, la mediana ya puede ser un salto de párrafo.
        let typical = gaps[gaps.len() * 3 / 10];
        for nx in next.iter_mut() {
            if nx.is_some_and(|(_, d)| d > typical * 1.3) {
                *nx = None;
            }
        }
    }
    let mut prev = vec![false; n];
    for &(j, _) in next.iter().flatten() {
        prev[j] = true;
    }
    let mut lines: Vec<Option<SrcLine>> = lines.into_iter().map(Some).collect();
    let mut groups: Vec<Vec<SrcLine>> = Vec::new();
    // Cadenas desde cada línea sin anterior, en orden de arriba abajo.
    for start in 0..n {
        if prev[start] {
            continue;
        }
        let mut g = Vec::new();
        let mut cur = Some(start);
        while let Some(i) = cur {
            if let Some(l) = lines[i].take() {
                g.push(l);
            }
            cur = next[i].map(|(j, _)| j);
        }
        groups.push(g);
    }

    let blocks = groups
        .into_iter()
        .filter(|g| !g.is_empty())
        .enumerate()
        .map(|(id, g)| Block {
            id,
            source: join_lines(g.iter().map(|l| l.text.as_str())),
            lines: g.iter().map(|l| out_line(img, l)).collect(),
        })
        .collect();
    Layout { blocks, erase: ruby.iter().map(|l| out_line(img, l)).collect() }
}

fn out_line(img: &RgbaImage, l: &SrcLine) -> OutLine {
    let (bg0, bg1, ink) = colors(img, &l.rect);
    let r = &l.rect;
    OutLine {
        cx: r.cx,
        cy: r.cy,
        w: r.w,
        h: r.h,
        angle: r.angle.to_degrees(),
        bg: [hex(bg0), hex(bg1)],
        ink: hex(ink),
        text: l.text.clone(),
    }
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn luma(c: [u8; 3]) -> f32 {
    0.299 * f32::from(c[0]) + 0.587 * f32::from(c[1]) + 0.114 * f32::from(c[2])
}

/// Mediana por luminancia (devuelve un color real de la muestra).
fn median(mut px: Vec<[u8; 3]>) -> Option<[u8; 3]> {
    if px.is_empty() {
        return None;
    }
    px.sort_by(|a, b| luma(*a).total_cmp(&luma(*b)));
    Some(px[px.len() / 2])
}

/// Fondo en cada extremo (un anillo justo fuera del rectángulo) y color de la tinta (los píxeles de
/// dentro más distintos del fondo).
pub fn colors(img: &RgbaImage, r: &RotRect) -> ([u8; 3], [u8; 3], [u8; 3]) {
    let margin = (r.h * 0.15).max(2.0);
    let outer = r.grown(margin);
    let corners = outer.corners();
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    let fold = |f: fn(f32, f32) -> f32, init: f32, i: usize| corners.iter().map(|c| if i == 0 { c.0 } else { c.1 }).fold(init, f);
    let x0 = (fold(f32::min, f32::MAX, 0).floor() as i32).max(0);
    let x1 = (fold(f32::max, f32::MIN, 0).ceil() as i32).min(iw - 1);
    let y0 = (fold(f32::min, f32::MAX, 1).floor() as i32).max(0);
    let y1 = (fold(f32::max, f32::MIN, 1).ceil() as i32).min(ih - 1);
    let end = r.w * 0.2;
    let (mut left, mut right, mut ring, mut inside) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    // Muestreo con paso para líneas grandes: basta con unos miles de píxeles.
    let step = (((x1 - x0 + 1) * (y1 - y0 + 1)) as f32 / 40_000.0).sqrt().max(1.0) as usize;
    for y in (y0..=y1).step_by(step) {
        for x in (x0..=x1).step_by(step) {
            let (fx, fy) = (x as f32, y as f32);
            if !outer.contains(fx, fy) {
                continue;
            }
            let p = img.get_pixel(x as u32, y as u32).0;
            let c = [p[0], p[1], p[2]];
            if r.contains(fx, fy) {
                inside.push(c);
                continue;
            }
            ring.push(c);
            let (a, _) = r.local(fx, fy);
            if a < -r.w / 2.0 + end {
                left.push(c);
            } else if a > r.w / 2.0 - end {
                right.push(c);
            }
        }
    }
    let all = median(ring.clone()).unwrap_or([255, 255, 255]);
    let bg0 = median(left).unwrap_or(all);
    let bg1 = median(right).unwrap_or(all);
    let bgl = (luma(bg0) + luma(bg1)) / 2.0;
    let mut by_dist: Vec<(f32, [u8; 3])> = inside.into_iter().map(|c| ((luma(c) - bgl).abs(), c)).collect();
    by_dist.sort_by(|a, b| b.0.total_cmp(&a.0));
    let top = by_dist.len().div_ceil(10).max(1);
    let ink = if by_dist.first().is_some_and(|(d, _)| *d >= 40.0) {
        median(by_dist.into_iter().take(top).map(|(_, c)| c).collect()).unwrap()
    } else if bgl > 128.0 {
        [0, 0, 0]
    } else {
        [255, 255, 255]
    };
    (bg0, bg1, ink)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(cx: f32, cy: f32, w: f32, h: f32, deg: f32, text: &str) -> SrcLine {
        SrcLine { rect: RotRect { cx, cy, w, h, angle: deg.to_radians() }, text: text.into(), score: 0.98 }
    }

    /// Línea de un párrafo inclinado: empieza en el margen y baja `k` renglones.
    fn tilted(k: f32, len: f32, text: &str) -> SrcLine {
        let a = 18.5f32.to_radians();
        let (u, v) = ((a.cos(), a.sin()), (-a.sin(), a.cos()));
        let (x0, y0) = (100.0 + k * 45.0 * v.0, 100.0 + k * 45.0 * v.1);
        line(x0 + len / 2.0 * u.0, y0 + len / 2.0 * u.1, len, 38.0, 18.5, text)
    }

    #[test]
    fn parrafos_inclinados_y_columna_aparte() {
        let img = RgbaImage::from_pixel(1200, 900, image::Rgba([220, 215, 210, 255]));
        let lines = vec![
            // Título: más separado del párrafo que los renglones entre sí.
            tilted(-1.8, 330.0, "むれに入ってがんばるパンチ"),
            tilted(0.0, 500.0, "1月、パンチの"),
            tilted(1.0, 560.0, "ニホンザルの"),
            tilted(2.0, 300.0, "ほかの子ども"),
            // Separación de párrafo (dos renglones y medio).
            tilted(4.5, 400.0, "むれに入った"),
            tilted(5.5, 620.0, "ぬいぐるみを"),
            // Texto horizontal lejos, a la derecha (otra columna).
            line(1000.0, 120.0, 260.0, 28.0, 0.0, "Mostrar traducción"),
            line(1000.0, 153.0, 240.0, 28.0, 0.0, "Visualizaciones"),
            // Un número suelto no se traduce.
            line(1000.0, 400.0, 40.0, 28.0, 0.0, "753"),
            // Un emoji leído como kanji, con poca confianza.
            SrcLine { score: 0.66, ..line(1000.0, 500.0, 90.0, 28.0, 0.0, "で直固固") },
        ];
        let lay = build(lines, &img, 0.75);
        let sources: Vec<&str> = lay.blocks.iter().map(|b| b.source.as_str()).collect();
        assert_eq!(
            sources,
            ["むれに入ってがんばるパンチ", "1月、パンチのニホンザルのほかの子ども", "Mostrar traducción Visualizaciones", "むれに入ったぬいぐるみを"],
            "{lay:#?}"
        );
        let first = &lay.blocks[1].lines[0];
        assert!((first.angle - 18.5).abs() < 0.01);
        assert_eq!(first.bg[0], "#dcd7d2");
    }

    #[test]
    fn furigana_se_borra_sin_traducir() {
        let img = RgbaImage::from_pixel(800, 400, image::Rgba([255, 255, 255, 255]));
        let lines = vec![
            line(300.0, 100.0, 500.0, 40.0, 0.0, "生後半年になると"),
            line(250.0, 76.0, 90.0, 14.0, 0.0, "せいご"),
            line(300.0, 150.0, 480.0, 40.0, 0.0, "お母さんから"),
        ];
        let lay = build(lines, &img, 0.75);
        assert_eq!(lay.blocks.len(), 1);
        assert_eq!(lay.erase.len(), 1);
        assert_eq!(lay.erase[0].text, "せいご");
    }

    #[test]
    fn union_de_lineas() {
        assert_eq!(join_lines(["Hola", "mundo"]), "Hola mundo");
        assert_eq!(join_lines(["パンチの", "サル山"]), "パンチのサル山");
        assert_eq!(join_lines(["traduc-", "ción"]), "traducción");
        assert_eq!(join_lines(["Punch-kun,", "ok"]), "Punch-kun, ok");
    }

    #[test]
    fn colores_de_fondo_y_tinta() {
        // Fondo claro con una franja oscura (las letras) dentro de la línea.
        let mut img = RgbaImage::from_pixel(300, 100, image::Rgba([230, 225, 220, 255]));
        for x in 60..240 {
            for y in 45..55 {
                img.put_pixel(x, y, image::Rgba([40, 38, 36, 255]));
            }
        }
        let r = RotRect { cx: 150.0, cy: 50.0, w: 200.0, h: 30.0, angle: 0.0 };
        let (bg0, bg1, ink) = colors(&img, &r);
        assert_eq!(bg0, [230, 225, 220]);
        assert_eq!(bg1, [230, 225, 220]);
        assert_eq!(ink, [40, 38, 36]);
        // Texto claro sobre fondo oscuro (modo oscuro de una app).
        let dark = RgbaImage::from_pixel(300, 100, image::Rgba([0, 0, 0, 255]));
        let (_, _, ink) = colors(&dark, &r);
        assert_eq!(ink, [255, 255, 255]);
    }
}
