//! Cambiador de ventanas (⌥⇥), sólo en macOS: como Alt+Tab en Windows, con cada ventana por separado.
//!
//! Se mantiene la tecla del atajo y ⇥ avanza; al soltarla, la ventana elegida pasa al frente. Un toque
//! rápido vuelve a la anterior sin mostrar el panel. De los navegadores salen también las pestañas
//! recientes, como en Windows.
//!
//! En reposo no gasta: el panel existe sólo mientras se ve, y únicamente se vigila el navegador cuando
//! está al frente.

mod ax;
mod layout;
mod order;
mod panel;
mod tap;
mod thumbs;
mod windows;

use std::collections::{HashMap, HashSet};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSWorkspace, NSWorkspaceDidActivateApplicationNotification};
use objc2_core_graphics::{CGEvent, CGEventSource, CGEventSourceStateID};
use objc2_foundation::NSNotification;
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut};

use crate::config::SwitcherConfig;
use crate::hotkeys::{self, system};
use crate::macos;
use layout::{Layout, Rect};
use panel::Image;
use windows::{Item, State};

/// Un toque más corto que esto cambia de ventana sin mostrar el panel.
const SHOW_AFTER: Duration = Duration::from_millis(120);
/// Cuándo se empiezan los iconos y las capturas: un toque rápido termina antes y no los necesita.
const PREPARE_AFTER: Duration = Duration::from_millis(60);
/// Con ⇥ pulsada: cuánto tarda en repetirse y cada cuánto avanza.
const REPEAT_AFTER: Duration = Duration::from_millis(420);
const REPEAT_EVERY: Duration = Duration::from_millis(110);
/// Una captura más nueva que esto se vuelve a usar. Lo que no está en pantalla casi no cambia.
const FRESH: Duration = Duration::from_secs(2);
const FRESH_HIDDEN: Duration = Duration::from_secs(60);
/// Sin usar el panel este tiempo, se sueltan las capturas y los iconos.
const FORGET_AFTER: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Key {
    Next,
    Back,
    Cancel,
    Left,
    Right,
    Up,
    Down,
}

/// El panel abierto, o a punto de abrirse.
struct Session {
    id: u64,
    items: Vec<Item>,
    /// La lista ya llegó; antes, los toques se acumulan en `pending`.
    ready: bool,
    pending: i32,
    sel: usize,
    /// Cómo quedó el panel; `None` mientras no se muestra.
    layout: Option<Layout>,
    /// ⇥ sigue pulsada: hacia dónde avanza y cuándo toca el próximo paso.
    held: Option<(i32, Instant)>,
    /// Esquina del monitor del panel, en puntos.
    origin: (f64, f64),
}

#[derive(Default)]
struct Keys {
    next: Option<Shortcut>,
    back: Option<Shortcut>,
    /// Esc y flechas: sólo con el panel abierto, para no quitárselas a las demás apps.
    extra: Vec<(Shortcut, Key)>,
}

/// Una miniatura guardada.
struct Shot {
    at: Instant,
    image: Saved,
}

enum Saved {
    Image(Image),
    /// La de una pestaña se guarda comprimida: de una de fondo macOS no entrega imagen, así que hay que
    /// conservarla aunque el panel lleve rato sin usarse.
    Jpeg(Vec<u8>),
}

#[derive(Default)]
pub struct Switcher {
    session: Mutex<Option<Session>>,
    /// Modificadores que mantienen abierto el panel (los del atajo, sin ⇧).
    hold: AtomicU64,
    keys: Mutex<Keys>,
    next_id: AtomicU64,
    /// Ventanas y pestañas por uso, la más reciente primero.
    recent: Mutex<Vec<u64>>,
    thumbs: Mutex<HashMap<u64, Shot>>,
    icons: Mutex<HashMap<i32, Image>>,
    /// Cuántas pestañas se muestran de cada navegador; 0, ninguna.
    tabs: AtomicUsize,
    scale: Mutex<f64>,
    /// Hay un navegador al frente, y el aviso de que cambió.
    browser: Mutex<bool>,
    wake: Condvar,
}

/// Para el clic, que llega de AppKit sin más datos.
static APP: OnceLock<AppHandle> = OnceLock::new();

pub fn setup(app: &AppHandle) {
    app.manage(Switcher::default());
    let _ = APP.set(app.clone());
    // Cada cambio de app anota la ventana en uso: así se sabe cuál fue la anterior aunque esté en
    // otro escritorio.
    let handle = app.clone();
    let noted = RcBlock::new(move |_: NonNull<NSNotification>| {
        let app = handle.clone();
        later(Duration::from_millis(200), move || note_front(&app));
    });
    // SAFETY: el bloque se puede llamar desde cualquier hilo y vive lo que la app.
    let observer = unsafe {
        NSWorkspace::sharedWorkspace().notificationCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceDidActivateApplicationNotification),
            None,
            None,
            &noted,
        )
    };
    std::mem::forget(observer);
    note_front(app);
    let handle = app.clone();
    std::thread::spawn(move || watch_tabs(&handle));
    #[cfg(debug_assertions)]
    demo::start(app);
}

/// Llama a `f` dentro de un rato, sin ocupar un hilo mientras tanto.
fn later(wait: Duration, f: impl FnOnce() + Send + 'static) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(wait).await;
        autoreleasepool(|_| f());
    });
}

fn note_front(app: &AppHandle) {
    let sw = app.state::<Switcher>();
    let (win, browser) = windows::front();
    if let Some(w) = win {
        order::touch(&mut sw.recent.lock().unwrap(), u64::from(w.id));
        ax::remember(w.pid);
    }
    *sw.browser.lock().unwrap() = browser;
    sw.wake.notify_one();
}

/// Mientras se usa un navegador, anota qué pestaña está a la vista y guarda su miniatura. Cambiar de
/// pestaña cambia el título de la ventana: sólo entonces se pregunta por ellas. Con otra app al frente
/// el hilo duerme.
fn watch_tabs(app: &AppHandle) {
    let sw = app.state::<Switcher>();
    let mut last = (0, String::new());
    let mut shot: (u64, Option<Instant>) = (0, None);
    loop {
        {
            let mut on = sw.browser.lock().unwrap();
            while !*on || sw.tabs.load(Ordering::Relaxed) == 0 {
                on = sw.wake.wait(on).unwrap();
            }
        }
        std::thread::sleep(Duration::from_secs(1));
        autoreleasepool(|_| {
            let (Some(w), true) = windows::front() else { return };
            if last.0 == w.id && last.1 == w.title {
                return;
            }
            last = (w.id, w.title);
            if !ax::trusted() {
                return;
            }
            let tabs = ax::window_tabs(w.pid, w.id);
            let Some(tab) = tabs.iter().find(|t| t.active).filter(|_| tabs.len() > 1) else { return };
            {
                let mut recent = sw.recent.lock().unwrap();
                order::touch(&mut recent, tab.key);
                order::touch(&mut recent, u64::from(w.id));
            }
            // Hay páginas que cambian de título a cada rato.
            let again = shot.0 == tab.key && shot.1.is_some_and(|at| at.elapsed() < Duration::from_secs(10));
            if again || !macos::screen_capture_allowed() {
                return;
            }
            shot = (tab.key, Some(Instant::now()));
            // Que alcance a dibujarse.
            std::thread::sleep(Duration::from_millis(350));
            thumbs::capture(&[(w.id, w.w, w.h)], thumb_pixels(&sw), &|| true, &|_, img| keep_tab(&sw, tab.key, &img));
        });
    }
}

/// Alto de las miniaturas en una pantalla Retina, al tamaño elegido.
fn thumb_pixels(sw: &Switcher) -> f64 {
    *sw.scale.lock().unwrap() * layout::THUMB * 2.0
}

/// Guarda la miniatura de una pestaña.
fn keep_tab(sw: &Switcher, key: u64, img: &Image) {
    if let Some(jpeg) = thumbs::jpeg(img) {
        sw.thumbs.lock().unwrap().insert(key, Shot { at: Instant::now(), image: Saved::Jpeg(jpeg) });
    }
}

/// Aplica la configuración: registra el atajo, o lo suelta si está apagado.
pub fn configure(app: &AppHandle, cfg: &SwitcherConfig) -> Result<(), String> {
    pause(app);
    let sw = app.state::<Switcher>();
    sw.tabs.store(if cfg.enabled { cfg.tabs } else { 0 }, Ordering::Relaxed);
    sw.wake.notify_one();
    *sw.scale.lock().unwrap() = SwitcherConfig::clamp_scale(cfg.scale);
    if !cfg.enabled {
        return Ok(());
    }
    let next: Shortcut = cfg.hotkey.parse().map_err(|e| format!("El atajo «{}» no es válido: {e}", cfg.hotkey))?;
    let back = (!next.mods.contains(Modifiers::SHIFT)).then(|| Shortcut::new(Some(next.mods | Modifiers::SHIFT), next.key));
    let hold = cg_mods(next.mods - Modifiers::SHIFT);
    if hold == 0 {
        // Sin ella el panel no sabría cuándo cerrarse. Ajustes no lo permite, pero config.toml sí.
        return Err(format!("El atajo {} necesita ⌃, ⌥ o ⌘.", hotkeys::label(&cfg.hotkey)));
    }
    sw.hold.store(hold, Ordering::Relaxed);
    // Uno de macOS sólo se consigue leyendo el teclado antes que él.
    if cfg.take_over && system_conflict(&next, back.as_ref()) {
        let code = system::keycode(next.key).ok_or("Esa tecla no se puede usar.")?;
        // Las teclas se atienden en otro hilo: macOS apaga a quien tarda en devolverlas.
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = app.clone();
        std::thread::spawn(move || rx.into_iter().for_each(|(key, down)| input(&handle, key, down)));
        let tx = Mutex::new(tx);
        tap::start(code, cg_mods(next.mods), move |key, down| {
            let _ = tx.lock().unwrap().send((key, down));
        });
        return Ok(());
    }
    let gs = app.global_shortcut();
    gs.register(next).map_err(|e| format!("El atajo «{}» no es válido o ya está en uso: {e}", hotkeys::label(&cfg.hotkey)))?;
    let back = back.filter(|b| gs.register(*b).is_ok());
    *sw.keys.lock().unwrap() = Keys { next: Some(next), back, extra: Vec::new() };
    Ok(())
}

/// Suelta los atajos del cambiador.
pub fn pause(app: &AppHandle) {
    tap::stop();
    let keys = std::mem::take(&mut *app.state::<Switcher>().keys.lock().unwrap());
    let gs = app.global_shortcut();
    for s in keys.next.into_iter().chain(keys.back).chain(keys.extra.into_iter().map(|(s, _)| s)) {
        let _ = gs.unregister(s);
    }
}

fn system_conflict(next: &Shortcut, back: Option<&Shortcut>) -> bool {
    let list = system::active();
    [Some(next), back].into_iter().flatten().any(|s| system::is_taken(&list, s))
}

fn cg_mods(m: Modifiers) -> u64 {
    [
        (Modifiers::SHIFT, 0x2_0000),
        (Modifiers::CONTROL, 0x4_0000),
        (Modifiers::ALT, 0x8_0000),
        (Modifiers::SUPER | Modifiers::META, 0x10_0000),
    ]
    .iter()
    .filter(|(k, _)| m.intersects(*k))
    .map(|(_, v)| v)
    .sum()
}

/// Un atajo de Lector: `true` si era del cambiador.
pub fn on_shortcut(app: &AppHandle, s: &Shortcut, down: bool) -> bool {
    let Some(sw) = app.try_state::<Switcher>() else { return false };
    let key = {
        let k = sw.keys.lock().unwrap();
        if k.next.as_ref().is_some_and(|n| n.id() == s.id()) {
            Some(Key::Next)
        } else if k.back.as_ref().is_some_and(|b| b.id() == s.id()) {
            Some(Key::Back)
        } else {
            k.extra.iter().find(|(x, _)| x.id() == s.id()).map(|(_, key)| *key)
        }
    };
    if let Some(key) = key {
        input(app, key, down);
    }
    key.is_some()
}

fn input(app: &AppHandle, key: Key, down: bool) {
    let sw = app.state::<Switcher>();
    let mut lock = sw.session.lock().unwrap();
    if !down {
        if let Some(s) = lock.as_mut() {
            s.held = None;
        }
        return;
    }
    let dir = match key {
        Key::Next | Key::Right => 1,
        Key::Back | Key::Left => -1,
        Key::Cancel => {
            drop(lock);
            return cancel(app);
        }
        Key::Up | Key::Down => {
            if let Some((s, l)) = lock.as_mut().and_then(|s| s.layout.clone().map(|l| (s, l))) {
                s.sel = l.row(s.sel, if key == Key::Up { -1 } else { 1 });
                select(app, s);
            }
            return;
        }
    };
    let held = Some((dir, Instant::now() + REPEAT_AFTER));
    match lock.as_mut() {
        Some(s) if s.ready => {
            s.sel = order::step(s.sel, dir, s.items.len());
            s.held = held;
            select(app, s);
        }
        Some(s) => {
            s.pending += dir;
            s.held = held;
        }
        None if matches!(key, Key::Next | Key::Back) => {
            let id = sw.next_id.fetch_add(1, Ordering::Relaxed) + 1;
            *lock = Some(Session {
                id,
                items: Vec::new(),
                ready: false,
                pending: dir,
                sel: 0,
                layout: None,
                held,
                origin: (0.0, 0.0),
            });
            drop(lock);
            let app = app.clone();
            std::thread::spawn(move || autoreleasepool(|_| run(&app, id)));
        }
        None => {}
    }
}

/// Mueve la selección en el panel, si ya se ve.
fn select(app: &AppHandle, s: &Session) {
    if s.layout.is_some() {
        let (id, sel) = (s.id, s.sel);
        let _ = app.run_on_main_thread(move || panel::select(id, sel));
    }
}

/// Sólo en desarrollo: LECTOR_DEMO_SW=<apps separadas por comas> abre el panel al arrancar, con las
/// ventanas de esas apps nada más, avanza dos veces y elige; sin tocar el teclado.
#[cfg(debug_assertions)]
pub mod demo {
    use super::*;

    pub static HOLD: AtomicBool = AtomicBool::new(false);

    pub fn apps() -> Option<Vec<String>> {
        std::env::var("LECTOR_DEMO_SW").ok().map(|v| v.split(',').map(str::to_owned).collect())
    }

    pub fn start(app: &AppHandle) {
        if apps().is_none() {
            return;
        }
        let app = app.clone();
        std::thread::spawn(move || {
            let wait = |ms| std::thread::sleep(Duration::from_millis(ms));
            let tap = |key| {
                input(&app, key, true);
                input(&app, key, false);
            };
            // LECTOR_DEMO_SW_GO: un archivo; cada vez que aparece, tantos toques como letras tenga. Para
            // preparar antes las ventanas de la prueba.
            if let Ok(go) = std::env::var("LECTOR_DEMO_SW_GO") {
                loop {
                    wait(50);
                    let Ok(taps) = std::fs::read(&go) else { continue };
                    if !taps.is_empty() && std::fs::remove_file(&go).is_ok() {
                        HOLD.store(true, Ordering::Relaxed);
                        for _ in taps {
                            tap(Key::Next);
                            wait(150);
                        }
                        wait(550);
                        HOLD.store(false, Ordering::Relaxed);
                    }
                }
            }
            // LECTOR_DEMO_SW_N: cuántas veces abrirlo, para medir el consumo una vez pasado el arranque.
            let times: u32 = std::env::var("LECTOR_DEMO_SW_N").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
            if times > 0 {
                wait(10_000);
                for _ in 0..times {
                    HOLD.store(true, Ordering::Relaxed);
                    tap(Key::Next);
                    for _ in 0..3 {
                        wait(200);
                        tap(Key::Next);
                    }
                    wait(100);
                    HOLD.store(false, Ordering::Relaxed);
                    wait(500);
                }
                return;
            }
            wait(2500);
            HOLD.store(true, Ordering::Relaxed);
            tap(Key::Next);
            wait(2500);
            tap(Key::Next);
            wait(1500);
            HOLD.store(false, Ordering::Relaxed);
        });
    }
}

/// ¿Sigue pulsada la tecla que mantiene abierto el panel?
fn holding(hold: u64) -> bool {
    #[cfg(debug_assertions)]
    if demo::apps().is_some() {
        return demo::HOLD.load(Ordering::Relaxed);
    }
    CGEventSource::flags_state(CGEventSourceStateID::CombinedSessionState).0 & hold == hold
}

/// Lleva una sesión desde el primer toque hasta que se suelta la tecla.
fn run(app: &AppHandle, id: u64) {
    let t0 = Instant::now();
    let sw = app.state::<Switcher>();
    let hold = sw.hold.load(Ordering::Relaxed);
    let recent = sw.recent.lock().unwrap().clone();
    let max_tabs = sw.tabs.load(Ordering::Relaxed);
    let windows::List { items, in_use, alive } = windows::list(&recent, max_tabs);
    if let Some(w) = items.first().filter(|_| in_use) {
        used(&sw, w);
    }
    let Ok((monitor, _)) = crate::app::monitor_at_cursor(app) else {
        *sw.session.lock().unwrap() = None;
        return;
    };
    let k = monitor.scale_factor();
    let (p, z) = (monitor.position(), monitor.size());
    let screen = Rect { x: f64::from(p.x) / k, y: f64::from(p.y) / k, w: f64::from(z.width) / k, h: f64::from(z.height) / k };
    {
        let mut lock = sw.session.lock().unwrap();
        let Some(s) = lock.as_mut().filter(|s| s.id == id) else { return };
        if items.is_empty() {
            *lock = None;
            return;
        }
        // Si no hay ventana en uso, el primer toque elige la primera y no la segunda.
        let start = if in_use { s.pending } else { s.pending - s.pending.signum() };
        s.sel = order::step(0, start, items.len());
        s.items = items.clone();
        s.ready = true;
        s.origin = (screen.x, screen.y);
    }
    let tabs = items.iter().filter(|w| w.tab.is_some()).count();
    eprintln!(
        "cambiador: {} ventanas y {tabs} pestañas en {} ms{}",
        items.len() - tabs,
        t0.elapsed().as_millis(),
        if ax::trusted() { "" } else { " (sin permiso de Accesibilidad)" }
    );

    let mut prepared = false;
    let mut mouse: Option<(f64, f64)> = None;
    loop {
        if !holding(hold) {
            return commit(app, id);
        }
        if !prepared && t0.elapsed() >= PREPARE_AFTER {
            prepared = true;
            prepare(app, id, &items, &alive);
        }
        let show = {
            let mut lock = sw.session.lock().unwrap();
            let Some(s) = lock.as_mut().filter(|s| s.id == id) else { return };
            if let Some((dir, at)) = s.held.filter(|(_, at)| Instant::now() >= *at) {
                s.sel = order::step(s.sel, dir, s.items.len());
                s.held = Some((dir, at + REPEAT_EVERY));
                select(app, s);
            }
            if let (Some(last), Some(l)) = (mouse.as_mut(), &s.layout) {
                // El panel nunca tiene el foco, así que AppKit no avisa del movimiento.
                let now = cursor();
                if (now.0 - last.0).abs() + (now.1 - last.1).abs() > 1.5 {
                    *last = now;
                    if let Some(i) = l.hit(now.0 - s.origin.0, now.1 - s.origin.1).filter(|i| *i != s.sel) {
                        s.sel = i;
                        select(app, s);
                    }
                }
            }
            (s.layout.is_none() && t0.elapsed() >= SHOW_AFTER).then_some(s.sel)
        };
        if let Some(sel) = show {
            // Sin el candado: registrar los atajos espera al hilo principal, y él puede estar
            // esperando el candado para atender una tecla.
            let layout = open(app, id, sel, &items, screen);
            mouse = Some(cursor());
            let mut lock = sw.session.lock().unwrap();
            match lock.as_mut().filter(|s| s.id == id) {
                Some(s) => {
                    s.layout = Some(layout);
                    if s.sel != sel {
                        select(app, s);
                    }
                }
                // Se canceló justo mientras se abría.
                None => {
                    drop(lock);
                    extra_keys(app, false);
                    let _ = app.run_on_main_thread(move || panel::close(id));
                    return;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(if mouse.is_some() { 12 } else { 8 }));
    }
}

/// Anota que se usa esa ventana y la pestaña que muestra.
fn used(sw: &Switcher, w: &Item) {
    let mut recent = sw.recent.lock().unwrap();
    if let Some(tab) = w.tab.as_ref().map(|t| t.key).or(w.active) {
        order::touch(&mut recent, tab);
    }
    order::touch(&mut recent, u64::from(w.win));
}

fn cursor() -> (f64, f64) {
    let p = CGEvent::location(CGEvent::new(None).as_deref());
    (p.x, p.y)
}

/// Iconos, y capturas en otro hilo: el panel se abre sin esperarlas.
fn prepare(app: &AppHandle, id: u64, items: &[Item], alive: &HashSet<u64>) {
    let sw = app.state::<Switcher>();
    {
        let mut icons = sw.icons.lock().unwrap();
        icons.retain(|p, _| items.iter().any(|i| i.pid == *p));
        for w in items {
            if !icons.contains_key(&w.pid) {
                icons.extend(thumbs::icon(w.pid).map(|i| (w.pid, i)));
            }
        }
    }
    let stale: Vec<Item> = {
        let mut thumbs = sw.thumbs.lock().unwrap();
        // Lo de las ventanas que ya no están se olvida. Las pestañas de un navegador en otro escritorio
        // no se pueden leer, pero siguen ahí: se conservan mientras no sean muchas.
        let many = thumbs.len() > 40;
        thumbs.retain(|w, _| alive.contains(w) || (!many && w & ax::TAB_BIT != 0));
        let old = |w: &Item| {
            let limit = if w.state == State::Visible { FRESH } else { FRESH_HIDDEN };
            thumbs.get(&w.id).is_none_or(|t| t.at.elapsed() > limit)
        };
        items.iter().filter(|w| w.tab.is_none() && old(w)).cloned().collect()
    };
    if stale.is_empty() || !macos::screen_capture_allowed() {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let sw = app.state::<Switcher>();
        let ids: Vec<_> = stale.iter().map(|w| (w.win, w.w, w.h)).collect();
        let go = || sw.session.lock().unwrap().as_ref().is_some_and(|s| s.id == id);
        thumbs::capture(&ids, thumb_pixels(&sw), &go, &|win, img| {
            let Some(w) = stale.iter().find(|i| i.win == win) else { return };
            let shown = img.clone();
            let key = w.id;
            let _ = app.run_on_main_thread(move || panel::thumb(id, key, &shown));
            // También es la de su pestaña, para cuando pase al fondo.
            if let Some(tab) = w.active {
                keep_tab(&sw, tab, &img);
            }
            sw.thumbs.lock().unwrap().insert(key, Shot { at: Instant::now(), image: Saved::Image(img) });
        });
    });
}

/// Muestra el panel y devuelve cómo quedó.
fn open(app: &AppHandle, id: u64, sel: usize, items: &[Item], screen: Rect) -> Layout {
    extra_keys(app, true);
    let sw = app.state::<Switcher>();
    let note = if !ax::trusted() {
        Some("Falta el permiso de Accesibilidad: sin él sólo se puede ir a la app, no a una ventana concreta.")
    } else if !macos::screen_capture_allowed() {
        Some("Falta el permiso de Grabación de pantalla para ver las miniaturas.")
    } else {
        None
    };
    let k = *sw.scale.lock().unwrap();
    let ratios: Vec<f64> = items.iter().map(|w| w.w / w.h.max(1.0)).collect();
    let mut layout = layout::layout((screen.w, screen.h), &ratios, k, usize::from(note.is_some()));
    if let Some(n) = note {
        // Un panel angosto necesita varias líneas para el aviso.
        let lines = (n.chars().count() as f64 * layout.size.font * 0.55 / (layout.panel.w - 56.0 * k)).ceil();
        layout = layout::layout((screen.w, screen.h), &ratios, k, lines as usize);
    }
    let cells = {
        let (thumbs, icons) = (sw.thumbs.lock().unwrap(), sw.icons.lock().unwrap());
        items
            .iter()
            .map(|w| panel::Cell {
                key: w.id,
                name: w.app.clone(),
                number: (w.n > 0).then_some(w.n),
                title: w.title.clone(),
                tag: match w.state {
                    State::Visible => None,
                    State::Minimized => Some("Minimizada"),
                    State::Hidden => Some("Oculta"),
                    State::Elsewhere => Some("Otro escritorio"),
                    State::Tab => Some("Pestaña"),
                },
                dim: !matches!(w.state, State::Visible | State::Tab),
                icon: icons.get(&w.pid).cloned(),
                thumb: thumbs.get(&w.id).and_then(|t| match &t.image {
                    Saved::Image(i) => Some(i.clone()),
                    Saved::Jpeg(b) => thumbs::from_jpeg(b),
                }),
            })
            .collect()
    };
    let o = panel::Open { id, cells, layout: layout.clone(), sel, note, screen };
    let _ = app.run_on_main_thread(move || {
        let t = Instant::now();
        panel::open(o);
        eprintln!("cambiador: panel en {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
    });
    layout
}

/// Esc y flechas funcionan mientras el panel está abierto.
fn extra_keys(app: &AppHandle, on: bool) {
    tap::OPEN.store(on, Ordering::Relaxed);
    let sw = app.state::<Switcher>();
    let gs = app.global_shortcut();
    if !on {
        let old = std::mem::take(&mut sw.keys.lock().unwrap().extra);
        for (s, _) in old {
            let _ = gs.unregister(s);
        }
        return;
    }
    // Con un atajo de macOS (`tap`) no hay nada registrado: esas teclas se leen directamente.
    let Some(next) = sw.keys.lock().unwrap().next else { return };
    let mods = next.mods - Modifiers::SHIFT;
    for (code, key) in [
        (Code::Escape, Key::Cancel),
        (Code::ArrowLeft, Key::Left),
        (Code::ArrowRight, Key::Right),
        (Code::ArrowUp, Key::Up),
        (Code::ArrowDown, Key::Down),
    ] {
        let s = Shortcut::new(Some(mods), code);
        if s.id() != next.id() && !gs.is_registered(s) && gs.register(s).is_ok() {
            sw.keys.lock().unwrap().extra.push((s, key));
        }
    }
}

/// Saca la sesión `id` (o la que haya), si sigue abierta.
fn take(app: &AppHandle, id: Option<u64>) -> Option<Session> {
    let sw = app.state::<Switcher>();
    let mut lock = sw.session.lock().unwrap();
    if id.is_some_and(|id| lock.as_ref().is_none_or(|s| s.id != id)) {
        return None;
    }
    lock.take()
}

/// Cierra el panel de esa sesión.
fn dismiss(app: &AppHandle, s: &Session) {
    if s.layout.is_none() {
        return;
    }
    let id = s.id;
    let _ = app.run_on_main_thread(move || panel::close(id));
    // Después de cerrarlo, para que no lo retrase.
    extra_keys(app, false);
    let app = app.clone();
    later(FORGET_AFTER, move || forget(&app, id));
}

/// Suelta las capturas y los iconos, si el panel no se ha vuelto a usar desde la sesión `id`.
fn forget(app: &AppHandle, id: u64) {
    let sw = app.state::<Switcher>();
    if sw.next_id.load(Ordering::Relaxed) == id {
        let mut thumbs = sw.thumbs.lock().unwrap();
        thumbs.retain(|_, t| matches!(t.image, Saved::Jpeg(_)));
        thumbs.shrink_to_fit();
        *sw.icons.lock().unwrap() = HashMap::new();
        macos::give_back_memory();
    }
}

fn cancel(app: &AppHandle) {
    if let Some(s) = take(app, None) {
        dismiss(app, &s);
    }
}

/// Va a la ventana elegida.
fn commit(app: &AppHandle, id: u64) {
    let Some(s) = take(app, Some(id)) else { return };
    let Some(w) = s.items.get(s.sel) else { return };
    dismiss(app, &s);
    used(&app.state::<Switcher>(), w);
    #[cfg(debug_assertions)]
    if demo::apps().is_some() {
        eprintln!("cambiador: elegida «{}», {:?}", w.title, w.state);
    }
    if w.state == State::Elsewhere {
        let alone = s.items.iter().all(|i| i.pid != w.pid || i.win == w.win);
        ax::raise_elsewhere(w.pid, w.win, alone);
    } else {
        ax::raise(w.pid, w.win, w.tab.as_ref());
    }
    // El permiso se pide aquí y no con el panel abierto, que taparía el aviso de macOS.
    // Uno a la vez, y cada uno una sola vez.
    static AX: AtomicBool = AtomicBool::new(false);
    static SCREEN: AtomicBool = AtomicBool::new(false);
    if !ax::trusted() {
        if !AX.swap(true, Ordering::Relaxed) {
            ax::request();
        }
    } else if !macos::screen_capture_allowed() && !SCREEN.swap(true, Ordering::Relaxed) {
        macos::request_screen_capture();
    }
}

/// Un clic con el panel abierto, en puntos desde la esquina del monitor: va a esa ventana, o cancela si
/// cayó fuera del panel.
fn clicked(x: f64, y: f64) {
    let Some(app) = APP.get() else { return };
    // Traer la ventana al frente puede tardar: no en el hilo principal.
    std::thread::spawn(move || {
        let id = {
            let sw = app.state::<Switcher>();
            let mut lock = sw.session.lock().unwrap();
            let Some((s, l)) = lock.as_mut().and_then(|s| s.layout.clone().map(|l| (s, l))) else { return };
            match l.hit(x, y) {
                Some(i) => {
                    s.sel = i;
                    Some(s.id)
                }
                None if l.panel.has(x, y) => return,
                None => None,
            }
        };
        autoreleasepool(|_| match id {
            Some(id) => commit(app, id),
            None => cancel(app),
        });
    });
}

/// ¿Está dado el permiso de Accesibilidad?
pub fn trusted() -> bool {
    ax::trusted()
}

/// Pide el permiso; si macOS ya preguntó antes, abre su lista en Ajustes del Sistema.
pub fn ask_permission() {
    static ASKED: AtomicBool = AtomicBool::new(false);
    if ASKED.swap(true, Ordering::Relaxed) {
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
            .spawn();
    } else {
        ax::request();
    }
}
