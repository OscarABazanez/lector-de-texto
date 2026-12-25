// Sin consola en las compilaciones de release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // El mismo programa hace de proceso auxiliar para el OCR.
    #[cfg(target_os = "macos")]
    if lector_lib::vision::helper::serve() {
        return;
    }
    lector_lib::app::run();
}
