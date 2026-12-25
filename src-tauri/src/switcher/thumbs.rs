//! Miniaturas de las ventanas e iconos de las apps.
//!
//! Las miniaturas usan ScreenCaptureKit (macOS 14): es la única vía que también captura las
//! minimizadas. Se carga al usarla y no se enlaza, para que Lector siga abriendo en macOS 11; ahí el
//! panel muestra el icono de la app.

use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::{autoreleasepool, Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, AllocAnyThread};
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImageCompressionFactor, NSRunningApplication};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSNumber, NSPoint, NSRect, NSSize};

use super::panel::Image;

extern "C" {
    fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
}

/// Un objeto que se usa desde otro hilo, uno a la vez.
struct Shared<T>(T);
unsafe impl<T> Send for Shared<T> {}
unsafe impl<T> Sync for Shared<T> {}

impl<T> Shared<T> {
    fn get(&self) -> &T {
        &self.0
    }
}

fn available() -> bool {
    let path = c"/System/Library/Frameworks/ScreenCaptureKit.framework/ScreenCaptureKit";
    unsafe { dlopen(path.as_ptr(), 1) };
    AnyClass::get(c"SCScreenshotManager").is_some()
}

/// Captura las ventanas `ids` (id, ancho, alto), a `tall` píxeles de alto, y entrega cada una en cuanto está. Bloquea hasta
/// terminar; `go` corta el resto si el panel ya se cerró.
pub fn capture(ids: &[(u32, f64, f64)], tall: f64, go: &(dyn Fn() -> bool + Sync), each: &(dyn Fn(u32, Image) + Sync)) {
    if ids.is_empty() || !available() {
        return;
    }
    let Some(windows) = shareable() else { return };
    let next = AtomicUsize::new(0);
    // De cuatro en cuatro: una ráfaga grande puede atorar el servicio de captura de macOS.
    std::thread::scope(|s| {
        for _ in 0..ids.len().min(4) {
            s.spawn(|| loop {
                let Some(&(id, w, h)) = ids.get(next.fetch_add(1, Ordering::Relaxed)) else { return };
                if !go() {
                    return;
                }
                autoreleasepool(|_| {
                    let found = windows.get().iter().find(|x| {
                        let wid: u32 = unsafe { msg_send![&**x, windowID] };
                        wid == id
                    });
                    if let Some(img) = found.and_then(|win| shot(&win, w, h, tall)) {
                        each(id, img);
                    }
                });
            });
        }
    });
}

/// Las ventanas que ScreenCaptureKit puede capturar.
fn shareable() -> Option<Shared<Retained<NSArray<AnyObject>>>> {
    let cls = AnyClass::get(c"SCShareableContent")?;
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |content: *mut AnyObject, _err: *mut AnyObject| {
        // SAFETY: el contenido es válido durante la llamada; se retiene su lista.
        let list: Option<Retained<NSArray<AnyObject>>> =
            unsafe { content.as_ref().and_then(|c| msg_send![c, windows]) };
        let _ = tx.send(list.map(Shared));
    });
    let _: () = unsafe {
        msg_send![cls, getShareableContentExcludingDesktopWindows: true, onScreenWindowsOnly: false, completionHandler: &*done]
    };
    rx.recv_timeout(Duration::from_secs(2)).ok().flatten()
}

fn shot(win: &AnyObject, w: f64, h: f64, tall: f64) -> Option<Image> {
    let k = (tall / h).min(2.0);
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |img: *mut CGImage, _err: *mut AnyObject| {
        // SAFETY: la imagen es válida durante la llamada.
        let _ = tx.send(unsafe { img.as_ref() }.filter(|i| !blank(i)).map(Image::new));
    });
    unsafe {
        let filter: Allocated<AnyObject> = msg_send![AnyClass::get(c"SCContentFilter")?, alloc];
        let filter: Retained<AnyObject> = msg_send![filter, initWithDesktopIndependentWindow: win];
        let cfg: Retained<AnyObject> = msg_send![AnyClass::get(c"SCStreamConfiguration")?, new];
        let _: () = msg_send![&cfg, setWidth: (w * k).round() as usize];
        let _: () = msg_send![&cfg, setHeight: (h * k).round() as usize];
        let _: () = msg_send![&cfg, setShowsCursor: false];
        let _: () = msg_send![&cfg, setIgnoreShadowsSingleWindow: true];
        let _: () = msg_send![AnyClass::get(c"SCScreenshotManager")?, captureImageWithFilter: &*filter, configuration: &*cfg, completionHandler: &*done];
    }
    rx.recv_timeout(Duration::from_millis(1500)).ok().flatten()
}

/// Comprime una miniatura para guardarla.
pub fn jpeg(img: &Image) -> Option<Vec<u8>> {
    let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), img.get());
    let quality = NSNumber::new_f64(0.8);
    let props = NSDictionary::from_slices(&[unsafe { NSImageCompressionFactor }], &[&**quality as &AnyObject]);
    unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::JPEG, &props) }.map(|d| d.to_vec())
}

pub fn from_jpeg(bytes: &[u8]) -> Option<Image> {
    let rep = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(bytes))?;
    rep.CGImage().map(|i| Image::new(&i))
}

/// Un lienzo de `n`×`n` píxeles, en `px` o en memoria propia.
fn square(n: usize, px: *mut u8) -> Option<CFRetained<CGContext>> {
    let space = CGColorSpace::new_device_rgb();
    // SAFETY: `px` es nulo o mide n×n×4 y vive más que el lienzo.
    unsafe { CGBitmapContextCreate(px.cast(), n, n, 8, n * 4, space.as_deref(), CGImageAlphaInfo::PremultipliedLast.0) }
}

fn draw(ctx: &CGContext, n: usize, img: &CGImage) {
    let size = CGSize { width: n as f64, height: n as f64 };
    CGContext::draw_image(Some(ctx), CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size }, Some(img));
}

/// Algunas ventanas salen vacías (no se han dibujado): de ésas se muestra el icono.
fn blank(img: &CGImage) -> bool {
    const N: usize = 16;
    let mut px = [0u8; N * N * 4];
    let Some(ctx) = square(N, px.as_mut_ptr()) else { return false };
    draw(&ctx, N, img);
    drop(ctx);
    let (lo, hi) = px.chunks_exact(4).fold(([255u8; 3], [0u8; 3]), |(mut lo, mut hi), p| {
        for c in 0..3 {
            lo[c] = lo[c].min(p[c]);
            hi[c] = hi[c].max(p[c]);
        }
        (lo, hi)
    });
    (0..3).all(|c| hi[c] - lo[c] < 4)
}

/// El icono de la app, a 128 píxeles: el original puede medir 1024 y ocupar 4 MB.
pub fn icon(pid: i32) -> Option<Image> {
    const N: usize = 128;
    let image = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?.icon()?;
    let mut r = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(N as f64, N as f64));
    let big = unsafe { image.CGImageForProposedRect_context_hints(&mut r, None, None) }?;
    let ctx = square(N, std::ptr::null_mut())?;
    draw(&ctx, N, &big);
    CGBitmapContextCreateImage(Some(&ctx)).map(|i| Image::new(&i))
}
