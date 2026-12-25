//! Accesibilidad: qué ventanas tiene cada app y cómo traer una al frente. Sin ese permiso macOS sólo
//! deja activar la app entera, no elegir su ventana.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{c_char, c_void, CStr};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSNumber, NSString};

type CFRef = *const c_void;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrustedWithOptions(options: CFRef) -> u8;
    fn AXUIElementCreateApplication(pid: i32) -> CFRef;
    fn AXUIElementCopyAttributeValue(el: CFRef, attr: CFRef, out: *mut CFRef) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(el: CFRef, attrs: CFRef, options: u32, out: *mut CFRef) -> i32;
    fn AXUIElementSetAttributeValue(el: CFRef, attr: CFRef, value: CFRef) -> i32;
    fn AXUIElementPerformAction(el: CFRef, action: CFRef) -> i32;
    fn AXUIElementSetMessagingTimeout(el: CFRef, seconds: f32) -> i32;
}
extern "C" {
    fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn CFHash(cf: CFRef) -> usize;
}

/// Número de serie del proceso, como lo piden las funciones del servidor de ventanas.
#[repr(C)]
#[derive(Default)]
struct Psn(u32, u32);

/// Funciones de macOS sin documentar. Se buscan al usarlas: si Apple quita alguna, el cambiador
/// pierde esa parte y Lector sigue abriendo.
struct Private {
    window_id: Option<unsafe extern "C" fn(CFRef, *mut u32) -> i32>,
    from_token: Option<unsafe extern "C" fn(CFRef) -> CFRef>,
    psn: Option<unsafe extern "C" fn(i32, *mut Psn) -> i32>,
    set_front: Option<unsafe extern "C" fn(*mut Psn, u32, u32) -> i32>,
    post_event: Option<unsafe extern "C" fn(*mut Psn, *mut u8) -> i32>,
    connection: Option<unsafe extern "C" fn() -> i32>,
    window_spaces: Option<unsafe extern "C" fn(i32, i32, CFRef) -> *mut AnyObject>,
    display_spaces: Option<unsafe extern "C" fn(i32) -> *mut AnyObject>,
}

fn private() -> &'static Private {
    static P: OnceLock<Private> = OnceLock::new();
    P.get_or_init(|| {
        // RTLD_LAZY y RTLD_DEFAULT de <dlfcn.h>.
        let sky = c"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight";
        let sky = unsafe { dlopen(sky.as_ptr(), 1) };
        let any = -2isize as *mut c_void;
        // SAFETY: cada símbolo se convierte a la firma con que lo exporta macOS.
        unsafe fn get<T: Copy>(lib: *mut c_void, name: &CStr) -> Option<T> {
            let p = dlsym(lib, name.as_ptr());
            (!p.is_null()).then(|| std::mem::transmute_copy::<*mut c_void, T>(&p))
        }
        unsafe {
            Private {
                window_id: get(any, c"_AXUIElementGetWindow"),
                from_token: get(any, c"_AXUIElementCreateWithRemoteToken"),
                psn: get(any, c"GetProcessForPID"),
                set_front: get(sky, c"_SLPSSetFrontProcessWithOptions"),
                post_event: get(sky, c"SLPSPostEventRecordTo"),
                connection: get(sky, c"CGSMainConnectionID"),
                window_spaces: get(sky, c"CGSCopySpacesForWindows"),
                display_spaces: get(sky, c"CGSCopyManagedDisplaySpaces"),
            }
        }
    })
}

fn cf(s: &NSString) -> CFRef {
    (s as *const NSString).cast()
}

/// ¿Tiene Lector el permiso de Accesibilidad?
pub fn trusted() -> bool {
    unsafe { AXIsProcessTrustedWithOptions(std::ptr::null()) != 0 }
}

/// Pide el permiso con el aviso de macOS, que agrega Lector a la lista de Ajustes del Sistema.
pub fn request() {
    let key = NSString::from_str("AXTrustedCheckOptionPrompt");
    let yes = NSNumber::new_bool(true);
    let opts = NSDictionary::from_slices(&[&*key], &[&*yes]);
    unsafe { AXIsProcessTrustedWithOptions((&*opts as *const NSDictionary<NSString, NSNumber>).cast()) };
}

fn text(v: Option<Retained<AnyObject>>) -> String {
    v.and_then(|v| v.downcast::<NSString>().ok()).map(|s| s.to_string()).unwrap_or_default()
}

fn flag(v: Option<Retained<AnyObject>>) -> bool {
    v.and_then(|v| v.downcast::<NSNumber>().ok()).is_some_and(|n| n.as_bool())
}

/// Un elemento de Accesibilidad, que se suelta al terminar.
struct El(CFRef);

// SAFETY: un elemento es sólo una referencia inmutable a algo de otra app; se puede usar desde
// cualquier hilo.
unsafe impl Send for El {}
unsafe impl Sync for El {}

impl Clone for El {
    fn clone(&self) -> El {
        El(unsafe { objc2::ffi::objc_retain(self.0 as *mut _) } as CFRef)
    }
}

impl Drop for El {
    fn drop(&mut self) {
        // SAFETY: viene de una función «Create» o «Copy»: es nuestro.
        unsafe { objc2::ffi::objc_release(self.0 as *mut _) }
    }
}

impl El {
    fn app(pid: i32) -> Option<El> {
        let el = unsafe { AXUIElementCreateApplication(pid) };
        if el.is_null() {
            return None;
        }
        Some(El(el).hurry())
    }

    /// Una app trabada no debe trabar el cambiador: sin esto se esperan 6 s por respuesta.
    fn hurry(self) -> El {
        unsafe { AXUIElementSetMessagingTimeout(self.0, 0.15) };
        self
    }

    fn get(&self, attr: &str) -> Option<Retained<AnyObject>> {
        let mut out: CFRef = std::ptr::null();
        let e = unsafe { AXUIElementCopyAttributeValue(self.0, cf(&NSString::from_str(attr)), &mut out) };
        // SAFETY: función «Copy»: el valor es nuestro y todo tipo de CoreFoundation es un objeto.
        (e == 0).then(|| unsafe { Retained::from_raw(out as *mut AnyObject) }).flatten()
    }

    /// Varios atributos en una sola pregunta: cada una es un viaje a la otra app.
    fn many<const N: usize>(&self, attrs: [&str; N]) -> [Option<Retained<AnyObject>>; N] {
        let names = NSArray::from_retained_slice(&attrs.map(NSString::from_str));
        let mut out: CFRef = std::ptr::null();
        let e = unsafe {
            AXUIElementCopyMultipleAttributeValues(self.0, (&*names as *const NSArray<NSString>).cast(), 0, &mut out)
        };
        // SAFETY: función «Copy»: el arreglo es nuestro. Donde falta un atributo trae un código de error,
        // que no es texto ni número.
        let list = (e == 0).then(|| unsafe { Retained::from_raw(out as *mut NSArray<AnyObject>) }).flatten();
        std::array::from_fn(|i| list.as_ref().filter(|l| i < l.count()).map(|l| l.objectAtIndex(i)))
    }

    fn text(&self, attr: &str) -> String {
        text(self.get(attr))
    }

    fn flag(&self, attr: &str) -> bool {
        flag(self.get(attr))
    }

    fn set(&self, attr: &str, on: bool) {
        let v = NSNumber::new_bool(on);
        unsafe { AXUIElementSetAttributeValue(self.0, cf(&NSString::from_str(attr)), (&*v as *const NSNumber).cast()) };
    }

    /// Al frente de su app y con el teclado.
    fn focus(&self) {
        unsafe { AXUIElementPerformAction(self.0, cf(&NSString::from_str("AXRaise"))) };
        self.set("AXMain", true);
    }

    fn id(&self) -> Option<u32> {
        let mut id = 0;
        (unsafe { private().window_id?(self.0, &mut id) } == 0 && id != 0).then_some(id)
    }

    /// Las ventanas de la app (sólo las del escritorio actual y las minimizadas).
    fn windows(&self) -> Option<Vec<El>> {
        self.elements("AXWindows")
    }

    fn elements(&self, attr: &str) -> Option<Vec<El>> {
        let list = self.get(attr)?;
        // SAFETY: estos atributos son arreglos de elementos.
        let list: &NSArray<AnyObject> = unsafe { &*Retained::as_ptr(&list).cast() };
        Some(list.iter().map(|w| El(Retained::into_raw(w) as CFRef).hurry()).collect())
    }
}

/// Una pestaña de un navegador.
#[derive(Clone)]
pub struct Tab {
    el: El,
    /// La identifica mientras exista, aunque cambie de título o de lugar. El bit más alto la distingue
    /// de una ventana.
    pub key: u64,
    pub title: String,
    pub active: bool,
}

pub const TAB_BIT: u64 = 1 << 63;

impl std::fmt::Debug for Tab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Tab({:x})", self.key)
    }
}

/// Los navegadores agregan cosas al nombre de la pestaña para los lectores de pantalla.
fn tab_title(s: &str) -> &str {
    [" - Uso de memoria", " - Uso elevado de memoria", " - Memory usage", " - High memory usage"]
        .iter()
        .filter_map(|cut| s.find(cut))
        .min()
        .map_or(s, |i| &s[..i])
        .trim()
}

/// Las pestañas de una ventana de navegador, en el orden de la barra. Encontrar la barra toma decenas de
/// preguntas al navegador, así que se recuerda la de cada ventana.
fn tabs(win: &El, id: u32, pid: i32) -> Vec<Tab> {
    static STRIPS: Mutex<Option<HashMap<u32, El>>> = Mutex::new(None);
    let known = STRIPS.lock().unwrap().as_ref().and_then(|s| s.get(&id).cloned());
    let mut found = Vec::new();
    if let Some(strip) = known {
        tab_buttons(&strip, pid, 0, &mut found);
    }
    if found.is_empty() {
        let strip = find_strip(win, pid, &mut found);
        let mut strips = STRIPS.lock().unwrap();
        let strips = strips.get_or_insert_with(HashMap::new);
        match strip {
            // Las ventanas cerradas no avisan: de vez en cuando se empieza de nuevo.
            Some(_) if strips.len() > 30 => strips.clear(),
            Some(strip) => drop(strips.insert(id, strip)),
            None => drop(strips.remove(&id)),
        }
    }
    if !found.iter().any(|t| t.active) {
        // Si no dice cuál está a la vista: el título de la ventana empieza con el suyo.
        let title = win.text("AXTitle");
        if let Some(t) = found.iter_mut().find(|t| !t.title.is_empty() && title.starts_with(&t.title)) {
            t.active = true;
        }
    }
    found
}

/// Busca la barra de pestañas sin entrar en la página, que puede tener miles de elementos (y sus
/// propias pestañas).
fn find_strip(win: &El, pid: i32, found: &mut Vec<Tab>) -> Option<El> {
    let mut queue = VecDeque::from([(win.clone(), 0)]);
    let mut left = 400;
    while let Some((el, depth)) = queue.pop_front() {
        left -= 1;
        if left == 0 {
            break;
        }
        match el.text("AXRole").as_str() {
            "AXWebArea" | "AXButton" | "AXTextField" | "AXStaticText" | "AXImage" | "AXMenuButton" | "AXPopUpButton" => continue,
            "AXTabGroup" => {
                tab_buttons(&el, pid, 0, found);
                if !found.is_empty() {
                    return Some(el);
                }
            }
            _ => {}
        }
        if depth < 14 {
            queue.extend(el.elements("AXChildren").unwrap_or_default().into_iter().map(|c| (c, depth + 1)));
        }
    }
    None
}

fn tab_buttons(el: &El, pid: i32, depth: u8, out: &mut Vec<Tab>) {
    for c in el.elements("AXChildren").unwrap_or_default() {
        let [role, sub, title, description, value, selected] =
            c.many(["AXRole", "AXSubrole", "AXTitle", "AXDescription", "AXValue", "AXSelected"]);
        if text(role) == "AXRadioButton" || text(sub) == "AXTabButton" {
            let mut h = DefaultHasher::new();
            (pid, unsafe { CFHash(c.0) }).hash(&mut h);
            let name = [text(title), text(description)].into_iter().find(|t| !t.is_empty()).unwrap_or_default();
            out.push(Tab {
                key: h.finish() | TAB_BIT,
                title: tab_title(&name).to_owned(),
                active: flag(value) || flag(selected),
                el: c,
            });
        } else if depth < 4 {
            tab_buttons(&c, pid, depth + 1, out);
        }
    }
}

/// Los tipos de elemento de la ventana, sin textos: para el registro, si no aparecen sus pestañas.
fn skeleton(el: &El, depth: u8, left: &mut u32, out: &mut String) {
    let role = el.text("AXRole");
    out.push_str(role.trim_start_matches("AX"));
    if depth >= 12 || role == "AXWebArea" {
        return;
    }
    let children = el.elements("AXChildren").unwrap_or_default();
    if children.is_empty() {
        return;
    }
    out.push('(');
    for c in children {
        if *left == 0 {
            break;
        }
        *left -= 1;
        skeleton(&c, depth + 1, left, out);
        out.push(' ');
    }
    out.push(')');
}

/// Las pestañas de la ventana `id`; vacío si no tiene o no se pueden leer.
pub fn window_tabs(pid: i32, id: u32) -> Vec<Tab> {
    let win = El::app(pid).and_then(|a| a.windows()).and_then(|ws| ws.into_iter().find(|w| w.id() == Some(id)));
    win.map(|w| tabs(&w, id, pid)).unwrap_or_default()
}

/// Una ventana según Accesibilidad.
pub struct Win {
    pub id: u32,
    pub tabs: Vec<Tab>,
    pub title: String,
    pub minimized: bool,
    /// Ventana de verdad o diálogo: no un menú, una burbuja ni una paleta.
    pub standard: bool,
}

/// `None` si la app no contestó o falta el permiso. Con `browser` se leen también las pestañas.
pub fn windows(pid: i32, browser: bool) -> Option<Vec<Win>> {
    let list = El::app(pid)?.windows()?;
    Some(
        list.iter()
            .filter_map(|w| {
                let id = w.id()?;
                let found = if browser { tabs(w, id, pid) } else { Vec::new() };
                if browser && found.is_empty() {
                    static TOLD: Mutex<Option<HashSet<i32>>> = Mutex::new(None);
                    if TOLD.lock().unwrap().get_or_insert_with(HashSet::new).insert(pid) {
                        let mut out = String::new();
                        skeleton(w, 0, &mut 160, &mut out);
                        eprintln!("cambiador: sin pestañas en una ventana del navegador {pid}: {out}");
                    }
                }
                see(id, w);
                let [title, minimized, subrole] = w.many(["AXTitle", "AXMinimized", "AXSubrole"]);
                Some(Win {
                    id,
                    tabs: found,
                    title: text(title),
                    minimized: flag(minimized),
                    standard: matches!(text(subrole).as_str(), "AXStandardWindow" | "AXDialog"),
                })
            })
            .collect(),
    )
}

fn num(o: &AnyObject) -> Option<u64> {
    o.downcast_ref::<NSNumber>().map(|n| n.as_u64())
}

/// Los escritorios donde está la ventana; vacío si no está en ninguno (o no se puede saber).
pub fn spaces(id: u32) -> Vec<u64> {
    let p = private();
    let (Some(conn), Some(f)) = (p.connection, p.window_spaces) else { return Vec::new() };
    let ids = NSArray::from_retained_slice(&[NSNumber::new_u32(id)]);
    // SAFETY: función «Copy»; devuelve un arreglo de números. 7 = todos los tipos de escritorio.
    let list = unsafe { Retained::from_raw(f(conn(), 7, (&*ids as *const NSArray<NSNumber>).cast())) };
    let Some(list) = list.and_then(|l| l.downcast::<NSArray>().ok()) else { return Vec::new() };
    list.iter().filter_map(|n| num(&n)).collect()
}

/// El escritorio que muestra cada monitor.
pub fn current_spaces() -> Vec<u64> {
    let p = private();
    let (Some(conn), Some(f)) = (p.connection, p.display_spaces) else { return Vec::new() };
    let list = unsafe { Retained::from_raw(f(conn())) };
    let Some(list) = list.and_then(|l| l.downcast::<NSArray>().ok()) else { return Vec::new() };
    let (current, id) = (NSString::from_str("Current Space"), NSString::from_str("id64"));
    list.iter()
        .filter_map(|d| {
            // SAFETY: son diccionarios con llaves de texto.
            let d: &NSDictionary<NSString, AnyObject> = unsafe { &*Retained::as_ptr(&d).cast() };
            let now = d.objectForKey(&current)?;
            let now: &NSDictionary<NSString, AnyObject> = unsafe { &*Retained::as_ptr(&now).cast() };
            num(&*now.objectForKey(&id)?)
        })
        .collect()
}

/// Trae al frente la ventana `id` de la app `pid`: la muestra si estaba oculta o minimizada. Con `tab`,
/// además pasa a esa pestaña.
pub fn raise(pid: i32, id: u32, tab: Option<&Tab>) {
    if let Some(t) = tab {
        // Antes de mostrar la ventana, para que no se vea la pestaña anterior.
        let e = unsafe { AXUIElementPerformAction(t.el.0, cf(&NSString::from_str("AXPress"))) };
        if e != 0 {
            eprintln!("cambiador: no se pudo pasar a la pestaña ({e})");
        }
    }
    let running = NSRunningApplication::runningApplicationWithProcessIdentifier(pid);
    if let Some(app) = running.as_ref().filter(|a| a.isHidden()) {
        app.unhide();
    }
    let win = listed(pid, id);
    if let Some(w) = win.as_ref().filter(|w| w.flag("AXMinimized")) {
        w.set("AXMinimized", false);
    }
    if !front(pid, id) {
        activate(pid);
    }
    if let Some(w) = &win {
        w.focus();
    }
}

/// Va a una ventana de otro escritorio, como las que están a pantalla completa. `alone`: es la única
/// de su app.
///
/// Accesibilidad no lista esas ventanas desde aquí, y poner la app al frente con `front` no cambia de
/// escritorio (ni deja que después lo haga `activate`). Por eso, si es la única, se activa la app y
/// macOS va a donde está; si tiene más, podría ir a otra, así que se busca la ventana misma.
pub fn raise_elsewhere(pid: i32, id: u32, alone: bool) {
    let t0 = Instant::now();
    let done = |how: &str| {
        // Ya en su escritorio, Accesibilidad sí la lista: queda al frente aunque haya otras.
        if let Some(w) = listed(pid, id) {
            w.focus();
        }
        eprintln!("cambiador: a otro escritorio con {how} en {} ms", t0.elapsed().as_millis());
    };
    let failed = |how: &str| eprintln!("cambiador: {how} no cambió de escritorio ({} ms)", t0.elapsed().as_millis());
    if alone {
        activate(pid);
        if arrived(id) {
            return done("la app");
        }
        failed("la app");
    }
    if let Some(w) = trusted().then(|| remote(pid, id)).flatten() {
        front(pid, id);
        w.focus();
        if arrived(id) {
            return done("la ventana");
        }
        failed("la ventana");
        activate(pid);
        if arrived(id) {
            return done("la ventana y la app");
        }
        failed("la ventana y la app");
    }
    // Lo mismo que un clic en el Dock.
    if let Some(url) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid).and_then(|a| a.bundleURL()) {
        let how = NSWorkspaceOpenConfiguration::configuration();
        NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(&url, &how, None);
        if arrived(id) {
            return done("el Dock");
        }
        failed("el Dock");
    }
}

/// Espera a que el escritorio de la ventana sea el que se ve: el cambio está animado.
fn arrived(id: u32) -> bool {
    let limit = Instant::now() + Duration::from_millis(900);
    while Instant::now() < limit {
        let now = current_spaces();
        if spaces(id).iter().any(|s| now.contains(s)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    false
}

fn activate(pid: i32) {
    if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
        app.activateWithOptions(NSApplicationActivationOptions::empty());
    }
}

/// La ventana `id`, si Accesibilidad la lista (está en este escritorio o minimizada).
fn listed(pid: i32, id: u32) -> Option<El> {
    let app = trusted().then(|| El::app(pid)).flatten()?;
    app.windows()?.into_iter().find(|w| w.id() == Some(id))
}

/// Las ventanas que se han visto, para volver a ellas desde otro escritorio.
static SEEN: Mutex<Option<HashMap<u32, El>>> = Mutex::new(None);

fn see(id: u32, w: &El) {
    SEEN.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, w.clone());
}

/// Recuerda la ventana en uso de la app: a pantalla completa sólo se la puede conocer mientras se ve.
pub fn remember(pid: i32) {
    let Some(w) = trusted().then(|| El::app(pid)).flatten().and_then(|a| a.get("AXFocusedWindow")) else { return };
    let w = El(Retained::into_raw(w) as CFRef).hurry();
    if let Some(id) = w.id() {
        see(id, &w);
    }
}

/// Olvida las ventanas que ya no existen.
pub fn forget(exists: impl Fn(u32) -> bool) {
    if let Some(seen) = SEEN.lock().unwrap().as_mut() {
        seen.retain(|id, _| exists(*id));
    }
}

/// Una ventana que Accesibilidad no lista por estar en otro escritorio: la que se recuerda o, si no se
/// ha visto, buscándola. Sus elementos se numeran en orden y se pueden pedir por número: se prueban los
/// primeros hasta dar con ella.
fn remote(pid: i32, id: u32) -> Option<El> {
    let known = SEEN.lock().unwrap().as_ref().and_then(|s| s.get(&id).cloned());
    if let Some(w) = known.filter(|w| w.id() == Some(id)) {
        return Some(w);
    }
    let from_token = private().from_token?;
    let limit = Instant::now() + Duration::from_millis(250);
    (0u64..5000).take_while(|_| Instant::now() < limit).find_map(|n| {
        let mut token = [0u8; 20];
        token[0..4].copy_from_slice(&pid.to_ne_bytes());
        token[8..12].copy_from_slice(&0x636f_636f_u32.to_ne_bytes());
        token[12..20].copy_from_slice(&n.to_ne_bytes());
        let data = NSData::with_bytes(&token);
        // SAFETY: función «Create»: el elemento es nuestro.
        let el = unsafe { from_token((&*data as *const NSData).cast()) };
        let el = (!el.is_null()).then(|| El(el).hurry())?;
        // Lo que hay dentro de una ventana también contesta con su número.
        (el.id() == Some(id) && el.text("AXRole") == "AXWindow").then_some(el)
    })
}

/// Activa la app con esa ventana como principal, sin traer las demás. `activate` no basta: desde
/// macOS 14 una app en segundo plano, como Lector, no siempre puede activar a otra.
fn front(pid: i32, id: u32) -> bool {
    let p = private();
    let (Some(psn_for), Some(set_front)) = (p.psn, p.set_front) else { return false };
    let mut psn = Psn::default();
    // 0x200: el cambio lo pidió la persona.
    if unsafe { psn_for(pid, &mut psn) != 0 || set_front(&mut psn, id, 0x200) != 0 } {
        return false;
    }
    if let Some(post) = p.post_event {
        // Un clic que no cae en ningún punto: le da el teclado a la ventana sin tocar su contenido.
        let mut ev = [0u8; 0xf8];
        ev[0x04] = 0xf8;
        ev[0x3a] = 0x10;
        ev[0x20..0x30].fill(0xff);
        ev[0x3c..0x40].copy_from_slice(&id.to_ne_bytes());
        for kind in [1, 2] {
            ev[0x08] = kind;
            unsafe { post(&mut psn, ev.as_mut_ptr()) };
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::tab_title;

    #[test]
    fn limpia_el_titulo_de_la_pestana() {
        assert_eq!(tab_title("Recetas - Uso de memoria: 120 MB"), "Recetas");
        assert_eq!(tab_title("Recipes - Memory usage - 120 MB"), "Recipes");
        assert_eq!(tab_title("Notas - del día"), "Notas - del día");
    }
}
