//! Traducir en su lugar: OCR local (PaddleOCR en Windows, Vision en macOS) → párrafos con su
//! posición y colores → Haiku traduce sólo el texto → la página dibuja la traducción encima de la
//! captura, en el mismo sitio.

pub mod geom;
pub mod layout;
pub mod models;
#[cfg(windows)]
pub mod paddle;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use image::RgbaImage;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::lang::Lang;
use crate::llm::claude::{self, ClaudeClient, MissingKey};
use crate::llm::{self, Cancelled};
use layout::{Block, OutLine, SrcLine};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Download,
    Ocr,
    Translating,
    Done,
    Empty,
    Offline,
    Error,
}

/// Lo que se le manda a la tarjeta.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TrEvent {
    Status { stage: Stage, detail: String },
    Download { done: u64, total: u64 },
    /// Geometría en píxeles de la captura (`width`×`height`).
    Layout { width: u32, height: u32, blocks: Vec<Block>, erase: Vec<OutLine> },
    Block { id: usize, text: String },
}

pub trait TrUi: Send + Sync + 'static {
    fn emit(&self, ev: TrEvent);
}

/// Traducción en curso; soltarla la cancela.
pub struct Job {
    cancel: CancellationToken,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Confianza mínima de una línea; por debajo suele ser un icono o emoji leído como letras. La de
/// Vision es muy gruesa (1, 0.5 o 0.3, y una línea en chino perfecta salió con 0.3): no se filtra.
#[cfg(windows)]
const MIN_SCORE: f32 = 0.75;
#[cfg(not(windows))]
const MIN_SCORE: f32 = 0.0;

/// Tras este tiempo sin traducir, el OCR sale de la memoria.
const IDLE_UNLOAD: Duration = Duration::from_secs(60);

#[cfg(windows)]
static ENGINE: Mutex<Option<paddle::Engine>> = Mutex::new(None);
static LAST_USE: Mutex<Option<Instant>> = Mutex::new(None);

fn status(ui: &dyn TrUi, stage: Stage, detail: impl Into<String>) {
    ui.emit(TrEvent::Status { stage, detail: detail.into() });
}

pub fn start(llm: Arc<ClaudeClient>, ui: Arc<dyn TrUi>, img: RgbaImage, target: Lang, free_memory: bool) -> Job {
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    // El runtime de Tauri: sirve desde cualquier hilo, también el principal.
    tauri::async_runtime::spawn(async move {
        let result = run(&llm, ui.as_ref(), img, target, &token).await;
        if free_memory {
            schedule_unload();
        }
        let Err(e) = result else { return };
        if token.is_cancelled() || e.is::<Cancelled>() {
            return;
        }
        eprintln!("traducción: {e:#}");
        if claude::is_unreachable(&e) {
            status(ui.as_ref(), Stage::Offline, "Reconocí el texto, pero sin internet no pude traducirlo.");
        } else if e.is::<MissingKey>() {
            status(ui.as_ref(), Stage::Error, "Falta la API key de Anthropic para traducir; configúrala en Ajustes.");
        } else {
            status(ui.as_ref(), Stage::Error, format!("{e:#}"));
        }
    });
    Job { cancel }
}

async fn run(llm: &ClaudeClient, ui: &dyn TrUi, img: RgbaImage, target: Lang, cancel: &CancellationToken) -> Result<()> {
    if !cfg!(any(windows, target_os = "macos")) {
        anyhow::bail!("Traducir en su lugar no está disponible en este sistema");
    }
    if models::NEEDED && !models::installed() {
        status(ui, Stage::Download, "");
        let mut last = 0u64;
        tokio::select! {
            _ = cancel.cancelled() => return Err(Cancelled.into()),
            r = models::download(|done, total| {
                // Un aviso por cada ~1 % basta para la barra.
                if done == total || done.saturating_sub(last) > total / 100 {
                    last = done;
                    ui.emit(TrEvent::Download { done, total });
                }
            }) => r?,
        }
    }
    status(ui, Stage::Ocr, "");
    let t0 = Instant::now();
    let (width, height) = img.dimensions();
    let lay = tokio::task::spawn_blocking(move || -> Result<layout::Layout> {
        let lines = ocr(&img)?;
        Ok(layout::build(lines, &img, MIN_SCORE))
    })
    .await??;
    eprintln!(
        "traducción: OCR {}x{} → {} bloques en {} ms",
        width,
        height,
        lay.blocks.len(),
        t0.elapsed().as_millis()
    );
    if cancel.is_cancelled() {
        return Err(Cancelled.into());
    }
    let sources: Vec<String> = lay.blocks.iter().map(|b| b.source.clone()).collect();
    ui.emit(TrEvent::Layout { width, height, blocks: lay.blocks, erase: lay.erase });
    if sources.is_empty() {
        status(ui, Stage::Empty, "No encontré texto en la zona.");
        return Ok(());
    }
    status(ui, Stage::Translating, "");
    let t1 = Instant::now();
    let mut got: Vec<Option<String>> = vec![None; sources.len()];
    llm::translate::translate(llm, &sources, target, cancel, |id, text| {
        if id < sources.len() {
            got[id] = Some(text.clone());
            ui.emit(TrEvent::Block { id, text });
        }
    })
    .await?;
    // A veces el modelo devuelve un bloque en japonés tal cual, o se salta uno: se piden otra vez
    // sólo esos (una vez).
    let missing: Vec<usize> = (0..sources.len())
        .filter(|&i| got[i].as_deref().is_none_or(|t| untranslated(&sources[i], t)))
        .collect();
    if !missing.is_empty() {
        eprintln!("traducción: {} bloques sin traducir; se reintenta", missing.len());
        let retry: Vec<String> = missing.iter().map(|&i| sources[i].clone()).collect();
        llm::translate::translate(llm, &retry, target, cancel, |k, text| {
            if let Some(&id) = missing.get(k) {
                ui.emit(TrEvent::Block { id, text });
            }
        })
        .await?;
    }
    eprintln!("traducción: Haiku en {} ms", t1.elapsed().as_millis());
    status(ui, Stage::Done, "");
    Ok(())
}

/// La «traducción» es el mismo texto en japonés o chino (no se tradujo).
fn untranslated(source: &str, text: &str) -> bool {
    let norm = |t: &str| t.chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    source.chars().any(layout::is_cjk) && norm(source) == norm(text)
}

/// Reconoce el texto con el motor en memoria (lo carga si hace falta).
#[cfg(windows)]
fn ocr(img: &RgbaImage) -> Result<Vec<SrcLine>> {
    use anyhow::Context;
    let mut guard = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        let t0 = Instant::now();
        let dir = models::dir().context("no se encontró la carpeta de los modelos")?;
        *guard = Some(paddle::Engine::load(&dir)?);
        eprintln!("traducción: OCR cargado en {} ms", t0.elapsed().as_millis());
    }
    let lines = guard.as_mut().expect("motor cargado").recognize(img)?;
    *LAST_USE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    Ok(lines.into_iter().map(|l| SrcLine { rect: l.rect, text: l.text, score: l.score }).collect())
}

/// Vision (el OCR de macOS) no necesita cargarse ni descargarse: el sistema lo administra.
#[cfg(target_os = "macos")]
fn ocr(img: &RgbaImage) -> Result<Vec<SrcLine>> {
    let lines = crate::vision::recognize(img, crate::vision::Purpose::Translate)?;
    Ok(lines.into_iter().map(|l| SrcLine { rect: l.rect, text: l.text, score: l.score }).collect())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn ocr(_img: &RgbaImage) -> Result<Vec<SrcLine>> {
    anyhow::bail!("Traducir en su lugar no está disponible en este sistema")
}

/// Saca el OCR de la memoria si nadie lo usa en `IDLE_UNLOAD`.
fn schedule_unload() {
    tauri::async_runtime::spawn(async {
        tokio::time::sleep(IDLE_UNLOAD + Duration::from_millis(200)).await;
        let idle = LAST_USE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|t| t.elapsed() >= IDLE_UNLOAD);
        if idle {
            unload();
        }
    });
}

/// Libera el motor ahora (al borrar los modelos, o tras el tiempo sin uso).
pub fn unload() {
    #[cfg(windows)]
    {
        // `try_lock`: si está reconociendo, ya se liberará en la siguiente revisión.
        if let Ok(mut guard) = ENGINE.try_lock() {
            if guard.take().is_some() {
                eprintln!("traducción: OCR liberado de la memoria");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn detecta_bloques_sin_traducir() {
        assert!(super::untranslated("１月、パンチの", "１月、パンチの"));
        assert!(super::untranslated("本当パンチ君", "本当 パンチ君。"));
        assert!(!super::untranslated("本当パンチ君", "De verdad, Punch"));
        // Lo que ya estaba en español puede volver igual.
        assert!(!super::untranslated("Mostrar traducción", "Mostrar traducción"));
    }
}
