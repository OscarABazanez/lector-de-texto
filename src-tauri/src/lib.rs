pub mod app;
#[cfg(target_os = "macos")]
mod bigalloc;
pub mod capture;
pub mod config;
pub mod doc;
pub mod hotkeys;
pub mod lang;
pub mod llm;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod ocr;
pub mod pipeline;
pub mod player;
pub mod secrets;
#[cfg(target_os = "macos")]
pub mod switcher;
pub mod sysvol;
pub mod translate;
pub mod tts;
#[cfg(target_os = "macos")]
pub mod vision;
#[cfg(windows)]
pub mod winrt;

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: bigalloc::BigToSystem = bigalloc::BigToSystem;
