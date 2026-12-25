//! OCR de macOS con el framework Vision (el de «Texto en vivo»). Sirve para «Traducir en su lugar»
//! y como respaldo del lector sin internet. Viene con el sistema: no hay modelos que descargar, y
//! reconoce japonés, chino, coreano y ~30 idiomas más (japonés y coreano desde macOS 13).
//!
//! Medido en una Mac con Apple Silicon: 0.05–0.4 s por captura de 1–2 MP. A veces la primera
//! solicitud de un proceso tarda de 13 a 39 s: pasó siempre con programas recién compilados (la primera o
//! las dos primeras veces que se abrían) y no está claro si también tras mucho tiempo sin usarlo.
//! Por eso se precalienta la primera vez que se abre cada versión y al pulsar el atajo de traducir.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use image::RgbaImage;
use serde::{Deserialize, Serialize};
use objc2::rc::autoreleasepool;
use objc2::runtime::NSObjectProtocol;
use objc2::{sel, AllocAnyThread};
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGImageAlphaInfo,
};
use objc2_foundation::{NSArray, NSDictionary, NSString};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
};

use crate::translate::geom::RotRect;

/// Una línea reconocida, en píxeles de la imagen (origen arriba a la izquierda).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Line {
    pub rect: RotRect,
    pub text: String,
    /// Confianza de Vision (0–1). Es muy gruesa (1, 0.5 o 0.3): una línea en chino perfecta salió
    /// con 0.3, así que no sirve como filtro.
    pub score: f32,
}

/// Qué se espera encontrar: decide el orden de los idiomas (el primero tiene prioridad en macOS
/// 11–12, que no detectan el idioma solos).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// Texto para leer en voz alta: español o inglés.
    Read,
    /// Texto para traducir: sobre todo japonés y chino.
    Translate,
}

impl Purpose {
    fn languages(self) -> &'static [&'static str] {
        match self {
            Purpose::Read => &["es-ES", "en-US", "fr-FR", "it-IT", "de-DE", "pt-BR"],
            Purpose::Translate => &["ja-JP", "zh-Hans", "zh-Hant", "ko-KR", "en-US", "es-ES"],
        }
    }
}

/// Último uso de Vision: si fue hace poco, el modelo sigue cargado.
static LAST_USE: Mutex<Option<Instant>> = Mutex::new(None);

/// Reconoce el texto de la imagen. Bloquea (~0.1 s, o segundos si el modelo no estaba cargado):
/// llamar desde un hilo de trabajo.
pub fn recognize(img: &RgbaImage, purpose: Purpose) -> Result<Vec<Line>> {
    let lines = match helper::ask(img, purpose) {
        Some(answer) => answer,
        None => recognize_inner(img, purpose),
    };
    *LAST_USE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    lines
}

/// El OCR en un proceso aparte. Una vez cargado, Vision no suelta su memoria (~40 MB) mientras viva el
/// proceso que lo usó: así vive en uno que se cierra tras un rato sin uso.
///
/// Es el mismo ejecutable con `--ocr`. Por su entrada llega cada imagen (propósito, ancho y alto en 4
/// bytes, y los píxeles RGBA) y contesta con un renglón de JSON.
pub mod helper {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Mutex;
    use std::time::Duration;

    use anyhow::{anyhow, Context as _, Result};
    use image::RgbaImage;

    use super::{recognize_inner, Line, Purpose};

    const FLAG: &str = "--ocr";
    const CLOSE_AFTER: Duration = Duration::from_secs(60);

    struct Helper {
        child: Child,
        to: ChildStdin,
        from: BufReader<ChildStdout>,
    }

    impl Drop for Helper {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    static ON: AtomicBool = AtomicBool::new(false);
    static HELPER: Mutex<Option<Helper>> = Mutex::new(None);
    static USES: AtomicU64 = AtomicU64::new(0);

    /// Usar el proceso aparte. Lo pide la app al arrancar; los ejemplos y las pruebas no, porque su
    /// ejecutable no entiende `--ocr`.
    pub fn enable() {
        ON.store(true, Ordering::Relaxed);
    }

    /// `None` si no está activado o el proceso no contestó: entonces se hace aquí mismo.
    pub(super) fn ask(img: &RgbaImage, purpose: Purpose) -> Option<Result<Vec<Line>>> {
        if !ON.load(Ordering::Relaxed) {
            return None;
        }
        let mut slot = HELPER.lock().unwrap_or_else(|e| e.into_inner());
        let answer = talk(&mut slot, img, purpose);
        if let Err(e) = &answer {
            eprintln!("OCR aparte: {e:#}");
            *slot = None;
        }
        drop(slot);
        close_later();
        // Un error de Vision es la respuesta; uno de comunicación, no.
        answer.ok().map(|r| r.map_err(|e| anyhow!(e)))
    }

    fn talk(slot: &mut Option<Helper>, img: &RgbaImage, purpose: Purpose) -> Result<Result<Vec<Line>, String>> {
        if slot.as_mut().is_none_or(|h| !matches!(h.child.try_wait(), Ok(None))) {
            *slot = Some(start()?);
        }
        let h = slot.as_mut().context("sin proceso")?;
        let (w, height) = img.dimensions();
        for n in [purpose as u32, w, height] {
            h.to.write_all(&n.to_le_bytes())?;
        }
        h.to.write_all(img.as_raw())?;
        h.to.flush()?;
        let mut line = String::new();
        anyhow::ensure!(h.from.read_line(&mut line)? > 0, "se cerró sin contestar");
        Ok(serde_json::from_str(&line)?)
    }

    fn start() -> Result<Helper> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg(FLAG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("no se pudo abrir")?;
        let to = child.stdin.take().context("sin entrada")?;
        let from = BufReader::new(child.stdout.take().context("sin salida")?);
        Ok(Helper { child, to, from })
    }

    /// Cierra el proceso si no se vuelve a usar.
    fn close_later() {
        let mine = USES.fetch_add(1, Ordering::Relaxed) + 1;
        std::thread::spawn(move || {
            std::thread::sleep(CLOSE_AFTER);
            // Con el candado tomado: si entró otra solicitud, terminó antes de llegar aquí.
            let mut slot = HELPER.lock().unwrap_or_else(|e| e.into_inner());
            if USES.load(Ordering::Relaxed) == mine {
                *slot = None;
            }
        });
    }

    /// Si este proceso es el auxiliar, atiende hasta que se cierre su entrada y devuelve `true`.
    pub fn serve() -> bool {
        if std::env::args().nth(1).as_deref() != Some(FLAG) {
            return false;
        }
        let (mut input, mut output) = (std::io::stdin().lock(), std::io::stdout().lock());
        while let Some(answer) = next(&mut input) {
            let Ok(json) = serde_json::to_string(&answer) else { break };
            if writeln!(output, "{json}").and_then(|()| output.flush()).is_err() {
                break;
            }
        }
        true
    }

    /// Lee una imagen y la reconoce; `None` si ya no hay más.
    fn next(input: &mut impl Read) -> Option<Result<Vec<Line>, String>> {
        let mut head = [0u8; 12];
        input.read_exact(&mut head).ok()?;
        let n = |i: usize| u32::from_le_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
        let purpose = if n(0) == Purpose::Read as u32 { Purpose::Read } else { Purpose::Translate };
        let mut px = vec![0u8; n(4) as usize * n(8) as usize * 4];
        input.read_exact(&mut px).ok()?;
        let img = RgbaImage::from_raw(n(4), n(8), px)?;
        Some(recognize_inner(&img, purpose).map_err(|e| format!("{e:#}")))
    }
}

fn recognize_inner(img: &RgbaImage, purpose: Purpose) -> Result<Vec<Line>> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Ok(Vec::new());
    }
    // `pixels` debe vivir mientras se use la imagen de CoreGraphics que apunta a él.
    let mut pixels = img.as_raw().clone();
    autoreleasepool(|_| {
        let space = CGColorSpace::new_device_rgb().context("no se pudo crear el espacio de color")?;
        // SAFETY: `pixels` mide w*h*4 bytes (RGBA de 8 bits) y vive hasta el final de la función.
        let ctx = unsafe {
            CGBitmapContextCreate(
                pixels.as_mut_ptr().cast::<c_void>(),
                w as usize,
                h as usize,
                8,
                w as usize * 4,
                Some(&space),
                // La captura es opaca: el cuarto byte se ignora.
                CGImageAlphaInfo::NoneSkipLast.0,
            )
        }
        .context("no se pudo preparar la imagen para Vision")?;
        let cg = CGBitmapContextCreateImage(Some(&ctx)).context("no se pudo preparar la imagen para Vision")?;

        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        request.setUsesLanguageCorrection(true);
        let auto = request.respondsToSelector(sel!(setAutomaticallyDetectsLanguage:));
        if auto {
            // macOS 13+: detecta el idioma de cada línea; la lista sólo da preferencias.
            request.setAutomaticallyDetectsLanguage(true);
        }
        let supported: Vec<String> = unsafe { request.supportedRecognitionLanguagesAndReturnError() }
            .map(|langs| langs.iter().map(|l| l.to_string()).collect())
            .unwrap_or_default();
        let wanted: Vec<&str> =
            purpose.languages().iter().copied().filter(|l| supported.iter().any(|s| s == l)).collect();
        // Sin detección automática Vision rechaza algunas mezclas (chino con idiomas latinos): ahí
        // basta el primer idioma con inglés.
        let wanted = if auto || wanted.len() <= 2 { wanted } else { vec![wanted[0], "en-US"] };
        if !wanted.is_empty() {
            let langs: Vec<_> = wanted.iter().map(|l| NSString::from_str(l)).collect();
            request.setRecognitionLanguages(&NSArray::from_retained_slice(&langs));
        }

        let handler = unsafe {
            VNImageRequestHandler::initWithCGImage_options(VNImageRequestHandler::alloc(), &cg, &NSDictionary::new())
        };
        let requests: [&VNRequest; 1] = [&request];
        if let Err(e) = handler.performRequests_error(&NSArray::from_slice(&requests)) {
            bail!("Vision no pudo reconocer el texto: {}", e.localizedDescription());
        }
        let Some(results) = request.results() else { return Ok(Vec::new()) };

        let (fw, fh) = (f64::from(w), f64::from(h));
        // Vision da coordenadas normalizadas con origen abajo a la izquierda.
        let px = |p: CGPoint| ((p.x * fw) as f32, ((1.0 - p.y) * fh) as f32);
        let mut lines = Vec::with_capacity(results.len());
        for obs in results.iter() {
            let Some(best) = obs.topCandidates(1).firstObject() else { continue };
            let text = best.string().to_string();
            if text.trim().is_empty() {
                continue;
            }
            // SAFETY: getters de VNRectangleObservation sin efectos secundarios.
            let corners = unsafe { [obs.topLeft(), obs.topRight(), obs.bottomRight(), obs.bottomLeft()] };
            lines.push(Line { rect: quad_rect(corners.map(px)), text, score: best.confidence() });
        }
        Ok(lines)
    })
}

/// Rectángulo girado a partir de las cuatro esquinas (arriba-izquierda, arriba-derecha,
/// abajo-derecha, abajo-izquierda), en píxeles con el eje y hacia abajo.
pub fn quad_rect([tl, tr, br, bl]: [(f32, f32); 4]) -> RotRect {
    let dist = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).hypot(a.1 - b.1);
    let cx = (tl.0 + tr.0 + br.0 + bl.0) / 4.0;
    let cy = (tl.1 + tr.1 + br.1 + bl.1) / 4.0;
    let w = (dist(tl, tr) + dist(bl, br)) / 2.0;
    let h = (dist(tl, bl) + dist(tr, br)) / 2.0;
    // Dirección del texto: promedio del borde de arriba y el de abajo.
    let angle = ((tr.1 - tl.1) + (br.1 - bl.1)).atan2((tr.0 - tl.0) + (br.0 - bl.0));
    RotRect { cx, cy, w, h, angle }
}

/// Texto plano, una línea de Vision por renglón, en el orden en que lo da (el de lectura).
pub fn recognize_text(img: &RgbaImage) -> Result<String> {
    let lines = recognize(img, Purpose::Read)?;
    Ok(lines.into_iter().map(|l| l.text + "\n").collect())
}

/// Carga el modelo en segundo plano (con una imagen en blanco) si no se usó hace poco, para que la
/// siguiente traducción no espere. Se llama al arrancar y al pulsar el atajo de traducir: el
/// modelo se carga mientras el usuario selecciona la zona.
pub fn warm_up() {
    warm_up_then(|| {});
}

fn warm_up_then(done: impl FnOnce() + Send + 'static) {
    static BUSY: AtomicBool = AtomicBool::new(false);
    let recent = LAST_USE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some_and(|t| t.elapsed() < Duration::from_secs(60));
    if recent || BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        let t0 = Instant::now();
        let img = RgbaImage::from_pixel(64, 32, image::Rgba([255, 255, 255, 255]));
        match recognize(&img, Purpose::Translate) {
            Ok(_) => {
                eprintln!("Vision listo en {} ms", t0.elapsed().as_millis());
                done();
            }
            Err(e) => eprintln!("Vision: {e:#}"),
        }
        BUSY.store(false, Ordering::Release);
    });
}

/// Al arrancar, sólo la primera vez que se abre esta versión de Lector en esta versión de macOS: es
/// cuando la primera solicitud puede tardar varios segundos. Después el modelo se carga al pulsar el
/// atajo de traducir, y no ocupa memoria en quien no traduce.
pub fn warm_up_if_new() {
    let Some(mark) = crate::config::path().map(|p| p.with_file_name("vision-lista")) else { return warm_up() };
    let exe = std::env::current_exe().and_then(std::fs::metadata);
    let when = exe.as_ref().ok().and_then(|m| m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok());
    let now = format!(
        "{:?} {:?} {}",
        exe.map(|m| m.len()).ok(),
        when,
        objc2_foundation::NSProcessInfo::processInfo().operatingSystemVersionString()
    );
    if std::fs::read_to_string(&mark).is_ok_and(|seen| seen == now) {
        return;
    }
    // Se anota al terminar: si Lector se cierra antes, lo repite la próxima vez.
    warm_up_then(move || {
        if let Some(dir) = mark.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&mark, now);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rectangulo_desde_esquinas() {
        // Caja de 100×20 con centro en (60, 40), sin giro.
        let r = quad_rect([(10.0, 30.0), (110.0, 30.0), (110.0, 50.0), (10.0, 50.0)]);
        assert_eq!((r.cx, r.cy, r.w, r.h), (60.0, 40.0, 100.0, 20.0));
        assert!(r.angle.abs() < 1e-6);
        // La misma caja girada 30° en sentido horario en pantalla.
        let a = 30f32.to_radians();
        let (s, c) = a.sin_cos();
        let rot = |x: f32, y: f32| (60.0 + x * c - y * s, 40.0 + x * s + y * c);
        let r = quad_rect([rot(-50.0, -10.0), rot(50.0, -10.0), rot(50.0, 10.0), rot(-50.0, 10.0)]);
        assert!((r.angle - a).abs() < 1e-4 && (r.w - 100.0).abs() < 1e-3 && (r.h - 20.0).abs() < 1e-3);
    }

    #[test]
    fn reconoce_las_imagenes_de_prueba() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures");
        let img = image::open(dir.join("coseno.png")).unwrap().to_rgba8();
        let text = recognize_text(&img).unwrap();
        assert!(text.contains("Similitud del coseno"), "{text}");
        let lines = recognize(&img, Purpose::Read).unwrap();
        assert!(lines.iter().all(|l| l.rect.w > l.rect.h && l.rect.cx > 0.0 && l.rect.cy > 0.0));
    }
}
