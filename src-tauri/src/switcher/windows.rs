//! La lista de ventanas abiertas, en el orden en que se usaron.

use std::collections::{HashMap, HashSet};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSApplicationActivationPolicy, NSWorkspace};
use objc2_core_foundation::CFArray;
use objc2_core_graphics::{CGWindowListCopyWindowInfo, CGWindowListOption};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};
use super::{ax, order};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Visible,
    Minimized,
    /// La app está oculta (⌘H).
    Hidden,
    /// En otro escritorio, o a pantalla completa.
    Elsewhere,
    /// Una pestaña de fondo.
    Tab,
}

/// Una ventana del panel, o una pestaña de fondo de un navegador. Las medidas van en puntos.
#[derive(Clone, Debug)]
pub struct Item {
    /// La ventana o la pestaña.
    pub id: u64,
    pub win: u32,
    pub pid: i32,
    pub app: String,
    pub title: String,
    /// Número dentro de su app; 0 si es la única.
    pub n: usize,
    pub state: State,
    pub w: f64,
    pub h: f64,
    /// La pestaña de fondo a la que hay que pasar.
    pub tab: Option<ax::Tab>,
    /// La pestaña que muestra la ventana, si tiene varias.
    pub active: Option<u64>,
}

struct App {
    name: String,
    hidden: bool,
    browser: bool,
}

/// Los navegadores de los que se muestran pestañas (con sus versiones beta y de desarrollo).
fn is_browser(bundle: &str) -> bool {
    [
        "com.microsoft.edgemac",
        "com.google.Chrome",
        "com.apple.Safari",
        "org.mozilla.firefox",
        "org.mozilla.nightly",
        "com.brave.Browser",
        "com.vivaldi.Vivaldi",
        "com.operasoftware.Opera",
        "org.chromium.Chromium",
    ]
    .iter()
    .any(|b| {
        // Las apps web instaladas (`com.google.Chrome.app.…`) son ventanas sin pestañas.
        bundle.strip_prefix(b).is_some_and(|rest| !rest.starts_with(".app."))
    })
}

/// Las apps con ventanas propias (no las de la barra de menús ni los procesos de fondo).
fn apps() -> HashMap<i32, App> {
    NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .filter(|a| a.activationPolicy() == NSApplicationActivationPolicy::Regular)
        .map(|a| {
            let name = a.localizedName().map(|n| n.to_string()).unwrap_or_default();
            let browser = a.bundleIdentifier().is_some_and(|b| is_browser(&b.to_string()));
            (a.processIdentifier(), App { name, hidden: a.isHidden(), browser })
        })
        .filter(|(_, a)| {
            #[cfg(debug_assertions)]
            if let Some(only) = super::demo::apps() {
                return only.contains(&a.name);
            }
            !a.name.is_empty()
        })
        .collect()
}

type Info = NSDictionary<NSString, AnyObject>;

fn dicts(list: &CFArray) -> &NSArray<Info> {
    // SAFETY: CFArray y NSArray son intercambiables; contiene diccionarios con llaves de texto.
    unsafe { &*std::ptr::from_ref(list).cast() }
}

fn num(d: &Info, k: &str) -> Option<f64> {
    d.objectForKey(&NSString::from_str(k))?.downcast::<NSNumber>().ok().map(|n| n.as_f64())
}

/// Ancho y alto.
fn size(d: &Info) -> Option<(f64, f64)> {
    let b: Retained<AnyObject> = d.objectForKey(&NSString::from_str("kCGWindowBounds"))?;
    // SAFETY: es un diccionario con llaves de texto.
    let b: &Info = unsafe { &*Retained::as_ptr(&b).cast() };
    Some((num(b, "Width")?, num(b, "Height")?))
}

fn title(d: &Info) -> String {
    d.objectForKey(&NSString::from_str("kCGWindowName"))
        .and_then(|t| t.downcast::<NSString>().ok())
        .map(|t| t.to_string())
        .unwrap_or_default()
}

/// Las ventanas normales que conoce el servidor de ventanas, de adelante hacia atrás.
fn server(option: CGWindowListOption, apps: &HashMap<i32, App>) -> Vec<Item> {
    let Some(list) = CGWindowListCopyWindowInfo(option | CGWindowListOption::ExcludeDesktopElements, 0) else {
        return Vec::new();
    };
    dicts(&list)
        .iter()
        .filter_map(|d| {
            let pid = num(&d, "kCGWindowOwnerPID")? as i32;
            let app = apps.get(&pid)?;
            if num(&d, "kCGWindowLayer")? != 0.0 || num(&d, "kCGWindowAlpha")? <= 0.01 {
                return None;
            }
            let (w, h) = size(&d)?;
            if w < 100.0 || h < 60.0 {
                return None;
            }
            let win = num(&d, "kCGWindowNumber")? as u32;
            Some(Item {
                id: u64::from(win),
                win,
                pid,
                app: app.name.clone(),
                title: title(&d),
                n: 0,
                state: State::Visible,
                w,
                h,
                tab: None,
                active: None,
            })
        })
        .collect()
}

/// La ventana que se está usando.
pub struct Front {
    pub id: u32,
    pub pid: i32,
    pub title: String,
    pub w: f64,
    pub h: f64,
}

/// La ventana en uso, si la app de adelante tiene una, y si esa app es un navegador. Se pregunta a
/// menudo: no recorre las apps, y de las ventanas sólo lee hasta la primera normal.
pub fn front() -> (Option<Front>, bool) {
    let Some(app) = NSWorkspace::sharedWorkspace().frontmostApplication() else { return (None, false) };
    let pid = app.processIdentifier();
    let browser = app.bundleIdentifier().is_some_and(|b| is_browser(&b.to_string()));
    let option = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let win = CGWindowListCopyWindowInfo(option, 0).and_then(|list| {
        first_normal(dicts(&list)).filter(|w| w.pid == pid)
    });
    (win, browser)
}

fn first_normal(list: &NSArray<Info>) -> Option<Front> {
    list.iter().find_map(|d| {
        if num(&d, "kCGWindowLayer")? != 0.0 || num(&d, "kCGWindowAlpha")? <= 0.01 {
            return None;
        }
        let (w, h) = size(&d)?;
        (w >= 100.0 && h >= 60.0).then(|| Front {
            id: num(&d, "kCGWindowNumber").unwrap_or(0.0) as u32,
            pid: num(&d, "kCGWindowOwnerPID").unwrap_or(0.0) as i32,
            title: title(&d),
            w,
            h,
        })
    })
}

/// Lo que muestra el panel.
pub struct List {
    pub items: Vec<Item>,
    /// La primera es la ventana que se está usando.
    pub in_use: bool,
    /// Todas las ventanas y pestañas que existen, aunque no quepan.
    pub alive: HashSet<u64>,
}

/// Las ventanas abiertas y, de cada navegador, hasta `max_tabs` pestañas contando la que ya se ve.
pub fn list(recent: &[u64], max_tabs: usize) -> List {
    let apps = apps();
    let shown = server(CGWindowListOption::OptionOnScreenOnly, &apps);
    let on: HashSet<u64> = shown.iter().map(|w| w.id).collect();
    let mut rest = server(CGWindowListOption::OptionAll, &apps);
    let exist: HashSet<u32> = shown.iter().chain(&rest).map(|w| w.win).collect();
    ax::forget(|id| exist.contains(&id));
    rest.retain(|w| !on.contains(&w.id));

    // Accesibilidad contesta por app; se pregunta a todas a la vez.
    let pids: HashSet<i32> = shown.iter().chain(&rest).map(|w| w.pid).collect();
    let ax: HashMap<i32, Vec<ax::Win>> = if ax::trusted() {
        std::thread::scope(|s| {
            let asked: Vec<_> = pids.iter()
                .map(|&p| (p, max_tabs > 0 && apps[&p].browser))
                .map(|(p, tabs)| (p, s.spawn(move || ax::windows(p, tabs))))
                .collect();
            asked.into_iter().filter_map(|(p, t)| Some((p, t.join().ok()??))).collect()
        })
    } else {
        HashMap::new()
    };
    let known = |w: &Item| ax.get(&w.pid).map(|l| l.iter().find(|a| a.id == w.win));
    let named = |mut w: Item| {
        if w.title.is_empty() {
            w.title = known(&w).flatten().map(|a| a.title.clone()).unwrap_or_default();
        }
        w
    };

    let shown: Vec<Item> = shown
        .into_iter()
        .filter(|w| match known(w) {
            // Los avisos y burbujas de las apps también son ventanas para el servidor.
            Some(Some(a)) => a.standard || !w.title.is_empty(),
            Some(None) => false,
            None => !w.title.is_empty() || (w.w >= 300.0 && w.h >= 200.0),
        })
        .map(named)
        .collect();
    let here = ax::current_spaces();
    let rest: Vec<Item> = rest
        .into_iter()
        .filter_map(|mut w| {
            let a = known(&w).flatten();
            w.state = match a {
                Some(a) if a.minimized => State::Minimized,
                Some(a) if apps[&w.pid].hidden && (a.standard || !a.title.is_empty()) => State::Hidden,
                _ => {
                    // Las apps guardan ventanas cerradas: no tienen título o no están en ningún
                    // escritorio.
                    let at = ax::spaces(w.win);
                    if w.title.is_empty() || at.is_empty() || at.iter().any(|s| here.contains(s)) {
                        return None;
                    }
                    State::Elsewhere
                }
            };
            Some(w)
        })
        .map(named)
        .collect();

    let mut shown = shown;
    let mut rest = rest;
    let mut alive: HashSet<u64> = shown.iter().chain(&rest).map(|w| w.id).collect();
    let numbers = order::numbers(&shown.iter().chain(&rest).map(|w| (w.id, w.pid)).collect::<Vec<_>>());
    // Las pestañas de fondo, por app: las de todas sus ventanas compiten por los mismos lugares.
    let mut tabs: HashMap<i32, Vec<Item>> = HashMap::new();
    let mut fronts: HashMap<i32, usize> = HashMap::new();
    for w in shown.iter_mut().chain(&mut rest) {
        w.n = numbers[&w.id];
        let Some(a) = known(w).flatten().filter(|a| a.tabs.len() > 1) else { continue };
        *fronts.entry(w.pid).or_default() += 1;
        alive.extend(a.tabs.iter().map(|t| t.key));
        for t in &a.tabs {
            if t.active {
                w.active = Some(t.key);
                w.title = t.title.clone();
            } else {
                let tab = Item { id: t.key, title: t.title.clone(), state: State::Tab, tab: Some(t.clone()), active: None, ..w.clone() };
                tabs.entry(w.pid).or_default().push(tab);
            }
        }
    }
    for (pid, list) in tabs {
        let room = max_tabs.saturating_sub(fronts[&pid]);
        let keep = order::recent_tabs(&list.iter().map(|t| t.id).collect::<Vec<_>>(), recent, room);
        let mut list: HashMap<u64, Item> = list.into_iter().map(|t| (t.id, t)).collect();
        rest.extend(keep.iter().filter_map(|k| list.remove(k)));
    }

    let ids = |l: &[Item]| l.iter().map(|w| w.id).collect::<Vec<_>>();
    let sorted = order::merge(&ids(&shown), &ids(&rest), recent);
    let front_pid = NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| a.processIdentifier());
    let in_use = shown.first().is_some_and(|w| Some(w.pid) == front_pid);
    let mut all: HashMap<u64, Item> = shown.into_iter().chain(rest).map(|w| (w.id, w)).collect();
    let items = sorted.into_iter().filter_map(|id| all.remove(&id)).take(40).collect();
    List { items, in_use, alive }
}

#[cfg(test)]
mod tests {
    use super::is_browser;

    #[test]
    fn reconoce_navegadores() {
        assert!(is_browser("com.microsoft.edgemac") && is_browser("com.microsoft.edgemac.Beta"));
        assert!(!is_browser("com.google.Chrome.app.abcdef") && !is_browser("com.apple.finder"));
    }
}
