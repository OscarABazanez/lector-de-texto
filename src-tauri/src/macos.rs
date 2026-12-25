//! Detalles de macOS: el permiso de Grabación de pantalla, el notch y las ventanas que deben quedar
//! encima de todo (también de la barra de menús, del Dock y de las apps en pantalla completa).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use objc2::runtime::NSObjectProtocol;
use objc2::{sel, MainThreadMarker};
use objc2_app_kit::{NSPopUpMenuWindowLevel, NSScreen, NSStatusWindowLevel, NSWindow, NSWindowCollectionBehavior};
use tauri::{AppHandle, Runtime, WebviewWindow};

/// ¿Puede Lector capturar la pantalla? Sin el permiso macOS no da error al capturar: devuelve
/// sólo el fondo de escritorio, sin las ventanas.
pub fn screen_capture_allowed() -> bool {
    objc2_core_graphics::CGPreflightScreenCaptureAccess()
}

/// Pide el permiso. La primera vez macOS muestra su aviso y agrega Lector a la lista de Ajustes
/// del Sistema → Privacidad y seguridad → Grabación de pantalla, pero no lo repite nunca: en los
/// siguientes intentos se abre esa lista.
pub fn request_screen_capture() {
    static ASKED: AtomicBool = AtomicBool::new(false);
    if ASKED.swap(true, Ordering::Relaxed) {
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
            .spawn();
    } else {
        objc2_core_graphics::CGRequestScreenCaptureAccess();
    }
}

/// El notch de la pantalla que empieza en `x` y mide `w` de ancho (puntos de AppKit): su centro
/// desde el borde izquierdo de esa pantalla, su ancho y su alto. `None` si no tiene: monitores
/// externos, Macs sin notch y macOS 11, que no sabe de él.
pub fn notch<R: Runtime>(app: &AppHandle<R>, x: f64, w: f64) -> Option<(f64, f64, f64)> {
    let read = move |mtm: MainThreadMarker| -> Option<(f64, f64, f64)> {
        let s = NSScreen::screens(mtm).iter().find(|s| {
            let f = s.frame();
            (f.origin.x - x).abs() < 1.0 && (f.size.width - w).abs() < 1.0
        })?;
        // Desde macOS 12, el primero de las Macs con notch.
        if !s.respondsToSelector(sel!(auxiliaryTopLeftArea)) {
            return None;
        }
        // Las zonas libres de la barra de menús a cada lado del notch, en coordenadas globales.
        let (f, l, r) = (s.frame(), s.auxiliaryTopLeftArea(), s.auxiliaryTopRightArea());
        let h = s.safeAreaInsets().top;
        let (a, b) = (l.origin.x + l.size.width - f.origin.x, r.origin.x - f.origin.x);
        (l.size.width > 0.0 && r.size.width > 0.0 && h > 0.0 && b > a).then_some(((a + b) / 2.0, b - a, h))
    };
    if let Some(mtm) = MainThreadMarker::new() {
        return read(mtm);
    }
    // NSScreen sólo se usa desde el hilo principal.
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(MainThreadMarker::new().and_then(read));
    })
    .ok()?;
    rx.recv_timeout(Duration::from_secs(1)).ok().flatten()
}

#[derive(Clone, Copy, Debug)]
pub enum Level {
    /// La isla y la tarjeta de traducción: encima de las ventanas y de la barra de menús.
    Status,
    /// La selección: encima de todo, también del Dock, para cubrir la pantalla entera.
    PopUp,
}

/// Deja la ventana en `level`, en todos los escritorios y sobre las apps en pantalla completa.
/// Hay que llamarla después de `set_always_on_top`, que la regresaría al nivel flotante.
pub fn float<R: Runtime>(win: &WebviewWindow<R>, level: Level) {
    let w = win.clone();
    let _ = win.run_on_main_thread(move || {
        let Ok(ptr) = w.ns_window() else { return };
        // SAFETY: `ns_window` es el NSWindow de la ventana, vivo mientras ella exista, y AppKit se
        // usa desde el hilo principal.
        let ns: &NSWindow = unsafe { &*ptr.cast::<NSWindow>() };
        ns.setLevel(match level {
            Level::Status => NSStatusWindowLevel,
            Level::PopUp => NSPopUpMenuWindowLevel,
        });
        ns.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
    });
}

/// Le regresa al sistema la memoria que ya se soltó y que el asignador guarda para después (una captura
/// de pantalla deja decenas de MB).
pub fn give_back_memory() {
    extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // SAFETY: con zona nula y meta 0 recorre todas las zonas y suelta lo que pueda.
    unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
}
