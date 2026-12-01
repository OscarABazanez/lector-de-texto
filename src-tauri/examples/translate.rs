//! Prueba de «Traducir en su lugar» sin interfaz: descarga los modelos si faltan, reconoce el texto
//! de cada imagen con PaddleOCR, lo agrupa en párrafos y (con --traducir) lo traduce con Claude.
//!
//!   cargo run --example translate -- captura.png
//!   cargo run --example translate -- --traducir --en --cajas C:\temp captura.png
//!
//! Imprime el tiempo de cada paso y, al final, la memoria pico del proceso.

use std::time::Instant;

use lector_lib::lang::Lang;
use lector_lib::llm::{self, ClaudeClient};
use lector_lib::secrets;
use lector_lib::translate::{layout, models};

#[cfg(windows)]
fn peak_mb() -> f64 {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS::default();
    // SAFETY: estructura del tamaño indicado; el proceso actual siempre es válido.
    unsafe {
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut c, std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32);
    }
    c.PeakWorkingSetSize as f64 / 1_048_576.0
}

#[cfg(windows)]
fn now_mb() -> f64 {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS::default();
    // SAFETY: igual que arriba.
    unsafe {
        let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut c, std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32);
    }
    c.WorkingSetSize as f64 / 1_048_576.0
}

#[cfg(windows)]
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    use lector_lib::translate::paddle::Engine;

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
    let base = now_mb();
    println!("memoria al iniciar: {base:.0} MB");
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
    let mut engine = Engine::load(&models::dir().unwrap())?;
    println!("modelos cargados en {} ms · memoria {:.0} MB", t.elapsed().as_millis(), now_mb());

    let mut last_blocks = Vec::new();
    let mut last_layout = serde_json::Value::Null;
    for path in &images {
        let img = image::open(path)?.to_rgba8();
        let t = Instant::now();
        let lines = engine.recognize(&img)?;
        let ocr_ms = t.elapsed().as_millis();
        let n = lines.len();
        if std::env::var("LINEAS").is_ok() {
            for l in &lines {
                let r = &l.rect;
                println!("    línea cx {:6.1} cy {:6.1} w {:6.1} h {:5.1} {:5.1}° s {:.2} · {}", r.cx, r.cy, r.w, r.h, r.angle.to_degrees(), l.score, l.text);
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
        let lay = layout::build(
            lines.into_iter().map(|l| layout::SrcLine { rect: l.rect, text: l.text, score: l.score }).collect(),
            &img,
        );
        println!(
            "\n== {path} ({}x{}) · OCR {ocr_ms} ms · {n} líneas · {} bloques · memoria {:.0} MB (pico {:.0})",
            img.width(),
            img.height(),
            lay.blocks.len(),
            now_mb(),
            peak_mb()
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
    for dll in ["DirectML.dll", "d3d12.dll", "dxgi.dll"] {
        let name: Vec<u16> = dll.encode_utf16().chain([0]).collect();
        // SAFETY: cadena UTF-16 terminada en 0; sólo consulta si el módulo está cargado.
        let loaded = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(windows::core::PCWSTR(name.as_ptr())) }.is_ok();
        println!("{dll} cargada: {loaded}");
    }
    drop(engine);
    println!("\nmotor liberado · memoria {:.0} MB · pico del proceso {:.0} MB (+{:.0} sobre el inicio)", now_mb(), peak_mb(), peak_mb() - base);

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

#[cfg(not(windows))]
fn main() {
    eprintln!("El OCR local todavía sólo funciona en Windows.");
}
