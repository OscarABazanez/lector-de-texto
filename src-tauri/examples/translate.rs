//! Prueba de «Traducir en su lugar» sin interfaz: reconoce el texto de cada imagen con el OCR de
//! cada sistema (PaddleOCR en Windows, que descarga sus modelos si faltan; Vision en macOS), lo
//! agrupa en párrafos y (con --traducir) lo traduce con Claude.
//!
//!   cargo run --example translate -- captura.png
//!   cargo run --example translate -- --traducir --en --cajas C:\temp captura.png
//!   LINEAS=1 cargo run --example translate -- captura.png      (cada línea del OCR)
//!
//! Imprime el tiempo de cada paso y, en Windows, la memoria pico del proceso.

use std::time::Instant;

use lector_lib::lang::Lang;
use lector_lib::llm::{self, ClaudeClient};
use lector_lib::secrets;
use lector_lib::translate::layout::{self, SrcLine};

#[cfg(windows)]
mod ocr {
    use std::time::Instant;

    use lector_lib::translate::layout::SrcLine;
    use lector_lib::translate::models;
    use lector_lib::translate::paddle::Engine;

    pub const MIN_SCORE: f32 = 0.75;

    fn memory() -> windows::Win32::System::ProcessStatus::PROCESS_MEMORY_COUNTERS {
        use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows::Win32::System::Threading::GetCurrentProcess;
        let mut c = PROCESS_MEMORY_COUNTERS::default();
        // SAFETY: estructura del tamaño indicado; el proceso actual siempre es válido.
        unsafe {
            let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut c, std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32);
        }
        c
    }

    pub fn now_mb() -> Option<f64> {
        Some(memory().WorkingSetSize as f64 / 1_048_576.0)
    }

    pub fn peak_mb() -> Option<f64> {
        Some(memory().PeakWorkingSetSize as f64 / 1_048_576.0)
    }

    pub struct Ocr(Engine);

    impl Ocr {
        pub async fn load() -> anyhow::Result<Self> {
            if !models::installed() {
                let t = Instant::now();
                let mut last = 0;
                models::download(|done, total| {
                    let pct = done * 100 / total.max(1);
                    if pct >= last + 10 || done == total {
                        last = pct;
                        println!("descargando modelos: {pct}% ({} de {} MB)", done >> 20, total >> 20);
                    }
                })
                .await?;
                println!("descarga en {:.1} s", t.elapsed().as_secs_f32());
            }
            let t = Instant::now();
            let engine = Engine::load(&models::dir().unwrap())?;
            println!("modelos cargados en {} ms · memoria {:.0} MB", t.elapsed().as_millis(), now_mb().unwrap_or(0.0));
            Ok(Self(engine))
        }

        pub fn recognize(&mut self, img: &image::RgbaImage) -> anyhow::Result<Vec<SrcLine>> {
            let lines = self.0.recognize(img)?;
            Ok(lines.into_iter().map(|l| SrcLine { rect: l.rect, text: l.text, score: l.score }).collect())
        }

        /// DirectML y Direct3D se cargan en diferido: no deberían haberse cargado.
        pub fn report(self) {
            for dll in ["DirectML.dll", "d3d12.dll", "dxgi.dll"] {
                let name: Vec<u16> = dll.encode_utf16().chain([0]).collect();
                // SAFETY: cadena UTF-16 terminada en 0; sólo consulta si el módulo está cargado.
                let loaded = unsafe {
                    windows::Win32::System::LibraryLoader::GetModuleHandleW(windows::core::PCWSTR(name.as_ptr()))
                }
                .is_ok();
                println!("{dll} cargada: {loaded}");
            }
            drop(self);
            println!("\nmotor liberado · memoria {:.0} MB", now_mb().unwrap_or(0.0));
        }
    }
}

#[cfg(target_os = "macos")]
mod ocr {
    use lector_lib::translate::layout::SrcLine;
    use lector_lib::vision::{self, Purpose};

    /// La confianza de Vision es muy gruesa: no se filtra por ella (ver `translate::MIN_SCORE`).
    pub const MIN_SCORE: f32 = 0.0;

    pub fn now_mb() -> Option<f64> {
        None
    }

    pub fn peak_mb() -> Option<f64> {
        None
    }

    pub struct Ocr;

    impl Ocr {
        pub async fn load() -> anyhow::Result<Self> {
            Ok(Self)
        }

        pub fn recognize(&mut self, img: &image::RgbaImage) -> anyhow::Result<Vec<SrcLine>> {
            let lines = vision::recognize(img, Purpose::Translate)?;
            Ok(lines.into_iter().map(|l| SrcLine { rect: l.rect, text: l.text, score: l.score }).collect())
        }

        pub fn report(self) {}
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut images = Vec::new();
    let (mut translate, mut target) = (false, Lang::Es);
    let mut debug: Option<String> = None;
    let mut json_out: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--traducir" => translate = true,
            "--en" => target = Lang::En,
            "--cajas" => debug = args.next(),
            "--json" => json_out = args.next(),
            _ => images.push(a),
        }
    }
    let base = ocr::now_mb();
    if let Some(mb) = base {
        println!("memoria al iniciar: {mb:.0} MB");
    }
    let mut engine = ocr::Ocr::load().await?;

    let mut last_blocks = Vec::new();
    let mut last_layout = serde_json::Value::Null;
    for path in &images {
        let img = image::open(path)?.to_rgba8();
        let t = Instant::now();
        let lines: Vec<SrcLine> = engine.recognize(&img)?;
        let ocr_ms = t.elapsed().as_millis();
        let n = lines.len();
        if std::env::var("LINEAS").is_ok() {
            for l in &lines {
                let r = &l.rect;
                println!(
                    "    línea cx {:6.1} cy {:6.1} w {:6.1} h {:5.1} {:5.1}° s {:.2} · {}",
                    r.cx,
                    r.cy,
                    r.w,
                    r.h,
                    r.angle.to_degrees(),
                    l.score,
                    l.text
                );
            }
        }
        if let Some(dir) = &debug {
            let mut out = img.clone();
            for l in &lines {
                let c = l.rect.corners();
                for i in 0..4 {
                    draw_line(&mut out, c[i], c[(i + 1) % 4]);
                }
            }
            let name = std::path::Path::new(path).file_stem().unwrap().to_string_lossy().to_string();
            out.save(std::path::Path::new(dir).join(format!("{name}_cajas.png")))?;
        }
        let lay = layout::build(lines, &img, ocr::MIN_SCORE);
        let memory = match (ocr::now_mb(), ocr::peak_mb()) {
            (Some(now), Some(peak)) => format!(" · memoria {now:.0} MB (pico {peak:.0})"),
            _ => String::new(),
        };
        println!(
            "\n== {path} ({}x{}) · OCR {ocr_ms} ms · {n} líneas · {} bloques{memory}",
            img.width(),
            img.height(),
            lay.blocks.len(),
        );
        for b in &lay.blocks {
            let l = &b.lines[0];
            println!("  [{}] {:>5.1}° · {} líneas · fondo {} tinta {} · {}", b.id, l.angle, b.lines.len(), l.bg[0], l.ink, b.source);
        }
        for e in &lay.erase {
            println!("  (furigana) {}", e.text);
        }
        last_layout = serde_json::json!({"width": img.width(), "height": img.height(), "blocks": lay.blocks, "erase": lay.erase});
        last_blocks = lay.blocks;
    }
    engine.report();
    if let (Some(base), Some(peak)) = (base, ocr::peak_mb()) {
        println!("pico del proceso {peak:.0} MB (+{:.0} sobre el inicio)", peak - base);
    }

    if translate && !last_blocks.is_empty() {
        let key = secrets::get_api_key().map(|(k, _)| k);
        let llm = ClaudeClient::new("claude-haiku-5-5", key);
        let sources: Vec<String> = last_blocks.iter().map(|b| b.source.clone()).collect();
        let t = Instant::now();
        let cancel = tokio_util::sync::CancellationToken::new();
        let mut out: Vec<(usize, String)> = Vec::new();
        llm::translate::translate(&llm, &sources, target, &cancel, |i, text| {
            println!("[{:5.2}s] {i}: {text}", t.elapsed().as_secs_f32());
            out.push((i, text));
        })
        .await?;
        if let Some(path) = &json_out {
            let data = serde_json::json!({"layout": last_layout, "translations": out});
            std::fs::write(path, serde_json::to_string_pretty(&data)?)?;
        }
    }
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
fn draw_line(img: &mut image::RgbaImage, a: (f32, f32), b: (f32, f32)) {
    let steps = ((b.0 - a.0).abs().max((b.1 - a.1).abs()) as usize).max(1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let (x, y) = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        if x >= 0.0 && y >= 0.0 && (x as u32) < img.width() && (y as u32) < img.height() {
            img.put_pixel(x as u32, y as u32, image::Rgba([255, 0, 0, 255]));
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {
    eprintln!("El OCR local sólo funciona en Windows y macOS.");
}
