//! El panel, dibujado con Core Animation sobre el Liquid Glass de macOS. No es una página web, como las
//! demás ventanas de Lector: una tan grande dejaba un proceso de WebKit con más de 200 MB. Existe sólo
//! mientras se ve; al cerrarse no queda nada.
//!
//! Todo lo de aquí se llama desde el hilo principal.

use std::cell::RefCell;
use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearanceCustomization, NSBackingStoreType, NSColor, NSEvent, NSFont,
    NSFontWeight, NSFontWeightRegular, NSFontWeightSemibold, NSGlassEffectView, NSPanel, NSPopUpMenuWindowLevel,
    NSScreen, NSStringDrawing, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CFRetained, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{
    kCAAlignmentCenter, kCAGravityResizeAspect, kCAGravityResizeAspectFill, kCATruncationEnd,
    kCATruncationMiddle, CALayer, CATextLayer, CATransaction,
};

use super::layout::{Layout, Rect};

/// Una imagen que pasa de un hilo a otro.
#[derive(Clone)]
pub struct Image(CFRetained<CGImage>);

// SAFETY: una CGImage no cambia después de creada.
unsafe impl Send for Image {}
unsafe impl Sync for Image {}

impl Image {
    pub fn new(img: &CGImage) -> Self {
        // SAFETY: `img` es válida: aquí sólo se retiene.
        Self(unsafe { CFRetained::retain(NonNull::from(img)) })
    }

    pub fn get(&self) -> &CGImage {
        &self.0
    }
}

/// Lo que se dibuja de cada ventana.
pub struct Cell {
    pub key: u64,
    pub name: String,
    /// El número de la ventana, si su app tiene varias.
    pub number: Option<usize>,
    pub title: String,
    pub tag: Option<&'static str>,
    /// Se ve más apagada: no está en pantalla.
    pub dim: bool,
    pub icon: Option<Image>,
    pub thumb: Option<Image>,
}

pub struct Open {
    pub id: u64,
    pub cells: Vec<Cell>,
    pub layout: Layout,
    pub sel: usize,
    pub note: Option<&'static str>,
    /// El monitor, en puntos desde la esquina superior izquierda de la pantalla principal.
    pub screen: Rect,
}

define_class!(
    // SAFETY: NSPanel no pide nada especial a sus subclases.
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectorSwitcherPanel"]
    struct Window;

    impl Window {
        /// Nunca le quita el teclado a la app que se está usando.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            false
        }

        /// macOS dibuja el vidrio completo (brillo, refracción y sombra) sólo en las ventanas activas;
        /// en las demás lo atenúa. Sin documentar: si Apple lo quita, sólo se verá atenuado.
        #[unsafe(method(hasKeyAppearance))]
        fn has_key_appearance(&self) -> bool {
            true
        }
    }
);

define_class!(
    // SAFETY: NSView no pide nada especial a sus subclases.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectorSwitcherView"]
    struct Canvas;

    impl Canvas {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let p = event.locationInWindow();
            super::clicked(p.x, self.bounds().size.height - p.y);
        }
    }
);

/// Los colores, según el modo claro u oscuro del sistema.
struct Theme {
    text: Retained<NSColor>,
    muted: Retained<NSColor>,
    halo: Retained<NSColor>,
    accent: Retained<NSColor>,
    plate: Retained<NSColor>,
    empty: Retained<NSColor>,
}

impl Theme {
    fn new(dark: bool) -> Self {
        let rgb = |hex: u32, a: f64| {
            let c = |s: u32| f64::from(hex >> s & 255) / 255.0;
            NSColor::colorWithSRGBRed_green_blue_alpha(c(16), c(8), c(0), a)
        };
        if dark {
            Self {
                text: rgb(0xf5f5f7, 1.0),
                muted: rgb(0xdfe2e7, 1.0),
                halo: rgb(0, 0.6),
                accent: rgb(0x3d95ff, 1.0),
                plate: rgb(0xffffff, 0.16),
                empty: rgb(0xffffff, 0.08),
            }
        } else {
            Self {
                text: rgb(0x15171a, 1.0),
                muted: rgb(0x2c3036, 1.0),
                halo: rgb(0xffffff, 0.8),
                accent: rgb(0x0a6cff, 1.0),
                plate: rgb(0xffffff, 0.5),
                empty: rgb(0xffffff, 0.55),
            }
        }
    }
}

struct Panel {
    id: u64,
    window: Retained<Window>,
    plate: Retained<CALayer>,
    /// Miniatura de cada celda, y el icono grande que se ve mientras no la hay.
    thumbs: Vec<(u64, Retained<CALayer>, Retained<CALayer>)>,
    layout: Layout,
    height: f64,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

/// Core Animation cuenta desde abajo.
fn flip(r: Rect, height: f64) -> CGRect {
    CGRect { origin: CGPoint { x: r.x, y: height - r.y - r.h }, size: CGSize { width: r.w, height: r.h } }
}

/// Core Animation anima cada cambio si no se le pide lo contrario.
fn at_once(f: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    f();
    CATransaction::commit();
}

fn show(layer: &CALayer, img: Option<&Image>) {
    // SAFETY: una capa acepta una CGImage como contenido.
    unsafe { layer.setContents(img.map(|i| &*(i.get() as *const CGImage).cast::<AnyObject>())) };
}

/// Dibuja los textos: guarda lo que comparten todos.
struct Pen<'a> {
    theme: &'a Theme,
    height: f64,
    scale: f64,
    font: f64,
}

impl Pen<'_> {
    fn font(&self, weight: NSFontWeight, size: f64) -> Retained<NSFont> {
        NSFont::systemFontOfSize_weight(size, weight)
    }

    fn width(&self, text: &str, weight: NSFontWeight, size: f64) -> f64 {
        let font = self.font(weight, size);
        let attrs = NSDictionary::from_slices(&[&*NSString::from_str("NSFont")], &[&*font as &AnyObject]);
        // SAFETY: NSFont es el valor que corresponde a esa llave.
        unsafe { NSString::from_str(text).sizeWithAttributes(Some(&attrs)) }.width.ceil()
    }

    fn text(&self, on: &CALayer, text: &str, at: Rect, weight: NSFontWeight, size: f64, color: &NSColor, halo: bool) -> Retained<CATextLayer> {
        let t = CATextLayer::new();
        let font = self.font(weight, size);
        // SAFETY: NSFont y CTFont son intercambiables, y el texto es una NSString.
        unsafe {
            t.setFont(Some(&*(Retained::as_ptr(&font).cast::<CFType>())));
            t.setString(Some(&NSString::from_str(text)));
            t.setTruncationMode(kCATruncationEnd);
        }
        t.setFontSize(size);
        t.setForegroundColor(Some(&color.CGColor()));
        t.setContentsScale(self.scale);
        t.setFrame(flip(at, self.height));
        if halo {
            // El vidrio puede quedar sobre algo del mismo tono que la letra.
            t.setShadowColor(Some(&self.theme.halo.CGColor()));
            t.setShadowOpacity(1.0);
            t.setShadowOffset(CGSize { width: 0.0, height: -0.5 });
            t.setShadowRadius(1.0);
        }
        on.addSublayer(&t);
        t
    }
}

pub fn open(o: Open) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let size = NSSize::new(o.screen.w, o.screen.h);
    // AppKit cuenta desde abajo a partir de la pantalla principal, que es la primera.
    let top = NSScreen::screens(mtm).firstObject().map_or(o.screen.h, |s| s.frame().size.height);
    let frame = NSRect::new(NSPoint::new(o.screen.x, top - o.screen.y - o.screen.h), size);
    let bounds = NSRect::new(NSPoint::new(0.0, 0.0), size);

    // SAFETY: inicializador de NSWindow; `Window` no tiene variables propias.
    let window: Retained<Window> = unsafe {
        msg_send![
            Window::alloc(mtm),
            initWithContentRect: frame,
            styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    // La suelta Rust.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setHidesOnDeactivate(false);
    window.setOpaque(false);
    window.setHasShadow(false);
    // macOS desvanece los paneles por su cuenta.
    window.setAnimationBehavior(NSWindowAnimationBehavior::None);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setLevel(NSPopUpMenuWindowLevel);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );

    let base = NSView::initWithFrame(NSView::alloc(mtm), bounds);
    let canvas: Retained<Canvas> = unsafe { msg_send![Canvas::alloc(mtm), initWithFrame: bounds] };
    canvas.setWantsLayer(true);
    let glass = glass(mtm, flip(o.layout.panel, size.height), 34.0 * o.layout.size.k);
    base.addSubview(&glass);
    base.addSubview(&canvas);
    window.setContentView(Some(&base));
    let Some(root) = canvas.layer() else { return };

    let dark = window.effectiveAppearance().name().to_string().contains("Dark");
    let theme = Theme::new(dark);
    let plate = CALayer::new();
    let mut thumbs = Vec::with_capacity(o.cells.len());
    at_once(|| {
        plate.setFrame(flip(o.layout.cells[o.sel], size.height));
        plate.setCornerRadius(20.0 * o.layout.size.k);
        plate.setBackgroundColor(Some(&theme.plate.CGColor()));
        plate.setBorderColor(Some(&theme.accent.CGColor()));
        plate.setBorderWidth(2.5);
        root.addSublayer(&plate);
        let pen = Pen { theme: &theme, height: size.height, scale: window.backingScaleFactor(), font: o.layout.size.font };
        for (i, c) in o.cells.iter().enumerate() {
            let (thumb, big) = cell(&root, &pen, &o.layout, i, c);
            thumbs.push((c.key, thumb, big));
        }
        if let Some(note) = o.note {
            let (p, s) = (o.layout.panel, o.layout.size);
            let at = Rect { x: p.x + 28.0 * s.k, y: p.y + p.h - 16.0 * s.k - s.note + 6.0 * s.k, w: p.w - 56.0 * s.k, h: s.note };
            let t = pen.text(&root, note, at, unsafe { NSFontWeightRegular }, pen.font, &theme.muted, true);
            t.setWrapped(true);
            t.setAlignmentMode(unsafe { kCAAlignmentCenter });
        }
    });
    window.orderFrontRegardless();
    let panel = Panel { id: o.id, window, plate, thumbs, layout: o.layout, height: size.height };
    // Si quedaba uno anterior, se cierra aquí.
    if let Some(old) = PANEL.replace(Some(panel)) {
        old.window.orderOut(None);
    }
}

/// El Liquid Glass de macOS 26 tal como viene, sin tinte: así sigue la intensidad de Ajustes del
/// Sistema → Apariencia. Antes, el desenfoque de los menús.
fn glass(mtm: MainThreadMarker, frame: CGRect, radius: f64) -> Retained<NSView> {
    // La clase no existe antes de macOS 26.
    if AnyClass::get(c"NSGlassEffectView").is_some() {
        let g = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), frame);
        g.setCornerRadius(radius);
        return Retained::into_super(g);
    }
    let v = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
    v.setMaterial(NSVisualEffectMaterial::Popover);
    v.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    v.setState(NSVisualEffectState::Active);
    v.setWantsLayer(true);
    if let Some(layer) = v.layer() {
        layer.setCornerRadius(radius);
        layer.setMasksToBounds(true);
    }
    Retained::into_super(v)
}

/// Una celda: miniatura, icono, nombre y título. Devuelve su miniatura y el icono grande.
fn cell(on: &CALayer, pen: &Pen, layout: &Layout, i: usize, c: &Cell) -> (Retained<CALayer>, Retained<CALayer>) {
    let (s, at) = (layout.size, layout.thumb_of(i));
    let (bold, regular) = unsafe { (NSFontWeightSemibold, NSFontWeightRegular) };
    let image = |r: Rect, img: Option<&Image>, fill: bool| {
        let l = CALayer::new();
        l.setFrame(flip(r, pen.height));
        l.setContentsGravity(unsafe { if fill { kCAGravityResizeAspectFill } else { kCAGravityResizeAspect } });
        show(&l, img);
        l
    };

    let back = CALayer::new();
    back.setFrame(flip(at, pen.height));
    back.setCornerRadius(9.0 * s.k);
    back.setBackgroundColor(Some(&pen.theme.empty.CGColor()));
    on.addSublayer(&back);
    let side = (64.0 * s.k).min(at.h * 0.7);
    let big = image(Rect { x: at.x + (at.w - side) / 2.0, y: at.y + (at.h - side) / 2.0, w: side, h: side }, c.icon.as_ref(), false);
    big.setHidden(c.thumb.is_some());
    on.addSublayer(&big);
    let thumb = image(at, c.thumb.as_ref(), true);
    thumb.setCornerRadius(9.0 * s.k);
    thumb.setMasksToBounds(true);
    thumb.setBorderWidth(0.5);
    thumb.setBorderColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.3).CGColor()));
    if c.dim {
        thumb.setOpacity(0.72);
    }
    on.addSublayer(&thumb);

    if let Some(tag) = c.tag {
        let size = (12.0 * s.k).max(10.0);
        let (w, h) = (pen.width(tag, regular, size) + 16.0 * s.k, (size * 1.3).ceil() + 4.0 * s.k);
        let r = Rect { x: at.x + at.w - w - 6.0 * s.k, y: at.y + at.h - h - 6.0 * s.k, w, h };
        let bg = CALayer::new();
        bg.setFrame(flip(r, pen.height));
        bg.setCornerRadius(h / 2.0);
        bg.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.07, 0.82).CGColor()));
        on.addSublayer(&bg);
        let line = Rect { x: r.x, y: r.y + 2.0 * s.k, w, h: (size * 1.3).ceil() };
        let t = pen.text(on, tag, line, regular, size, &NSColor::whiteColor(), false);
        t.setAlignmentMode(unsafe { kCAAlignmentCenter });
    }

    let y = at.y + at.h + 9.0 * s.k;
    let tall = s.icon.max(s.line * 2.0);
    on.addSublayer(&image(Rect { x: at.x, y: y + (tall - s.icon) / 2.0, w: s.icon, h: s.icon }, c.icon.as_ref(), false));
    let x = at.x + s.icon + 8.0 * s.k;
    let line = |n: f64| Rect { x, y: y + (tall - s.line * 2.0) / 2.0 + n * s.line, w: at.x + at.w - x, h: s.line + 2.0 };
    // El número es lo que distingue dos ventanas de la misma app: si no cabe, se corta el nombre.
    let name = match c.number {
        Some(n) => {
            let long = format!("{} · ventana {n}", c.name);
            if pen.width(&long, bold, pen.font) <= line(0.0).w { long } else { format!("{} · {n}", c.name) }
        }
        None => c.name.clone(),
    };
    let t = pen.text(on, &name, line(0.0), bold, pen.font, &pen.theme.text, true);
    if c.number.is_some() {
        t.setTruncationMode(unsafe { kCATruncationMiddle });
    }
    pen.text(on, &c.title, line(1.0), regular, pen.font, &pen.theme.muted, true);
    (thumb, big)
}

pub fn select(id: u64, sel: usize) {
    with(id, |p| {
        let Some(&cell) = p.layout.cells.get(sel) else { return };
        at_once(|| p.plate.setFrame(flip(cell, p.height)));
    });
}

/// Llegó una captura.
pub fn thumb(id: u64, key: u64, img: &Image) {
    with(id, |p| {
        if let Some((_, thumb, big)) = p.thumbs.iter().find(|t| t.0 == key) {
            at_once(|| {
                show(thumb, Some(img));
                big.setHidden(true);
            });
        }
    });
}

/// Quita el panel `id`, con sus imágenes. Sin animación, como el ⌘⇥ de macOS: así se siente inmediato.
pub fn close(id: u64) {
    let old = PANEL.with_borrow_mut(|p| p.take_if(|p| p.id == id));
    if let Some(p) = old {
        p.window.orderOut(None);
    }
}

fn with(id: u64, f: impl FnOnce(&Panel)) {
    PANEL.with_borrow(|p| {
        if let Some(p) = p.as_ref().filter(|p| p.id == id) {
            f(p);
        }
    });
}
