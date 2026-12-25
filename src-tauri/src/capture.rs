//! Captura del monitor, recorte de la selección y preparación para el modelo.

use anyhow::Result;
use base64::Engine as _;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops::{self, FilterType};
use image::{ExtendedColorType, ImageEncoder, RgbImage, RgbaImage};
use serde::Deserialize;

/// Lado mayor máximo que se manda al modelo. La API cobra la imagen por tamaño y no la
/// reduce sola; a 1568 px se leyó igual de bien que a resolución completa (medido).
const MAX_SIDE: u32 = 1568;
/// Por debajo de esta altura se amplía ×2 (texto de una sola línea pequeña).
const MIN_HEIGHT: u32 = 40;

/// Rectángulo en fracciones (0..1) del monitor capturado; no depende del DPI.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct FracRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl FracRect {
    /// El rectángulo en píxeles de una imagen de `w`×`h` (x, y, ancho, alto); `None` si es minúsculo.
    fn pixels(&self, w: u32, h: u32) -> Option<(u32, u32, u32, u32)> {
        let (w, h) = (f64::from(w), f64::from(h));
        // `round` y no floor/ceil: las fracciones traen error de coma flotante.
        let x0 = (self.x.clamp(0.0, 1.0) * w).round() as u32;
        let y0 = (self.y.clamp(0.0, 1.0) * h).round() as u32;
        let x1 = ((self.x + self.w).clamp(0.0, 1.0) * w).round() as u32;
        let y1 = ((self.y + self.h).clamp(0.0, 1.0) * h).round() as u32;
        (x1 > x0 + 4 && y1 > y0 + 4).then(|| (x0, y0, x1 - x0, y1 - y0))
    }
}

/// La captura de un monitor. Una pantalla Retina ocupa 33 MB sin comprimir, así que se copia lo menos
/// posible: en macOS se trabaja sobre la imagen del sistema y sólo se copia la zona elegida.
#[cfg(target_os = "macos")]
pub use mac::Screen;

#[cfg(target_os = "macos")]
mod mac {
    use anyhow::{Context as _, Result};
    use image::RgbaImage;
    use objc2::rc::autoreleasepool;
    use objc2::runtime::AnyObject;
    use objc2::AllocAnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImageCompressionFactor};
    use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
    // `ScreenCaptureKit` sustituye a `CGWindowListCreateImage`, pero no existe antes de macOS 12.3.
    #[allow(deprecated)]
    use objc2_core_graphics::CGWindowListCreateImage;
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGDisplayBounds, CGGetDisplaysWithPoint, CGImage,
        CGImageAlphaInfo, CGWindowImageOption, CGWindowListOption,
    };
    use objc2_foundation::{NSDictionary, NSNumber};

    use super::FracRect;

    pub struct Screen(CFRetained<CGImage>);

    // SAFETY: una CGImage no cambia después de creada.
    unsafe impl Send for Screen {}
    unsafe impl Sync for Screen {}

    impl Screen {
        /// El monitor que contiene el punto (en puntos).
        pub fn grab(x: i32, y: i32) -> Result<Self> {
            let (mut id, mut n) = (0u32, 0u32);
            let at = CGPoint { x: f64::from(x), y: f64::from(y) };
            // SAFETY: hay lugar para el único monitor que se pide.
            unsafe { CGGetDisplaysWithPoint(at, 1, &mut id, &mut n) };
            anyhow::ensure!(n > 0, "no se encontró el monitor bajo el cursor");
            #[allow(deprecated)]
            let img = autoreleasepool(|_| {
                CGWindowListCreateImage(
                    CGDisplayBounds(id),
                    CGWindowListOption::OptionOnScreenOnly,
                    0,
                    CGWindowImageOption::Default,
                )
            });
            img.map(Self).context("no se pudo capturar la pantalla")
        }

        pub fn size(&self) -> (u32, u32) {
            (CGImage::width(Some(&self.0)) as u32, CGImage::height(Some(&self.0)) as u32)
        }

        /// JPEG de la captura completa, para mostrarla congelada mientras se selecciona.
        pub fn jpeg(&self) -> Result<Vec<u8>> {
            // Los hilos de trabajo no sueltan solos los objetos temporales de AppKit: sin esto cada
            // captura dejaba 33 MB.
            let data = autoreleasepool(|_| {
                let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &self.0);
                let quality = NSNumber::new_f64(0.88);
                // SAFETY: la calidad es un número, como pide esa llave.
                unsafe {
                    let props = NSDictionary::from_slices(&[NSImageCompressionFactor], &[&**quality as &AnyObject]);
                    rep.representationUsingType_properties(NSBitmapImageFileType::JPEG, &props).map(|d| d.to_vec())
                }
            });
            data.context("no se pudo comprimir la captura")
        }

        /// La zona `r`; `None` si es minúscula.
        pub fn crop(&self, r: FracRect) -> Option<RgbaImage> {
            let (w, h) = self.size();
            let (x, y, cw, ch) = r.pixels(w, h)?;
            let mut out = RgbaImage::new(cw, ch);
            // Con el espacio de color de la captura, los píxeles se copian tal cual.
            let space = CGImage::color_space(Some(&self.0)).or_else(CGColorSpace::new_device_rgb);
            // SAFETY: el búfer mide cw×ch×4 y vive más que el lienzo.
            let ctx = unsafe {
                CGBitmapContextCreate(
                    out.as_mut_ptr().cast(),
                    cw as usize,
                    ch as usize,
                    8,
                    cw as usize * 4,
                    space.as_deref(),
                    CGImageAlphaInfo::PremultipliedLast.0,
                )
            }?;
            // Se dibuja la captura entera corrida: sólo cae dentro la zona. El lienzo cuenta desde abajo.
            let origin = CGPoint { x: -f64::from(x), y: f64::from(y) + f64::from(ch) - f64::from(h) };
            let size = CGSize { width: f64::from(w), height: f64::from(h) };
            CGContext::draw_image(Some(&ctx), CGRect { origin, size }, Some(&self.0));
            drop(ctx);
            Some(out)
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub struct Screen(RgbaImage);

#[cfg(not(target_os = "macos"))]
impl Screen {
    /// El monitor que contiene el punto (en píxeles físicos).
    pub fn grab(x: i32, y: i32) -> Result<Self> {
        use anyhow::Context;
        let monitor = xcap::Monitor::from_point(x, y).context("no se encontró el monitor bajo el cursor")?;
        monitor.capture_image().map(Self).context("no se pudo capturar la pantalla")
    }

    pub fn size(&self) -> (u32, u32) {
        self.0.dimensions()
    }

    /// JPEG de la captura completa, para mostrarla congelada mientras se selecciona.
    pub fn jpeg(&self) -> Result<Vec<u8>> {
        let (w, h) = self.size();
        let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
        for p in self.0.as_raw().chunks_exact(4) {
            rgb.extend_from_slice(&p[..3]);
        }
        let mut out = Vec::with_capacity(rgb.len() / 8);
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88).write_image(&rgb, w, h, ExtendedColorType::Rgb8)?;
        Ok(out)
    }

    /// La zona `r`; `None` si es minúscula.
    pub fn crop(&self, r: FracRect) -> Option<RgbaImage> {
        let (x, y, w, h) = r.pixels(self.0.width(), self.0.height())?;
        Some(imageops::crop_imm(&self.0, x, y, w, h).to_image())
    }
}

/// La imagen es casi toda negra: típico de un video protegido contra capturas (DRM).
pub fn is_blank(img: &RgbaImage) -> bool {
    let total = u64::from(img.width()) * u64::from(img.height());
    if total == 0 {
        return true;
    }
    let dark = img.pixels().filter(|p| p.0[0] < 16 && p.0[1] < 16 && p.0[2] < 16).count() as u64;
    dark * 100 >= total * 98
}

/// PNG sin pérdidas de la selección, para mostrarla debajo de la traducción.
pub fn to_png(img: &RgbaImage) -> Result<Vec<u8>> {
    let mut png = Vec::with_capacity(img.as_raw().len() / 4);
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, PngFilter::Adaptive).write_image(
        img.as_raw(),
        img.width(),
        img.height(),
        ExtendedColorType::Rgba8,
    )?;
    Ok(png)
}

/// Ajusta el tamaño para el modelo de visión y lo codifica como PNG en base64.
pub fn to_png_base64(img: &RgbaImage) -> Result<String> {
    let mut rgb = RgbImage::from_fn(img.width(), img.height(), |x, y| {
        let p = img.get_pixel(x, y).0;
        image::Rgb([p[0], p[1], p[2]])
    });
    let (w, h) = rgb.dimensions();
    let longest = w.max(h);
    if longest > MAX_SIDE {
        let s = f64::from(MAX_SIDE) / f64::from(longest);
        let (nw, nh) = ((f64::from(w) * s) as u32, (f64::from(h) * s) as u32);
        rgb = imageops::resize(&rgb, nw.max(1), nh.max(1), FilterType::Triangle);
    } else if h < MIN_HEIGHT {
        rgb = imageops::resize(&rgb, w * 2, h * 2, FilterType::CatmullRom);
    }
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, PngFilter::Adaptive).write_image(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
        ExtendedColorType::Rgb8,
    )?;
    Ok(base64::engine::general_purpose::STANDARD.encode(png))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorte_por_fracciones() {
        assert_eq!(FracRect { x: 0.1, y: 0.2, w: 0.5, h: 0.4 }.pixels(1000, 500), Some((100, 100, 500, 200)));
        assert_eq!(FracRect { x: 0.5, y: 0.5, w: 0.001, h: 0.3 }.pixels(1000, 500), None);
        // Fuera de la pantalla se queda en el borde.
        assert_eq!(FracRect { x: 0.9, y: 0.0, w: 0.5, h: 1.0 }.pixels(1000, 500), Some((900, 0, 100, 500)));
    }

    #[test]
    fn detecta_capturas_negras() {
        assert!(is_blank(&RgbaImage::new(200, 100)));
        // Texto blanco sobre negro (una diapositiva oscura) no cuenta como vacía.
        let mut slide = RgbaImage::new(200, 100);
        for x in 20..180 {
            for y in 40..50 {
                slide.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
            }
        }
        assert!(!is_blank(&slide));
    }
}
