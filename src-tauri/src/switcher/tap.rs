//! Quedarse con un atajo que es de macOS, como ⌘⇥: Lector lee el teclado antes que el sistema y
//! retira esas teclas. Necesita Accesibilidad.
//!
//! Se prefiere a apagar el atajo de Apple porque no deja rastro: al cerrar Lector, aunque sea por un
//! fallo, ⌘⇥ vuelve a ser de macOS.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use objc2_core_foundation::{kCFRunLoopCommonModes, CFMachPort, CFRetained, CFRunLoop};
use objc2_core_graphics::{CGEvent, CGEventField, CGEventFlags, CGEventType};

use super::Key;

type Callback = unsafe extern "C-unwind" fn(*mut c_void, CGEventType, NonNull<CGEvent>, *mut c_void) -> *mut CGEvent;

extern "C" {
    fn CGEventTapCreate(at: u32, place: u32, options: u32, mask: u64, f: Callback, data: *mut c_void) -> *mut CFMachPort;
    fn CGEventTapEnable(tap: *mut CFMachPort, on: bool);
}

/// Los modificadores que cuentan para un atajo: ⌃⌥⇧⌘.
pub const MODS: u64 = 0x1e_0000;
const SHIFT: u64 = 0x2_0000;

/// El atajo que se retira: código de tecla en los 16 bits altos y modificadores en el resto. 0 = ninguno.
static COMBO: AtomicU64 = AtomicU64::new(0);
static TAP: AtomicPtr<CFMachPort> = AtomicPtr::new(std::ptr::null_mut());
/// Con el panel abierto también se retiran Esc y las flechas.
pub static OPEN: AtomicBool = AtomicBool::new(false);
static SEND: OnceLock<Box<dyn Fn(Key, bool) + Send + Sync>> = OnceLock::new();

/// Empieza a retirar el atajo (`mods` como en `CGEventFlags`) y entrega sus teclas a `send`, que se fija
/// la primera vez. Si falta el permiso, espera a que se dé.
pub fn start(code: u16, mods: u64, send: impl Fn(Key, bool) + Send + Sync + 'static) {
    SEND.get_or_init(|| Box::new(send));
    set((u64::from(code) + 1) << 48 | mods);
    static THREAD: AtomicBool = AtomicBool::new(false);
    if !THREAD.swap(true, Ordering::Relaxed) {
        std::thread::spawn(run);
    }
}

/// Suelta el atajo: vuelve a ser de macOS.
pub fn stop() {
    set(0);
}

fn set(combo: u64) {
    COMBO.store(combo, Ordering::Relaxed);
    let tap = TAP.load(Ordering::Acquire);
    if !tap.is_null() {
        unsafe { CGEventTapEnable(tap, combo != 0) };
    }
}

fn run() {
    let port = loop {
        // Antes que el sistema (0), al principio (0) y con derecho a retirar teclas (0).
        let mask = 1u64 << CGEventType::KeyDown.0 | 1u64 << CGEventType::KeyUp.0;
        let ptr = unsafe { CGEventTapCreate(0, 0, 0, mask, on_key, std::ptr::null_mut()) };
        match NonNull::new(ptr) {
            // SAFETY: función «Create»: es nuestro.
            Some(p) => break unsafe { CFRetained::from_raw(p) },
            None => std::thread::sleep(Duration::from_secs(2)),
        }
    };
    TAP.store(CFRetained::as_ptr(&port).as_ptr(), Ordering::Release);
    unsafe { CGEventTapEnable(TAP.load(Ordering::Relaxed), COMBO.load(Ordering::Relaxed) != 0) };
    let source = CFMachPort::new_run_loop_source(None, Some(&port), 0);
    if let Some(rl) = CFRunLoop::current() {
        rl.add_source(source.as_deref(), unsafe { kCFRunLoopCommonModes });
        CFRunLoop::run();
    }
}

/// Qué significa la tecla, si es de las que se retiran.
fn meaning(combo: u64, open: bool, code: u16, flags: u64) -> Option<Key> {
    if combo == 0 {
        return None;
    }
    let (want, mods, flags) = ((combo >> 48) as u16 - 1, combo & MODS, flags & MODS);
    if code == want && flags == mods {
        return Some(Key::Next);
    }
    if code == want && mods & SHIFT == 0 && flags == mods | SHIFT {
        return Some(Key::Back);
    }
    if !open || flags & !SHIFT != mods & !SHIFT {
        return None;
    }
    Some(match code {
        53 => Key::Cancel,
        123 => Key::Left,
        124 => Key::Right,
        125 => Key::Down,
        126 => Key::Up,
        _ => return None,
    })
}

unsafe extern "C-unwind" fn on_key(_: *mut c_void, kind: CGEventType, ev: NonNull<CGEvent>, _: *mut c_void) -> *mut CGEvent {
    let pass = ev.as_ptr();
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        // macOS lo apaga si tardó en contestar.
        CGEventTapEnable(TAP.load(Ordering::Acquire), COMBO.load(Ordering::Relaxed) != 0);
        return pass;
    }
    let e = Some(ev.as_ref());
    let code = CGEvent::integer_value_field(e, CGEventField::KeyboardEventKeycode) as u16;
    let flags: CGEventFlags = CGEvent::flags(e);
    let Some(key) = meaning(COMBO.load(Ordering::Relaxed), OPEN.load(Ordering::Relaxed), code, flags.0) else {
        return pass;
    };
    // La repetición la lleva el cambiador, igual que con los atajos normales.
    let repeat = CGEvent::integer_value_field(e, CGEventField::KeyboardEventAutorepeat) != 0;
    if let Some(send) = SEND.get().filter(|_| !repeat) {
        send(key, kind == CGEventType::KeyDown);
    }
    std::ptr::null_mut()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: u64 = 0x10_0000;
    const TAB: u64 = 49 << 48 | CMD;

    #[test]
    fn retira_solo_lo_suyo() {
        assert_eq!(meaning(TAB, false, 48, CMD | 0x108), Some(Key::Next));
        assert_eq!(meaning(TAB, false, 48, CMD | SHIFT), Some(Key::Back));
        // ⌥⇥, ⇥ solo y ⌘C pasan de largo; también Esc con el panel cerrado.
        assert_eq!(meaning(TAB, true, 48, 0x8_0000), None);
        assert_eq!(meaning(TAB, true, 48, 0), None);
        assert_eq!(meaning(TAB, true, 8, CMD), None);
        assert_eq!(meaning(TAB, false, 53, CMD), None);
        assert_eq!(meaning(TAB, true, 53, CMD), Some(Key::Cancel));
        assert_eq!(meaning(TAB, true, 123, CMD | SHIFT), Some(Key::Left));
        assert_eq!(meaning(0, true, 48, CMD), None);
    }
}
