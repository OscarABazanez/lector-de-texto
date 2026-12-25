//! Revisión de los atajos antes de aceptarlos.
//!
//! macOS no avisa de los choques: registrar un atajo que ya es suyo (⌘⇥, ⌘Espacio…) responde «sin
//! error», pero las teclas nunca llegan. Por eso se consulta su lista de atajos activos. Los de
//! otras apps no se pueden consultar.

use serde::Serialize;
use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};

/// Por qué no conviene un atajo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// No se entiende o le falta una tecla para mantener pulsada.
    Invalid,
    /// Ya lo usa otra función de Lector.
    Lector,
    /// Lo usan casi todas las apps (⌘C, ⌘V…): Lector se lo quitaría a todas.
    Common,
    /// Es de macOS, que se queda con las teclas.
    System,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Conflict {
    pub kind: Kind,
    pub text: String,
    /// El cambiador de ventanas puede quedarse con él mientras Lector esté abierto.
    pub can_take: bool,
}

impl Conflict {
    fn new(kind: Kind, text: impl Into<String>) -> Self {
        Self { kind, text: text.into(), can_take: false }
    }
}

/// El atajo como lo escribe cada sistema: `Ctrl+Alt+L` en Windows, `⌃⌥L` en macOS.
pub fn label(hotkey: &str) -> String {
    if !cfg!(target_os = "macos") {
        return hotkey.to_owned();
    }
    hotkey
        .split('+')
        .map(|part| match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => "⌃".to_owned(),
            "alt" | "option" => "⌥".to_owned(),
            "shift" => "⇧".to_owned(),
            "super" | "cmd" | "command" | "meta" => "⌘".to_owned(),
            "tab" => "⇥".to_owned(),
            "space" => "Espacio".to_owned(),
            "arrowleft" => "←".to_owned(),
            "arrowright" => "→".to_owned(),
            "arrowup" => "↑".to_owned(),
            "arrowdown" => "↓".to_owned(),
            _ => part.trim().to_owned(),
        })
        .collect()
}

/// Revisa `accel`. `others`: los demás atajos de Lector con el nombre de su función. `hold`: el
/// atajo se mantiene pulsado (el cambiador), así que necesita ⌃, ⌥ o ⌘; ⇧ sirve para retroceder.
pub fn check(accel: &str, others: &[(&str, &str)], hold: bool) -> Option<Conflict> {
    let name = label(accel);
    let Ok(s) = accel.parse::<Shortcut>() else {
        return Some(Conflict::new(Kind::Invalid, format!("«{name}» no se puede usar como atajo.")));
    };
    let holdable = s.mods.intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::SUPER | Modifiers::META);
    if hold && !holdable {
        let keys = if cfg!(target_os = "macos") { "⌃, ⌥ o ⌘" } else { "Ctrl, Alt o Win" };
        return Some(Conflict::new(Kind::Invalid, format!("Este atajo necesita {keys}: es la tecla que se mantiene pulsada.")));
    }
    for (what, other) in others {
        if other.parse::<Shortcut>().is_ok_and(|o| clash(&s, &o, hold)) {
            return Some(Conflict::new(Kind::Lector, format!("Lector ya usa {name} para «{what}».")));
        }
    }
    if !holdable && is_typing(s.key) {
        return Some(Conflict::new(Kind::Common, format!("{name} sirve para escribir: dejaría de funcionar en todas las apps.")));
    }
    if let Some(what) = common(&s) {
        return Some(Conflict::new(Kind::Common, format!("{name} es «{what}» en todas las apps: dejaría de funcionar.")));
    }
    #[cfg(target_os = "macos")]
    if let Some(c) = system::conflict(&s, &name, hold) {
        return Some(c);
    }
    None
}

/// ¿Son el mismo atajo? El cambiador usa además el suyo con ⇧, para retroceder.
fn clash(a: &Shortcut, b: &Shortcut, hold: bool) -> bool {
    let strip = |m: Modifiers| if hold { m - Modifiers::SHIFT } else { m };
    a.key == b.key && strip(a.mods) == strip(b.mods)
}

fn is_typing(key: Code) -> bool {
    let k = key.to_string();
    k.starts_with("Key")
        || k.starts_with("Digit")
        || matches!(
            key,
            Code::Tab | Code::Space | Code::Enter | Code::Comma | Code::Period | Code::Slash | Code::Semicolon
                | Code::Quote | Code::BracketLeft | Code::BracketRight | Code::Backslash | Code::Minus
                | Code::Equal | Code::Backquote | Code::IntlBackslash
        )
}

/// Los atajos que casi todas las apps comparten: ⌘ y una letra en macOS, Ctrl en Windows.
fn common(s: &Shortcut) -> Option<&'static str> {
    let main = if cfg!(target_os = "macos") { s.mods == Modifiers::SUPER } else { s.mods == Modifiers::CONTROL };
    if !main {
        return None;
    }
    Some(match s.key {
        Code::KeyC => "Copiar",
        Code::KeyV => "Pegar",
        Code::KeyX => "Cortar",
        Code::KeyZ => "Deshacer",
        Code::KeyA => "Seleccionar todo",
        Code::KeyS => "Guardar",
        Code::KeyF => "Buscar",
        Code::KeyN => "Nuevo",
        Code::KeyO => "Abrir",
        Code::KeyP => "Imprimir",
        Code::KeyT => "Pestaña nueva",
        Code::KeyW => "Cerrar",
        Code::KeyQ if cfg!(target_os = "macos") => "Salir",
        Code::KeyH if cfg!(target_os = "macos") => "Ocultar",
        Code::KeyM if cfg!(target_os = "macos") => "Minimizar",
        Code::Comma if cfg!(target_os = "macos") => "Ajustes",
        _ => return None,
    })
}

#[cfg(target_os = "macos")]
pub mod system {
    //! La lista de atajos de macOS (Ajustes del Sistema → Teclado → Funciones rápidas).

    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::sync::Mutex;

    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_core_foundation::{CFArray, CFRetained};
    use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
    use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};

    use super::{Conflict, Kind};

    pub const CMD: u32 = 0x0100;
    pub const SHIFT: u32 = 0x0200;
    pub const OPT: u32 = 0x0800;
    pub const CTRL: u32 = 0x1000;
    /// La tecla fn: macOS la marca siempre en flechas y teclas F, y en atajos con 🌐.
    const FN: u32 = 0x2_0000;

    #[link(name = "Carbon", kind = "framework")]
    extern "C" {
        fn CopySymbolicHotKeys(out: *mut *mut CFArray) -> i32;
        fn PushSymbolicHotKeyMode(options: u32) -> *mut c_void;
        fn PopSymbolicHotKeyMode(token: *mut c_void);
    }

    /// Código de tecla y modificadores (los de Carbon) de los atajos de macOS que están activos.
    pub fn active() -> Vec<(u16, u32)> {
        let mut out: *mut CFArray = std::ptr::null_mut();
        // SAFETY: función «Copy»: deja en `out` un arreglo que nos pertenece.
        let status = unsafe { CopySymbolicHotKeys(&mut out) };
        let Some(ptr) = NonNull::new(out).filter(|_| status == 0) else { return Vec::new() };
        let list: CFRetained<CFArray> = unsafe { CFRetained::from_raw(ptr) };
        // SAFETY: CFArray y NSArray son intercambiables; contiene diccionarios con llaves de texto.
        let list: &NSArray<NSDictionary<NSString, AnyObject>> = unsafe { &*(&*list as *const CFArray).cast() };
        list.iter()
            .filter_map(|d| {
                let n = |k: &str| -> Option<i64> {
                    let v: Retained<AnyObject> = d.objectForKey(&NSString::from_str(k))?;
                    Some(v.downcast::<NSNumber>().ok()?.as_i64())
                };
                let on = n("kHISymbolicHotKeyEnabled")? != 0;
                let (code, mods) = (n("kHISymbolicHotKeyCode")?, n("kHISymbolicHotKeyModifiers")? as u32);
                (on && (0..0xffff).contains(&code)).then_some((code as u16, mods))
            })
            .collect()
    }

    pub fn carbon_mods(m: Modifiers) -> u32 {
        [
            (Modifiers::SUPER | Modifiers::META, CMD),
            (Modifiers::SHIFT, SHIFT),
            (Modifiers::ALT, OPT),
            (Modifiers::CONTROL, CTRL),
        ]
        .iter()
        .filter(|(k, _)| m.intersects(*k))
        .map(|(_, v)| v)
        .sum()
    }

    /// ¿Está `(code, mods)` entre los de macOS? Un atajo con fn y letra (🌐Q) no es el de la letra.
    pub(super) fn taken(list: &[(u16, u32)], code: u16, mods: u32) -> bool {
        // Teclas F, flechas, Inicio, Fin, Re Pág, Av Pág, Supr: traen fn sin que se pulse.
        let has_fn = matches!(code, 96..=101 | 103 | 105..=107 | 109 | 111 | 113..=126);
        list.iter().any(|&(c, m)| c == code && m & !FN == mods && (has_fn || m & FN == 0))
    }

    /// ¿Es `s` uno de los de macOS que hay en `list`?
    pub fn is_taken(list: &[(u16, u32)], s: &Shortcut) -> bool {
        keycode(s.key).is_some_and(|code| taken(list, code, carbon_mods(s.mods)))
    }

    pub(super) fn conflict(s: &Shortcut, name: &str, hold: bool) -> Option<Conflict> {
        let (code, mods) = (keycode(s.key)?, carbon_mods(s.mods));
        let list = active();
        // El cambiador usa también el atajo con ⇧.
        if !taken(&list, code, mods) && !(hold && taken(&list, code, mods | SHIFT)) {
            return None;
        }
        let what = match (code, mods & !SHIFT) {
            (48, CMD) => "cambiar de app",
            (49, CMD) => "Spotlight",
            (126, CTRL) => "Mission Control",
            (123 | 124, CTRL) => "cambiar de escritorio",
            _ => "uno de sus atajos",
        };
        Some(Conflict {
            kind: Kind::System,
            text: format!("macOS ya usa {name} para {what} y se queda con las teclas."),
            can_take: hold,
        })
    }

    static MODE: Mutex<usize> = Mutex::new(0);

    /// Mientras se graba un atajo en Ajustes, macOS deja pasar los suyos para que se puedan ver
    /// (necesita Accesibilidad; sin ella no hace nada). Llamar desde el hilo principal.
    pub fn suspend(on: bool) {
        let mut token = MODE.lock().unwrap();
        // SAFETY: `token` es el que dio el Push anterior y se devuelve una sola vez.
        unsafe {
            if on && *token == 0 {
                *token = PushSymbolicHotKeyMode(1) as usize;
            } else if !on && *token != 0 {
                PopSymbolicHotKeyMode(*token as *mut c_void);
                *token = 0;
            }
        }
    }

    /// Código de tecla virtual de macOS (posición física en un teclado ANSI).
    pub fn keycode(key: Code) -> Option<u16> {
        Some(match key {
            Code::KeyA => 0, Code::KeyS => 1, Code::KeyD => 2, Code::KeyF => 3, Code::KeyH => 4,
            Code::KeyG => 5, Code::KeyZ => 6, Code::KeyX => 7, Code::KeyC => 8, Code::KeyV => 9,
            Code::IntlBackslash => 10, Code::KeyB => 11, Code::KeyQ => 12, Code::KeyW => 13,
            Code::KeyE => 14, Code::KeyR => 15, Code::KeyY => 16, Code::KeyT => 17,
            Code::Digit1 => 18, Code::Digit2 => 19, Code::Digit3 => 20, Code::Digit4 => 21,
            Code::Digit6 => 22, Code::Digit5 => 23, Code::Equal => 24, Code::Digit9 => 25,
            Code::Digit7 => 26, Code::Minus => 27, Code::Digit8 => 28, Code::Digit0 => 29,
            Code::BracketRight => 30, Code::KeyO => 31, Code::KeyU => 32, Code::BracketLeft => 33,
            Code::KeyI => 34, Code::KeyP => 35, Code::Enter => 36, Code::KeyL => 37, Code::KeyJ => 38,
            Code::Quote => 39, Code::KeyK => 40, Code::Semicolon => 41, Code::Backslash => 42,
            Code::Comma => 43, Code::Slash => 44, Code::KeyN => 45, Code::KeyM => 46,
            Code::Period => 47, Code::Tab => 48, Code::Space => 49, Code::Backquote => 50,
            Code::Backspace => 51, Code::Escape => 53, Code::F17 => 64, Code::F18 => 79,
            Code::F19 => 80, Code::F20 => 90, Code::F5 => 96, Code::F6 => 97, Code::F7 => 98,
            Code::F3 => 99, Code::F8 => 100, Code::F9 => 101, Code::F11 => 103, Code::F13 => 105,
            Code::F16 => 106, Code::F14 => 107, Code::F10 => 109, Code::F12 => 111, Code::F15 => 113,
            Code::Home => 115, Code::PageUp => 116, Code::Delete => 117, Code::F4 => 118,
            Code::End => 119, Code::F2 => 120, Code::PageDown => 121, Code::F1 => 122,
            Code::ArrowLeft => 123, Code::ArrowRight => 124, Code::ArrowDown => 125,
            Code::ArrowUp => 126,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OTHERS: [(&str, &str); 2] = [("Leer", "Ctrl+Alt+L"), ("Traducir", "Ctrl+Alt+T")];

    #[test]
    fn detecta_los_de_lector() {
        let c = check("Alt+Ctrl+L", &OTHERS, false).unwrap();
        assert_eq!(c.kind, Kind::Lector);
        // El cambiador también usa el suyo con ⇧.
        assert_eq!(check("Ctrl+Alt+Shift+L", &OTHERS, true).unwrap().kind, Kind::Lector);
        assert!(check("Ctrl+Alt+Shift+K", &OTHERS, false).is_none());
    }

    #[test]
    fn el_cambiador_necesita_una_tecla_que_mantener() {
        assert_eq!(check("Shift+F5", &OTHERS, true).unwrap().kind, Kind::Invalid);
        assert_eq!(check("esto no es", &OTHERS, true).unwrap().kind, Kind::Invalid);
    }

    #[test]
    fn no_deja_quitar_los_de_todas_las_apps() {
        let copy = if cfg!(target_os = "macos") { "Super+C" } else { "Ctrl+C" };
        assert_eq!(check(copy, &OTHERS, false).unwrap().kind, Kind::Common);
        assert_eq!(check("Shift+A", &OTHERS, false).unwrap().kind, Kind::Common);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn compara_con_los_de_macos() {
        use system::{taken, CMD, CTRL, OPT, SHIFT};
        // ⌘⇥, ⌃↑ (con fn implícito) y 🌐Q.
        let list = [(48, CMD), (126, 0x2_0000 | CTRL), (12, 0x2_0000)];
        assert!(taken(&list, 48, CMD));
        assert!(!taken(&list, 48, OPT));
        assert!(!taken(&list, 48, CMD | SHIFT));
        assert!(taken(&list, 126, CTRL));
        assert!(!taken(&list, 12, 0));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn lee_la_lista_del_sistema() {
        assert!(!system::active().is_empty());
    }
}
