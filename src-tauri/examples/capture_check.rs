//! Diagnóstico de captura: tiempo, tamaño y cuánto sale negro en el monitor principal.
//!
//!   cargo run --example capture_check [-- salida.png]

use std::time::Instant;

use lector_lib::capture::{is_blank, FracRect, Screen};

fn main() -> anyhow::Result<()> {
    for i in 0..3 {
        let t0 = Instant::now();
        let screen = Screen::grab(10, 10)?;
        let t_cap = t0.elapsed().as_millis();
        let t1 = Instant::now();
        let jpeg = screen.jpeg()?;
        println!("  captura {t_cap} ms · JPEG {} KB en {} ms", jpeg.len() / 1024, t1.elapsed().as_millis());
        let t2 = Instant::now();
        let img = screen.crop(FracRect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }).expect("captura completa");
        let t_copy = t2.elapsed().as_millis();
        let dark = img.pixels().filter(|p| p.0[0] < 16 && p.0[1] < 16 && p.0[2] < 16).count();
        println!(
            "captura {i}: {}x{} copiada en {t_copy} ms · {:.1} % negro · vacía: {}",
            img.width(),
            img.height(),
            100.0 * dark as f64 / (img.width() * img.height()) as f64,
            is_blank(&img)
        );
        if i == 0 {
            if let Some(path) = std::env::args().nth(1) {
                img.save(&path)?;
            }
        }
    }
    Ok(())
}
