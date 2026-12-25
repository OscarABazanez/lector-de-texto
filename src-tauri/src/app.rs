//! Integración con Tauri: bandeja, atajo global, ventanas y comandos de la interfaz.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use image::RgbaImage;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, PhysicalSize, RunEvent,
    WebviewUrl, WebviewWindowBuilder, WindowEvent, Wry,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::capture::{self, FracRect, Screen};
use crate::config::{Config, Engine, SwitcherConfig, UiConfig};
use crate::doc::Target;
use crate::hotkeys;
use crate::lang::Lang;
use crate::llm::claude::{self, ClaudeClient};
use crate::llm::MathSpeaker;
use crate::pipeline::{self, Ctrl, Deps, Input, Reading, Settings, Ui, UiEvent};
use crate::player::{PlayItem, Player};
use crate::sysvol::{self, SysVolume};
use crate::secrets::{self, KeySource};
use crate::translate::{self, TrEvent, TrUi};
use crate::tts::{Tts, VoiceInfo};

/// Para qué se seleccionó la zona: leerla en voz alta o traducirla en su lugar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Read,
    Translate,
}

/// Rectángulo en píxeles físicos de la pantalla.
#[derive(Clone, Copy, Debug)]
struct PhysRect {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
}

/// La última zona leída, por si se pide traducirla desde la isla.
struct Capture {
    image: RgbaImage,
    rect: PhysRect,
    area: MonArea,
}

/// Traducción en pantalla: la tarjeta, su trabajo y los eventos ya enviados (la página los pide al
/// cargar, por si se perdió alguno antes de escuchar).
struct TrSession {
    id: u64,
    label: String,
    png: Arc<Vec<u8>>,
    hello: TrHello,
    events: Vec<(u64, TrEvent)>,
    area: MonArea,
    _job: Option<translate::Job>,
}

/// Lo que la tarjeta necesita para dibujarse (píxeles físicos dentro de su ventana).
#[derive(Clone, serde::Serialize)]
struct TrHello {
    id: u64,
    card: [i32; 4],
    /// Dónde va la píldora: `below`, `above` o `inside` (si no cabe fuera de la tarjeta).
    pill: &'static str,
    target: Lang,
    events: Vec<(u64, TrEvent)>,
}

/// Captura en espera de que el usuario termine de seleccionar.
struct Selection {
    /// Identifica la captura en `shot://` (evita mostrar una anterior que quedó en caché).
    id: u64,
    /// La misma captura en JPEG: la ventana de selección la muestra congelada.
    jpeg: Arc<Vec<u8>>,
    image: Screen,
    /// Monitor de la captura: ahí aparece la isla.
    area: MonArea,
    /// Posición y tamaño físicos del monitor (la selección llega en fracciones de él).
    monitor: PhysRect,
    mode: Mode,
}

/// Área de trabajo de un monitor (sin la barra de tareas), en píxeles físicos.
#[derive(Clone, Copy)]
struct MonArea {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    scale: f64,
    /// Esquina del monitor entero (con la barra de menús), en píxeles físicos.
    left: i32,
    top: i32,
    notch: Option<Notch>,
}

impl MonArea {
    fn of(app: &AppHandle, m: &tauri::Monitor) -> Self {
        let (a, p) = (m.work_area(), m.position());
        Self {
            x: a.position.x,
            y: a.position.y,
            w: a.size.width,
            h: a.size.height,
            scale: m.scale_factor(),
            left: p.x,
            top: p.y,
            notch: notch_of(app, m),
        }
    }
}

/// El notch de la cámara, en puntos: su centro desde el borde izquierdo del monitor, ancho y alto.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
struct Notch {
    center: f64,
    w: f64,
    h: f64,
}

#[cfg(target_os = "macos")]
fn notch_of(app: &AppHandle, m: &tauri::Monitor) -> Option<Notch> {
    let s = m.scale_factor();
    let (x, w) = (f64::from(m.position().x) / s, f64::from(m.size().width) / s);
    crate::macos::notch(app, x, w).map(|(center, w, h)| Notch { center, w, h })
}

#[cfg(not(target_os = "macos"))]
fn notch_of(_: &AppHandle, _: &tauri::Monitor) -> Option<Notch> {
    None
}

/// La ventana `reader` es la isla: transparente, arriba al centro de la pantalla.
struct Island {
    area: Option<MonArea>,
    /// Tamaño lógico que pidió la página (la isla más el margen de su sombra).
    size: (f64, f64),
    /// El notch del que sale la isla; `None` si flota bajo la barra de menús.
    notch: Option<Notch>,
}

struct TrayItems {
    read: MenuItem<Wry>,
    translate: MenuItem<Wry>,
    system: CheckMenuItem<Wry>,
    edge: CheckMenuItem<Wry>,
    precise: CheckMenuItem<Wry>,
    #[cfg(target_os = "macos")]
    switcher: CheckMenuItem<Wry>,
}

struct AppState {
    cfg: Mutex<Config>,
    llm: Mutex<Arc<ClaudeClient>>,
    math: Arc<MathSpeaker>,
    tts: Arc<Tts>,
    player: Arc<Player>,
    selection: Mutex<Option<Selection>>,
    /// Lo último que se mandó a la página de selección, por si apenas se está creando.
    overlay_payload: Mutex<Option<serde_json::Value>>,
    reader_page: Mutex<ReaderPage>,
    /// Cambia con cada uso de las páginas (ver `release_pages`).
    page_use: AtomicU64,
    reading: Mutex<Option<Reading>>,
    next_id: AtomicU64,
    tray: Mutex<Option<TrayItems>>,
    island: Mutex<Island>,
    last_capture: Mutex<Option<Capture>>,
    translation: Mutex<Option<TrSession>>,
}

struct TauriUi(AppHandle);

impl Ui for TauriUi {
    fn emit(&self, ev: UiEvent) {
        to_reader(&self.0, "reader:event", ev);
    }
}

/// En macOS las páginas de la isla y de la selección se crean al usarlas y se sueltan tras un rato: cada
/// una es un proceso de WebKit que ocupa 20 MB recién abierto y más de 100 con uso. En Windows se
/// crean al arrancar.
const LAZY_PAGES: bool = cfg!(target_os = "macos");
const RELEASE_PAGES_AFTER: Duration = Duration::from_secs(120);

/// La página de la isla: lo que se le manda antes de que escuche se guarda, en orden.
#[derive(Default)]
struct ReaderPage {
    ready: bool,
    queue: Vec<(&'static str, serde_json::Value)>,
}

fn to_reader(app: &AppHandle, event: &'static str, payload: impl serde::Serialize + Clone) {
    let st = app.state::<AppState>();
    let mut page = st.reader_page.lock().unwrap();
    if page.ready {
        let _ = app.emit_to("reader", event, payload);
    } else if let Ok(v) = serde_json::to_value(payload) {
        page.queue.push((event, v));
    }
}

/// La página de la isla ya escucha: recibe lo que la esperaba.
#[tauri::command]
fn page_ready(app: AppHandle) {
    let st = app.state::<AppState>();
    let mut page = st.reader_page.lock().unwrap();
    page.ready = true;
    for (event, payload) in std::mem::take(&mut page.queue) {
        let _ = app.emit_to("reader", event, payload);
    }
}

/// La ventana de la isla; la crea si no existe. No llamar con candados de `AppState` tomados: espera al
/// hilo principal.
fn ensure_reader(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    app.state::<AppState>().page_use.fetch_add(1, Ordering::Relaxed);
    app.get_webview_window("reader").or_else(|| {
        build_reader(app).inspect_err(|e| eprintln!("no se pudo crear la isla: {e}")).ok()
    })
}

fn ensure_overlay(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    app.state::<AppState>().page_use.fetch_add(1, Ordering::Relaxed);
    app.get_webview_window("overlay").or_else(|| {
        build_overlay(app).inspect_err(|e| eprintln!("no se pudo crear la selección: {e}")).ok()
    })
}

/// Oculta la isla. La captura de la última lectura ya no se puede traducir desde ella: se suelta.
fn hide_reader(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("reader") {
        let _ = w.hide();
    }
    app.state::<AppState>().last_capture.lock().unwrap().take();
    release_pages(app);
}

/// Suelta las páginas si nadie las usa en un rato.
fn release_pages(app: &AppHandle) {
    if !LAZY_PAGES {
        return;
    }
    let used = app.state::<AppState>().page_use.fetch_add(1, Ordering::Relaxed) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let wait = RELEASE_PAGES_AFTER;
        // Sólo en desarrollo: LECTOR_DEMO_SOLTAR=<segundos> no espera los dos minutos.
        #[cfg(debug_assertions)]
        let wait = std::env::var("LECTOR_DEMO_SOLTAR").ok().and_then(|s| s.parse().ok()).map_or(wait, Duration::from_secs);
        tokio::time::sleep(wait).await;
        let st = app.state::<AppState>();
        let visible = |label: &str| app.get_webview_window(label).is_some_and(|w| w.is_visible().unwrap_or(true));
        if st.page_use.load(Ordering::Relaxed) != used || visible("reader") || visible("overlay") {
            return;
        }
        *st.reader_page.lock().unwrap() = ReaderPage::default();
        for label in ["reader", "overlay"] {
            if let Some(w) = app.get_webview_window(label) {
                let _ = w.destroy();
            }
        }
        #[cfg(target_os = "macos")]
        crate::macos::give_back_memory();
        eprintln!("páginas sueltas");
    });
}

pub fn run() {
    // Lector casi sólo espera a la red: un hilo por núcleo (14 en una M5 Pro) era de más.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().expect("tokio");
    tauri::async_runtime::set(runtime.handle().clone());
    // Vive lo que la app.
    std::mem::forget(runtime);
    let cfg = Config::load();
    tauri::Builder::default()
        // La ventana de selección pide aquí la captura congelada: shot://localhost/<id>.
        .register_uri_scheme_protocol("shot", |ctx, request| {
            // `t<id>`: la zona que se está traduciendo, en PNG, para la tarjeta.
            let path = request.uri().path().trim_matches('/').to_owned();
            let st = ctx.app_handle().try_state::<AppState>();
            let found = if let Some(tr) = path.strip_prefix('t') {
                let want: Option<u64> = tr.parse().ok();
                st.and_then(|st| {
                    let t = st.translation.lock().unwrap();
                    t.as_ref().filter(|t| Some(t.id) == want).map(|t| (t.png.clone(), "image/png"))
                })
            } else {
                let want: Option<u64> = path.parse().ok();
                st.and_then(|st| {
                    let sel = st.selection.lock().unwrap();
                    sel.as_ref().filter(|s| Some(s.id) == want).map(|s| (s.jpeg.clone(), "image/jpeg"))
                })
            };
            let builder = tauri::http::Response::builder()
                .header("Cache-Control", "no-store")
                .header("Access-Control-Allow-Origin", "*");
            match found {
                Some((bytes, mime)) => builder.header("Content-Type", mime).body(bytes.as_ref().clone()),
                None => builder.status(404).body(Vec::new()),
            }
            .expect("respuesta HTTP")
        })
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            open_settings(app);
        }))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    #[cfg(target_os = "macos")]
                    if crate::switcher::on_shortcut(app, shortcut, event.state() == ShortcutState::Pressed) {
                        return;
                    }
                    if event.state() == ShortcutState::Pressed {
                        let translate = app.try_state::<AppState>().is_some_and(|st| {
                            let hotkey = st.cfg.lock().unwrap().translate.hotkey.clone();
                            hotkey.parse::<Shortcut>().is_ok_and(|s| s.id() == shortcut.id())
                        });
                        begin_selection(app.clone(), if translate { Mode::Translate } else { Mode::Read });
                    }
                })
                .build(),
        )
        .setup(move |app| {
            // App de la barra de menús: sin icono en el Dock ni menú propio.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let handle = app.handle().clone();
            let player = {
                let handle = handle.clone();
                Player::new(move |ev| {
                    if let Some(st) = handle.try_state::<AppState>() {
                        if let Some(r) = st.reading.lock().unwrap().as_ref() {
                            r.send(Ctrl::Player(ev));
                        }
                    }
                })
            };
            let llm = make_client(&cfg);
            app.manage(AppState {
                cfg: Mutex::new(cfg.clone()),
                llm: Mutex::new(llm.clone()),
                math: Arc::new(MathSpeaker::default()),
                tts: Arc::new(Tts::default()),
                player: Arc::new(player),
                selection: Mutex::new(None),
                overlay_payload: Mutex::new(None),
                reader_page: Mutex::default(),
                page_use: AtomicU64::new(0),
                reading: Mutex::new(None),
                next_id: AtomicU64::new(1),
                tray: Mutex::new(None),
                island: Mutex::new(Island { area: None, size: (ISLAND_W, ISLAND_H), notch: None }),
                last_capture: Mutex::new(None),
                translation: Mutex::new(None),
            });
            // Las ventanas no se crean en tauri.conf.json: sus páginas llaman comandos al cargar y
            // el estado ya debe existir.
            if !LAZY_PAGES {
                build_reader(&handle)?;
                build_overlay(&handle)?;
            }
            #[cfg(target_os = "macos")]
            crate::switcher::setup(&handle);
            build_tray(&handle, &cfg)?;
            register_hotkeys(&handle, &cfg);
            // Sólo en desarrollo: LECTOR_DEMO=<imagen> la lee al arrancar, como si se hubiera
            // seleccionado en pantalla. Sirve para probar la isla sin usar el mouse.
            #[cfg(debug_assertions)]
            if let Ok(path) = std::env::var("LECTOR_DEMO") {
                let app = handle.clone();
                tauri::async_runtime::spawn(async move {
                    // LECTOR_DEMO_CERRAR=<segundos>: la cierra pasado ese tiempo, espera a que se suelten
                    // las páginas y la lee otra vez.
                    let close = std::env::var("LECTOR_DEMO_CERRAR").ok().and_then(|s| s.parse().ok());
                    for _ in 0..if close.is_some() { 2 } else { 1 } {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        match image::open(&path) {
                            Ok(img) => {
                                start_reading(&app, Input::Image(img.to_rgba8()));
                                // LECTOR_DEMO_OCULTA: sin mostrar la isla, para medir sin estorbar.
                                if std::env::var_os("LECTOR_DEMO_OCULTA").is_some() {
                                    ensure_reader(&app);
                                } else {
                                    show_island(&app, None);
                                }
                            }
                            Err(e) => eprintln!("LECTOR_DEMO {path}: {e}"),
                        }
                        if let Some(s) = close {
                            tokio::time::sleep(Duration::from_secs(s)).await;
                            reader_close(app.clone());
                            tokio::time::sleep(Duration::from_secs(7)).await;
                        }
                    }
                });
            }
            // Sólo en desarrollo: LECTOR_DEMO_SEL=<veces> abre la selección y la cancela, para medir cuánto
            // tarda en aparecer con su página recién creada y ya cargada.
            #[cfg(debug_assertions)]
            if let Some(times) = std::env::var("LECTOR_DEMO_SEL").ok().and_then(|n| n.parse::<u32>().ok()) {
                let app = handle.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(4)).await;
                    for n in 1..=times {
                        let t = Instant::now();
                        begin_selection(app.clone(), Mode::Read);
                        let seen = |app: &AppHandle| {
                            app.get_webview_window("overlay").is_some_and(|o| o.is_visible().unwrap_or(false))
                        };
                        while !seen(&app) && t.elapsed() < Duration::from_secs(5) {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        eprintln!("selección {n}: visible en {} ms", t.elapsed().as_millis());
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        selection_cancel(app.clone());
                        tokio::time::sleep(Duration::from_millis(1200)).await;
                    }
                });
            }
            // Sólo en desarrollo: LECTOR_DEMO_TR=<imagen> la traduce al arrancar, con la tarjeta en
            // el centro del monitor principal (como si se hubiera seleccionado con Ctrl+Alt+T).
            #[cfg(debug_assertions)]
            if let Ok(path) = std::env::var("LECTOR_DEMO_TR") {
                let app = handle.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    let img = match image::open(&path) {
                        Ok(img) => img.to_rgba8(),
                        Err(e) => return eprintln!("LECTOR_DEMO_TR {path}: {e}"),
                    };
                    let Some(m) = app.primary_monitor().ok().flatten() else { return };
                    let area = MonArea::of(&app, &m);
                    let card = PhysRect {
                        x: area.x + (area.w as i32 - img.width() as i32).max(0) / 2,
                        y: area.y + 40,
                        w: img.width(),
                        h: img.height(),
                    };
                    start_translation(&app, img, card, area);
                });
            }
            tauri::async_runtime::spawn(check_llm(handle, llm));
            #[cfg(target_os = "macos")]
            {
                crate::vision::helper::enable();
                crate::vision::warm_up_if_new();
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "reader" {
                    api.prevent_close();
                    hide_reader(window.app_handle());
                    stop_reading(window.app_handle());
                } else if window.label().starts_with("translate-") {
                    // Alt+F4 sobre la tarjeta: se cierra como con Esc.
                    end_translation(window.app_handle());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            selection_done,
            selection_cancel,
            overlay_hello,
            overlay_ready,
            page_ready,
            ui_log,
            player_toggle,
            player_stop,
            player_seek,
            player_seek_words,
            player_seek_segment,
            set_rate,
            set_ui_scale,
            system_volume,
            set_system_volume,
            reader_close,
            island_notch,
            island_resize,
            get_config,
            save_config,
            hotkey_check,
            hotkeys_pause,
            open_keyboard_settings,
            accessibility,
            list_voices,
            test_voice,
            llm_status,
            set_api_key,
            api_key_status,
            translate_hello,
            translate_close,
            translate_read,
            translate_last,
            translate_models,
            translate_models_download,
            translate_models_remove,
        ])
        .build(tauri::generate_context!())
        .expect("error al iniciar Lector")
        .run(|_app, event| {
            // Sigue viva en la bandeja aunque no haya ventanas visibles.
            if let RunEvent::ExitRequested { code: None, api, .. } = event {
                api.prevent_exit();
            }
        });
}

/// Tamaño lógico inicial de la ventana de la isla; la página lo ajusta a cada forma.
const ISLAND_W: f64 = 260.0;
const ISLAND_H: f64 = 74.0;

/// La isla, oculta: sin marco ni sombra del sistema (la dibuja la página) y siempre encima.
fn build_reader(app: &AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    let reader = WebviewWindowBuilder::new(app, "reader", WebviewUrl::App("reader.html".into()))
        .title("Lector")
        .inner_size(ISLAND_W, ISLAND_H)
        .visible(false)
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .build()?;
    keep_on_top(&reader, Layer::Island);
    Ok(reader)
}

/// La ventana de selección, oculta.
fn build_overlay(app: &AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    let overlay = WebviewWindowBuilder::new(app, "overlay", WebviewUrl::App("overlay.html".into()))
        .title("Lector · selección")
        .inner_size(800.0, 600.0)
        .visible(false)
        .transparent(true)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .shadow(false)
        .focused(false)
        .build()?;
    keep_on_top(&overlay, Layer::Selection);
    Ok(overlay)
}

#[derive(Clone, Copy)]
enum Layer {
    /// La isla y la tarjeta de traducción.
    Island,
    /// La selección, que cubre la pantalla entera.
    Selection,
}

/// Siempre encima. En macOS, además, encima de la barra de menús (la selección también del Dock) y
/// de las apps en pantalla completa: ahí «siempre encima» queda debajo de las dos.
fn keep_on_top(win: &tauri::WebviewWindow, layer: Layer) {
    // En macOS no se llama a `set_always_on_top`: tao lo aplica más tarde, en otra cola, y
    // regresaba la ventana al nivel flotante.
    #[cfg(target_os = "macos")]
    crate::macos::float(
        win,
        match layer {
            Layer::Island => crate::macos::Level::Status,
            Layer::Selection => crate::macos::Level::PopUp,
        },
    );
    #[cfg(not(target_os = "macos"))]
    {
        let _ = layer;
        let _ = win.set_always_on_top(true);
    }
}

// ------------------------------------------------------------------ bandeja

fn read_label(cfg: &Config) -> String {
    format!("Leer zona de pantalla ({})", hotkeys::label(&cfg.hotkey))
}

fn translate_label(cfg: &Config) -> String {
    format!("Traducir zona en su lugar ({})", hotkeys::label(&cfg.translate.hotkey))
}

/// Si macOS se quedó con el atajo se dice aquí: al pulsarlo no pasaría nada y no se sabría por qué.
#[cfg(target_os = "macos")]
fn switcher_label(cfg: &Config) -> String {
    let name = hotkeys::label(&cfg.switcher.hotkey);
    let taken = hotkeys::check(&cfg.switcher.hotkey, &[], true).is_some_and(|c| c.kind == hotkeys::Kind::System);
    if taken && cfg.switcher.enabled && !cfg.switcher.take_over {
        format!("Cambiar de ventana ({name}: lo usa macOS, cámbialo en Ajustes)")
    } else {
        format!("Cambiar de ventana ({name})")
    }
}

/// Registra los atajos de la configuración. Los que fallen se avisan en la consola.
fn register_hotkeys(app: &AppHandle, cfg: &Config) {
    let gs = app.global_shortcut();
    for hotkey in [&cfg.hotkey, &cfg.translate.hotkey] {
        if let Err(e) = gs.register(hotkey.as_str()) {
            eprintln!("no se pudo registrar el atajo {hotkey}: {e}");
        }
    }
    #[cfg(target_os = "macos")]
    if let Err(e) = crate::switcher::configure(app, &cfg.switcher) {
        eprintln!("cambiador de ventanas: {e}");
    }
}

fn build_tray(app: &AppHandle, cfg: &Config) -> tauri::Result<()> {
    let read = MenuItem::with_id(app, "read", read_label(cfg), true, None::<&str>)?;
    let translate = MenuItem::with_id(app, "translate", translate_label(cfg), true, None::<&str>)?;
    let system = CheckMenuItem::with_id(
        app,
        "engine_system",
        "Voces del sistema",
        true,
        cfg.tts.engine == Engine::System,
        None::<&str>,
    )?;
    let edge = CheckMenuItem::with_id(
        app,
        "engine_edge",
        "Voces neuronales de Edge (online)",
        true,
        cfg.tts.engine == Engine::Edge,
        None::<&str>,
    )?;
    let precise = CheckMenuItem::with_id(
        app,
        "precise",
        "Modo preciso (más lento)",
        true,
        cfg.llm.precise_mode,
        None::<&str>,
    )?;
    let settings = MenuItem::with_id(app, "settings", "Ajustes…", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Salir", true, None::<&str>)?;
    #[cfg(target_os = "macos")]
    let switcher =
        CheckMenuItem::with_id(app, "switcher", switcher_label(cfg), true, cfg.switcher.enabled, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &read,
            &translate,
            &PredefinedMenuItem::separator(app)?,
            &system,
            &edge,
            &precise,
            #[cfg(target_os = "macos")]
            &switcher,
            &PredefinedMenuItem::separator(app)?,
            &settings,
            &quit,
        ],
    )?;
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("Lector")
        .menu(&menu)
        // En macOS el icono de la barra de menús abre el menú, como las demás apps.
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, event| on_menu(app, event.id.as_ref()))
        .on_tray_icon_event(|tray, event| {
            if cfg!(target_os = "macos") {
                return;
            }
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                begin_selection(tray.app_handle().clone(), Mode::Read);
            }
        });
    if cfg!(target_os = "macos") {
        // Monocromo: macOS lo pinta claro u oscuro, como los demás iconos de la barra de menús.
        tray = tray
            .icon(tauri::image::Image::from_bytes(include_bytes!("../icons/tray-template.png"))?)
            .icon_as_template(true);
    } else if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    *app.state::<AppState>().tray.lock().unwrap() = Some(TrayItems {
        read,
        translate,
        system,
        edge,
        precise,
        #[cfg(target_os = "macos")]
        switcher,
    });
    Ok(())
}

fn on_menu(app: &AppHandle, id: &str) {
    match id {
        "read" => begin_selection(app.clone(), Mode::Read),
        "translate" => begin_selection(app.clone(), Mode::Translate),
        "engine_system" => {
            update_config(app, |c| c.tts.engine = Engine::System);
        }
        "engine_edge" => {
            update_config(app, |c| c.tts.engine = Engine::Edge);
        }
        "precise" => {
            update_config(app, |c| c.llm.precise_mode = !c.llm.precise_mode);
        }
        #[cfg(target_os = "macos")]
        "switcher" => {
            let cfg = update_config(app, |c| c.switcher.enabled = !c.switcher.enabled);
            if let Err(e) = crate::switcher::configure(app, &cfg.switcher) {
                eprintln!("cambiador de ventanas: {e}");
            }
        }
        "settings" => open_settings(app),
        "quit" => {
            stop_reading(app);
            end_translation(app);
            app.exit(0);
        }
        _ => {}
    }
}

fn sync_tray(app: &AppHandle, cfg: &Config) {
    if let Some(t) = app.state::<AppState>().tray.lock().unwrap().as_ref() {
        let _ = t.read.set_text(read_label(cfg));
        let _ = t.translate.set_text(translate_label(cfg));
        let _ = t.system.set_checked(cfg.tts.engine == Engine::System);
        let _ = t.edge.set_checked(cfg.tts.engine == Engine::Edge);
        let _ = t.precise.set_checked(cfg.llm.precise_mode);
        #[cfg(target_os = "macos")]
        {
            let _ = t.switcher.set_text(switcher_label(cfg));
            let _ = t.switcher.set_checked(cfg.switcher.enabled);
        }
    }
}

fn update_config(app: &AppHandle, f: impl FnOnce(&mut Config)) -> Config {
    let cfg = {
        let st = app.state::<AppState>();
        let mut c = st.cfg.lock().unwrap();
        f(&mut c);
        c.clone()
    };
    if let Err(e) = cfg.save() {
        eprintln!("no se pudo guardar la configuración: {e:#}");
    }
    sync_tray(app, &cfg);
    cfg
}

fn make_client(cfg: &Config) -> Arc<ClaudeClient> {
    Arc::new(ClaudeClient::new(&cfg.llm.model, secrets::get_api_key().map(|(k, _)| k)))
}

/// Revisa la key y el modelo y lo muestra en el tooltip de la bandeja.
async fn check_llm(app: AppHandle, llm: Arc<ClaudeClient>) {
    let tip = match llm.check().await {
        Ok(()) => format!("Lector · Claude listo ({})", llm.model()),
        Err(e) if claude::is_unreachable(&e) => "Lector · sin conexión con Anthropic".to_owned(),
        Err(e) => format!("Lector · {e}"),
    };
    eprintln!("{tip}");
    if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_tooltip(Some(tip));
    }
}

/// Los ajustes son una vista de la isla: se muestra la isla y se le pide que la abra.
fn open_settings(app: &AppHandle) {
    show_island(app, None);
    to_reader(app, "reader:settings", ());
}

// ------------------------------------------------------- selección y lectura

fn begin_selection(app: AppHandle, mode: Mode) {
    tauri::async_runtime::spawn(async move {
        if let Err(e) = show_overlay(&app, mode).await {
            eprintln!("selección: {e:#}");
            let hint = if e.is::<NoScreenPermission>() {
                " Actívalo para Lector en Ajustes del Sistema → Privacidad y seguridad → Grabación de \
                 pantalla, y vuelve a abrir Lector."
            } else {
                ""
            };
            let ui = TauriUi(app.clone());
            ui.emit(UiEvent::Reset);
            ui.emit(UiEvent::Status {
                status: pipeline::Status::Error,
                detail: format!("No se pudo capturar la pantalla: {e:#}.{hint}"),
            });
            show_island(&app, None);
        }
    });
}

async fn show_overlay(app: &AppHandle, mode: Mode) -> anyhow::Result<()> {
    if app.get_webview_window("overlay").is_some_and(|o| o.is_visible().unwrap_or(false)) {
        return Ok(());
    }
    stop_reading(app);
    // Una tarjeta de traducción abierta saldría en la captura.
    if end_translation(app) {
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    if let Some(reader) = app.get_webview_window("reader") {
        if reader.is_visible()? {
            hide_reader(app);
            // Da tiempo a que Windows repinte lo que estaba debajo antes de capturar.
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }
    // La isla oculta ya se prepara para la nueva lectura: al mostrarse no se ve la anterior.
    if app.get_webview_window("reader").is_some() {
        TauriUi(app.clone()).emit(UiEvent::Reset);
    }

    // Mientras el usuario selecciona, se abren las conexiones con Anthropic y el motor de voz.
    {
        let st = app.state::<AppState>();
        let (tts, engine) = (st.tts.clone(), st.cfg.lock().unwrap().tts.engine);
        let llm = st.llm.lock().unwrap().clone();
        if mode == Mode::Read {
            tauri::async_runtime::spawn(async move { tts.prepare(engine).await });
        }
        // Tras unos minutos sin usarlo, el OCR de macOS tarda ~13 s en volver a cargarse.
        #[cfg(target_os = "macos")]
        if mode == Mode::Translate {
            crate::vision::warm_up();
        }
        tauri::async_runtime::spawn(async move { llm.warmup().await });
    }

    // Sin el permiso macOS no falla: entrega sólo el fondo de escritorio.
    #[cfg(target_os = "macos")]
    if !crate::macos::screen_capture_allowed() {
        crate::macos::request_screen_capture();
        anyhow::bail!(NoScreenPermission);
    }

    let (monitor, (fx, fy)) = monitor_at_cursor(app)?;
    let (cx, cy) = capture_point(&monitor);
    let t0 = Instant::now();
    // Mientras se captura se crea la ventana de selección, si no existe.
    let page = {
        let app = app.clone();
        tokio::task::spawn_blocking(move || ensure_overlay(&app))
    };
    let (image, jpeg) = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let image = Screen::grab(cx, cy)?;
        let jpeg = image.jpeg()?;
        Ok((image, jpeg))
    })
    .await??;
    let overlay = page.await?.context("falta la ventana de selección")?;
    // La isla se va creando mientras se elige la zona.
    if mode == Mode::Read {
        let app = app.clone();
        tokio::task::spawn_blocking(move || ensure_reader(&app));
    }
    eprintln!(
        "captura {}x{} ({} KB en JPEG) en {} ms",
        image.size().0,
        image.size().1,
        jpeg.len() / 1024,
        t0.elapsed().as_millis()
    );

    let pos = *monitor.position();
    let size = *monitor.size();
    let area = MonArea::of(app, &monitor);
    // El aviso de la selección sale del notch, como la isla.
    let notch = area.notch.filter(|_| app.state::<AppState>().cfg.lock().unwrap().ui.notch);
    let id = app.state::<AppState>().next_id.fetch_add(1, Ordering::Relaxed);
    *app.state::<AppState>().selection.lock().unwrap() = Some(Selection {
        id,
        jpeg: Arc::new(jpeg),
        image,
        area,
        monitor: PhysRect { x: pos.x, y: pos.y, w: size.width, h: size.height },
        mode,
    });
    set_bounds(&overlay, PhysRect { x: pos.x, y: pos.y, w: size.width, h: size.height }, monitor.scale_factor());
    let payload = serde_json::json!({
        "shot": id,
        "x": fx,
        "y": fy,
        "mode": if mode == Mode::Translate { "translate" } else { "read" },
        "notch": notch,
    });
    // La ventana carga la captura y llama a `overlay_ready`; se muestra entonces, ya congelada.
    // Si la imagen no carga a tiempo se muestra igual (transparente, sobre la pantalla en vivo).
    *app.state::<AppState>().overlay_payload.lock().unwrap() = Some(payload.clone());
    overlay.emit_to("overlay", "overlay:show", payload)?;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let pending = app.state::<AppState>().selection.lock().unwrap().as_ref().is_some_and(|s| s.id == id);
        let hidden = app.get_webview_window("overlay").is_some_and(|o| !o.is_visible().unwrap_or(true));
        if pending && hidden {
            eprintln!("la captura congelada no cargó a tiempo; selección sobre la pantalla en vivo");
            reveal_overlay(&app);
        }
    });
    Ok(())
}

/// Falta el permiso de Grabación de pantalla (sólo existe en macOS).
#[derive(Debug)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct NoScreenPermission;

impl std::fmt::Display for NoScreenPermission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Lector necesita permiso de Grabación de pantalla")
    }
}

impl std::error::Error for NoScreenPermission {}

/// Un punto en el centro del monitor, en las coordenadas con que se buscan los monitores: píxeles
/// físicos en Windows, puntos en macOS. Tauri da en macOS los puntos por la escala de cada
/// monitor; con el cursor (que va por la escala del principal) no se encontraba el monitor en la
/// mitad derecha o inferior de una pantalla Retina.
fn capture_point(m: &tauri::Monitor) -> (i32, i32) {
    let (pos, size) = (m.position(), m.size());
    let x = f64::from(pos.x) + f64::from(size.width) / 2.0;
    let y = f64::from(pos.y) + f64::from(size.height) / 2.0;
    let k = if cfg!(target_os = "macos") { m.scale_factor() } else { 1.0 };
    ((x / k).round() as i32, (y / k).round() as i32)
}

fn reveal_overlay(app: &AppHandle) {
    if let Some(overlay) = app.get_webview_window("overlay") {
        if !overlay.is_visible().unwrap_or(true) {
            let _ = overlay.show();
            keep_on_top(&overlay, Layer::Selection);
            let _ = overlay.set_focus();
        }
    }
}

/// Monitor bajo el cursor (o el principal).
fn cursor_monitor(app: &AppHandle) -> Option<MonArea> {
    monitor_at_cursor(app).ok().map(|(m, _)| MonArea::of(app, &m))
}

/// Monitor bajo el cursor (o el principal) y dónde está el cursor dentro de él (0–1). En macOS Tauri
/// da el cursor en puntos por la escala del monitor principal, y cada monitor en puntos por su
/// propia escala: con un monitor externo de otra escala `monitor_from_point` se equivoca, así que
/// allí se compara en puntos.
pub(crate) fn monitor_at_cursor(app: &AppHandle) -> anyhow::Result<(tauri::Monitor, (f64, f64))> {
    let c = app.cursor_position()?;
    let primary = || -> anyhow::Result<tauri::Monitor> { app.primary_monitor()?.context("no hay monitores") };
    if cfg!(target_os = "macos") {
        let k = app.primary_monitor()?.map_or(1.0, |m| m.scale_factor());
        let (cx, cy) = (c.x / k, c.y / k);
        let points = |m: &tauri::Monitor| {
            let (p, sz, s) = (m.position(), m.size(), m.scale_factor());
            (f64::from(p.x) / s, f64::from(p.y) / s, f64::from(sz.width) / s, f64::from(sz.height) / s)
        };
        let found = app.available_monitors()?.into_iter().find(|m| {
            let (x, y, w, h) = points(m);
            cx >= x && cx < x + w && cy >= y && cy < y + h
        });
        let m = match found {
            Some(m) => m,
            None => primary()?,
        };
        let (x, y, w, h) = points(&m);
        return Ok((m, ((cx - x) / w.max(1.0), (cy - y) / h.max(1.0))));
    }
    let m = match app.monitor_from_point(c.x, c.y)? {
        Some(m) => m,
        None => primary()?,
    };
    let (p, sz) = (m.position(), m.size());
    let frac = (
        (c.x - f64::from(p.x)) / f64::from(sz.width.max(1)),
        (c.y - f64::from(p.y)) / f64::from(sz.height.max(1)),
    );
    Ok((m, frac))
}

/// Pone la ventana en `r` (píxeles físicos de un monitor con escala `scale`).
fn set_bounds(win: &tauri::WebviewWindow, r: PhysRect, scale: f64) {
    if cfg!(target_os = "macos") {
        // AppKit trabaja en puntos. Tauri convierte los píxeles con la escala del monitor donde
        // está la ventana, no la del destino: entre una pantalla Retina y una normal la dejaba en
        // otro sitio. Primero el tamaño: AppKit lo cambia dejando fija la esquina de abajo.
        let _ = win.set_size(LogicalSize::new(f64::from(r.w) / scale, f64::from(r.h) / scale));
        let _ = win.set_position(LogicalPosition::new(f64::from(r.x) / scale, f64::from(r.y) / scale));
    } else {
        let pos = PhysicalPosition::new(r.x, r.y);
        let _ = win.set_position(pos);
        let _ = win.set_size(PhysicalSize::new(r.w, r.h));
        // Repetido: al pasar a un monitor con otro DPI Windows reajusta la ventana.
        let _ = win.set_position(pos);
    }
}

/// Pone la ventana de la isla arriba al centro de su monitor, con el tamaño que pidió la página:
/// bajo la barra de menús o, si sale del notch, pegada al borde de arriba y centrada en él.
fn place_island(app: &AppHandle) {
    let Some(win) = app.get_webview_window("reader") else { return };
    let st = app.state::<AppState>();
    let (area, (w, h), notch) = {
        let isl = st.island.lock().unwrap();
        (isl.area, isl.size, isl.notch)
    };
    let Some(a) = area.or_else(|| cursor_monitor(app)) else { return };
    let (pw, ph) = ((w * a.scale).round() as u32, (h * a.scale).round() as u32);
    let r = match notch {
        Some(n) => {
            let x = a.left + (n.center * a.scale - f64::from(pw) / 2.0).round() as i32;
            PhysRect { x, y: a.top, w: pw, h: ph }
        }
        None => PhysRect { x: a.x + (a.w as i32 - pw as i32) / 2, y: a.y, w: pw, h: ph },
    };
    set_bounds(&win, r, a.scale);
}

/// La isla sale del notch si su monitor tiene uno y la configuración lo pide. Si eso cambia, la
/// página se entera para cambiar de forma (y de tamaño, que vuelve con `island_resize`).
fn sync_notch(app: &AppHandle) {
    let st = app.state::<AppState>();
    let wanted = st.cfg.lock().unwrap().ui.notch;
    let mut isl = st.island.lock().unwrap();
    let notch = isl.area.and_then(|a| a.notch).filter(|_| wanted);
    if notch != isl.notch {
        isl.notch = notch;
        drop(isl);
        // Si la página apenas se está creando, lo pregunta ella (`island_notch`).
        let _ = app.emit_to("reader", "island:notch", notch);
    }
}

/// Muestra la isla en el monitor `area` (o en el del cursor) y le da el foco para los atajos.
fn show_island(app: &AppHandle, area: Option<MonArea>) {
    let area = area.or_else(|| cursor_monitor(app));
    app.state::<AppState>().island.lock().unwrap().area = area;
    sync_notch(app);
    place_island(app);
    if let Some(win) = ensure_reader(app) {
        let was_visible = win.is_visible().unwrap_or(true);
        let _ = win.show();
        keep_on_top(&win, Layer::Island);
        let _ = win.set_focus();
        // Saliendo del notch, la isla crece desde él.
        if !was_visible {
            to_reader(app, "island:shown", ());
        }
    }
}

fn start_reading(app: &AppHandle, input: Input) {
    stop_reading(app);
    let st = app.state::<AppState>();
    let cfg = st.cfg.lock().unwrap().clone();
    let settings = Settings {
        engine: cfg.tts.engine,
        voices: cfg.tts.clone(),
        rate: cfg.tts.rate,
        precise: cfg.llm.precise_mode,
        adaptive: cfg.llm.adaptive,
        default_lang: cfg.ui.default_language,
        math_parts: cfg.ui.math_parts,
    };
    let ui: Arc<dyn Ui> = Arc::new(TauriUi(app.clone()));
    ui.emit(UiEvent::Reset);
    let deps = Deps {
        llm: st.llm.lock().unwrap().clone(),
        math: st.math.clone(),
        tts: st.tts.clone(),
        player: st.player.clone(),
    };
    let id = st.next_id.fetch_add(1, Ordering::Relaxed);
    let reading = pipeline::start(id, deps, ui, settings, input);
    *st.reading.lock().unwrap() = Some(reading);
}

fn stop_reading(app: &AppHandle) {
    let st = app.state::<AppState>();
    // Soltar la lectura la cancela (ver `Drop for Reading`).
    let old = st.reading.lock().unwrap().take();
    drop(old);
    st.player.clear();
}

fn with_reading(app: &AppHandle, c: Ctrl) {
    if let Some(r) = app.state::<AppState>().reading.lock().unwrap().as_ref() {
        r.send(c);
    }
}

// ----------------------------------------------------------------- comandos

#[tauri::command]
async fn selection_done(app: AppHandle, rect: FracRect) -> Result<(), String> {
    hide_overlay(&app);
    let sel = app.state::<AppState>().selection.lock().unwrap().take();
    let Some(sel) = sel else { return Ok(()) };
    let Some(img) = sel.image.crop(rect) else { return Ok(()) };
    eprintln!("selección {}x{}", img.width(), img.height());
    // Dónde quedó la zona en la pantalla (la tarjeta de la traducción va exactamente ahí).
    let m = sel.monitor;
    let phys = PhysRect {
        x: m.x + (rect.x.clamp(0.0, 1.0) * f64::from(m.w)).round() as i32,
        y: m.y + (rect.y.clamp(0.0, 1.0) * f64::from(m.h)).round() as i32,
        w: img.width(),
        h: img.height(),
    };
    if sel.mode == Mode::Translate {
        if capture::is_blank(&img) {
            eprintln!("traducción: la zona salió negra (DRM)");
        }
        start_translation(&app, img, phys, sel.area);
        return Ok(());
    }
    *app.state::<AppState>().last_capture.lock().unwrap() =
        Some(Capture { image: img.clone(), rect: phys, area: sel.area });
    // Primero la lectura (que reinicia la isla) y después se muestra la isla.
    if capture::is_blank(&img) {
        // No se manda a Claude: sólo leería «pantalla negra».
        stop_reading(&app);
        let ui = TauriUi(app.clone());
        ui.emit(UiEvent::Reset);
        ui.emit(UiEvent::Status {
            status: pipeline::Status::Error,
            detail: "La zona seleccionada salió negra. Si es un video, el sitio lo protege contra \
                     capturas de pantalla (DRM) y el sistema no deja leerlo. Usa las diapositivas o la \
                     transcripción del curso (en Coursera: «Descargas» o «Transcripción» bajo el video)."
                .into(),
        });
    } else {
        start_reading(&app, Input::Image(img));
    }
    show_island(&app, Some(sel.area));
    Ok(())
}

#[tauri::command]
fn selection_cancel(app: AppHandle) {
    hide_overlay(&app);
    app.state::<AppState>().selection.lock().unwrap().take();
    eprintln!("selección cancelada");
}

/// Mensajes de diagnóstico de las ventanas (van al registro).
#[tauri::command]
fn ui_log(msg: String) {
    eprintln!("{msg}");
}

fn hide_overlay(app: &AppHandle) {
    if let Some(o) = app.get_webview_window("overlay") {
        let _ = o.hide();
    }
    app.state::<AppState>().overlay_payload.lock().unwrap().take();
    release_pages(app);
}

/// La página de selección acaba de cargar: si ya la esperaban, recibe la captura.
#[tauri::command]
fn overlay_hello(app: AppHandle) -> Option<serde_json::Value> {
    app.state::<AppState>().overlay_payload.lock().unwrap().clone()
}

/// La ventana de selección ya tiene la captura congelada (`frozen`) o no pudo cargarla.
#[tauri::command]
fn overlay_ready(app: AppHandle, id: u64, frozen: bool) {
    let current = app.state::<AppState>().selection.lock().unwrap().as_ref().is_some_and(|s| s.id == id);
    if current {
        if !frozen {
            eprintln!("no se pudo mostrar la captura congelada; selección sobre la pantalla en vivo");
        }
        reveal_overlay(&app);
    }
}

#[tauri::command]
fn player_toggle(app: AppHandle) {
    with_reading(&app, Ctrl::Toggle);
}

#[tauri::command]
fn player_stop(app: AppHandle) {
    with_reading(&app, Ctrl::Stop);
}

#[tauri::command]
fn player_seek(app: AppHandle, delta: i32) {
    with_reading(&app, Ctrl::Seek(delta));
}

#[tauri::command]
fn player_seek_words(app: AppHandle, delta: i32) {
    with_reading(&app, Ctrl::SeekWords(delta));
}

#[tauri::command]
fn player_seek_segment(app: AppHandle, seg: usize, word: Option<usize>) {
    with_reading(&app, Ctrl::SeekSegment(seg, word));
}

#[tauri::command]
fn set_rate(app: AppHandle, rate: f32) {
    let rate = rate.clamp(0.5, 3.0);
    update_config(&app, |c| c.tts.rate = rate);
    with_reading(&app, Ctrl::SetRate(rate));
}

/// Tamaño de la isla elegido en la isla (botón Aa o Ctrl +/−). Se avisa a todas las ventanas
/// para que Ajustes muestre el mismo valor.
#[tauri::command]
fn set_ui_scale(app: AppHandle, scale: f64) {
    let scale = UiConfig::clamp_scale(scale);
    update_config(&app, |c| c.ui.scale = scale);
    let _ = app.emit("ui:scale", scale);
}

/// Volumen del sistema, para la barra de la isla (la misma que la de Windows).
#[tauri::command]
async fn system_volume() -> Result<SysVolume, String> {
    sysvol::get().await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn set_system_volume(level: Option<f32>, muted: Option<bool>) -> Result<SysVolume, String> {
    sysvol::set(level, muted).await.map_err(|e| format!("{e:#}"))
}

// ------------------------------------------------------- traducir en su lugar

/// Ventana de la tarjeta (más la franja de la píldora) dentro del área de trabajo del monitor.
fn card_window(card: PhysRect, area: MonArea) -> (PhysRect, [i32; 4], &'static str) {
    let band = (60.0 * area.scale).round() as i32;
    // La píldora de controles mide ~550 px lógicos.
    let min_w = (600.0 * area.scale).round() as u32;
    let w = card.w.max(min_w).min(area.w.max(card.w));
    let right = area.x + area.w as i32;
    let x = (card.x - (w as i32 - card.w as i32) / 2).clamp(area.x.min(card.x), (right - w as i32).max(card.x));
    let bottom = area.y + area.h as i32;
    let (y, h, pill) = if card.y + card.h as i32 + band <= bottom {
        (card.y, card.h + band as u32, "below")
    } else if card.y - band >= area.y {
        (card.y - band, card.h + band as u32, "above")
    } else {
        (card.y, card.h, "inside")
    };
    let win = PhysRect { x, y, w, h };
    (win, [card.x - x, card.y - y, card.w as i32, card.h as i32], pill)
}

struct TauriTr {
    app: AppHandle,
    id: u64,
}

impl TrUi for TauriTr {
    fn emit(&self, ev: TrEvent) {
        let st = self.app.state::<AppState>();
        let mut tr = st.translation.lock().unwrap();
        let Some(t) = tr.as_mut().filter(|t| t.id == self.id) else { return };
        let seq = t.events.len() as u64 + 1;
        t.events.push((seq, ev.clone()));
        let _ = self.app.emit_to(t.label.as_str(), "translate:event", (seq, ev));
    }
}

/// Abre la tarjeta sobre la zona y empieza a reconocer y traducir.
fn start_translation(app: &AppHandle, img: RgbaImage, card: PhysRect, area: MonArea) {
    end_translation(app);
    let st = app.state::<AppState>();
    let id = st.next_id.fetch_add(1, Ordering::Relaxed);
    let label = format!("translate-{id}");
    let png = match capture::to_png(&img) {
        Ok(p) => Arc::new(p),
        Err(e) => {
            eprintln!("traducción: no se pudo preparar la imagen: {e:#}");
            return;
        }
    };
    let cfg = st.cfg.lock().unwrap().clone();
    let (win, card_box, pill) = card_window(card, area);
    *st.translation.lock().unwrap() = Some(TrSession {
        id,
        label: label.clone(),
        png,
        hello: TrHello { id, card: card_box, pill, target: cfg.translate.target, events: Vec::new() },
        events: Vec::new(),
        area,
        _job: None,
    });
    let built = WebviewWindowBuilder::new(app, &label, WebviewUrl::App("translate.html".into()))
        .title("Lector · traducción")
        .visible(false)
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .build();
    let window = match built {
        Ok(w) => w,
        Err(e) => {
            eprintln!("traducción: no se pudo crear la ventana: {e}");
            st.translation.lock().unwrap().take();
            return;
        }
    };
    set_bounds(&window, win, area.scale);
    keep_on_top(&window, Layer::Island);
    let ui: Arc<dyn TrUi> = Arc::new(TauriTr { app: app.clone(), id });
    let llm = st.llm.lock().unwrap().clone();
    let job = translate::start(llm, ui, img, cfg.translate.target, cfg.translate.free_memory);
    if let Some(t) = st.translation.lock().unwrap().as_mut().filter(|t| t.id == id) {
        t._job = Some(job);
    }
    // Si la página no avisa a tiempo, se muestra igual.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(2500)).await;
        if let Some(w) = app.get_webview_window(&label) {
            if !w.is_visible().unwrap_or(true) {
                let _ = w.show();
                let _ = w.set_focus();
            }
        }
    });
}

/// Cierra la tarjeta y cancela su trabajo. Devuelve si había una abierta.
fn end_translation(app: &AppHandle) -> bool {
    let old = app.state::<AppState>().translation.lock().unwrap().take();
    let Some(old) = old else { return false };
    if let Some(w) = app.get_webview_window(&old.label) {
        let _ = w.destroy();
    }
    true
}

/// La tarjeta cargó: recibe su geometría y lo que ya pasó, y se muestra.
#[tauri::command]
fn translate_hello(app: AppHandle, window: tauri::WebviewWindow) -> Option<TrHello> {
    let st = app.state::<AppState>();
    let hello = {
        let tr = st.translation.lock().unwrap();
        let t = tr.as_ref().filter(|t| t.label == window.label())?;
        TrHello { events: t.events.clone(), ..t.hello.clone() }
    };
    let _ = window.show();
    keep_on_top(&window, Layer::Island);
    let _ = window.set_focus();
    Some(hello)
}

#[tauri::command]
fn translate_close(app: AppHandle) {
    end_translation(&app);
}

/// Lee la traducción en voz alta con la isla. `async` a propósito: los comandos síncronos corren en
/// el hilo principal, sin runtime de tokio, y la lectura lanza tareas (antes cerraba la app).
#[tauri::command]
async fn translate_read(app: AppHandle, text: String) {
    let area = app.state::<AppState>().translation.lock().unwrap().as_ref().map(|t| t.area);
    start_reading(&app, Input::Text(text));
    show_island(&app, area);
}

/// Botón de la isla: traduce la zona que se acaba de leer, o pide una nueva.
#[tauri::command]
async fn translate_last(app: AppHandle) {
    let last = app.state::<AppState>().last_capture.lock().unwrap().take();
    match last {
        Some(c) => {
            hide_reader(&app);
            stop_reading(&app);
            start_translation(&app, c.image, c.rect, c.area);
        }
        None => begin_selection(app, Mode::Translate),
    }
}

#[tauri::command]
fn translate_models() -> translate::models::Status {
    translate::models::status()
}

/// Descarga los modelos desde Ajustes; el avance llega como `models:progress`.
#[tauri::command]
async fn translate_models_download(app: AppHandle) -> Result<translate::models::Status, String> {
    let mut last = 0u64;
    translate::models::download(|done, total| {
        if done == total || done.saturating_sub(last) > total / 100 {
            last = done;
            let _ = app.emit("models:progress", (done, total));
        }
    })
    .await
    .map_err(|e| format!("{e:#}"))?;
    Ok(translate::models::status())
}

#[tauri::command]
fn translate_models_remove() -> Result<translate::models::Status, String> {
    translate::unload();
    translate::models::remove().map_err(|e| format!("{e:#}"))?;
    Ok(translate::models::status())
}

#[tauri::command]
fn reader_close(app: AppHandle) {
    hide_reader(&app);
    stop_reading(&app);
}

/// La página pregunta al cargar si la isla sale del notch (ver `sync_notch`).
#[tauri::command]
fn island_notch(app: AppHandle) -> Option<Notch> {
    let st = app.state::<AppState>();
    if st.island.lock().unwrap().area.is_none() {
        let area = cursor_monitor(&app);
        st.island.lock().unwrap().area = area;
    }
    sync_notch(&app);
    let notch = st.island.lock().unwrap().notch;
    notch
}

/// La isla cambió de forma: `w`×`h` es el tamaño lógico que necesita su ventana.
#[tauri::command]
fn island_resize(app: AppHandle, w: f64, h: f64) {
    app.state::<AppState>().island.lock().unwrap().size = (w.clamp(40.0, 2000.0), h.clamp(30.0, 2000.0));
    place_island(&app);
}

#[tauri::command]
fn get_config(app: AppHandle) -> Config {
    app.state::<AppState>().cfg.lock().unwrap().clone()
}

#[tauri::command]
fn save_config(app: AppHandle, mut cfg: Config) -> Result<(), String> {
    cfg.ui.scale = UiConfig::clamp_scale(cfg.ui.scale);
    cfg.switcher.scale = SwitcherConfig::clamp_scale(cfg.switcher.scale);
    let st = app.state::<AppState>();
    let old = st.cfg.lock().unwrap().clone();
    // Sólo se revisa lo que cambió: un choque que ya existía no impide guardar lo demás.
    for (field, new, before) in [
        (Field::Read, &cfg.hotkey, &old.hotkey),
        (Field::Translate, &cfg.translate.hotkey, &old.translate.hotkey),
        (Field::Switcher, &cfg.switcher.hotkey, &old.switcher.hotkey),
    ] {
        let mine = field == Field::Switcher;
        let changed = new != before || (mine && cfg.switcher != old.switcher);
        if !changed || (mine && !(cfg!(target_os = "macos") && cfg.switcher.enabled)) {
            continue;
        }
        if let Some(c) = field.check(new, &cfg) {
            if !(mine && c.can_take && cfg.switcher.take_over) {
                return Err(c.text);
            }
        }
    }
    // Se sueltan todos y se registran los nuevos: así también se pueden intercambiar.
    let gs = app.global_shortcut();
    let _ = gs.unregister(old.hotkey.as_str());
    let _ = gs.unregister(old.translate.hotkey.as_str());
    let new = [&cfg.hotkey, &cfg.translate.hotkey];
    let done = new.iter().try_for_each(|hotkey| {
        gs.register(hotkey.as_str())
            .map_err(|e| format!("El atajo {} no es válido o ya está en uso: {e}", hotkeys::label(hotkey)))
    });
    #[cfg(target_os = "macos")]
    let done = done.and_then(|()| crate::switcher::configure(&app, &cfg.switcher));
    if let Err(e) = done {
        // Se vuelve a los de antes.
        for hotkey in new {
            let _ = gs.unregister(hotkey.as_str());
        }
        register_hotkeys(&app, &old);
        return Err(e);
    }
    if cfg.llm.model != old.llm.model {
        let llm = make_client(&cfg);
        *st.llm.lock().unwrap() = llm.clone();
        tauri::async_runtime::spawn(check_llm(app.clone(), llm));
    }
    *st.cfg.lock().unwrap() = cfg.clone();
    cfg.save().map_err(|e| format!("No se pudo guardar: {e:#}"))?;
    sync_tray(&app, &cfg);
    if cfg.ui.notch != old.ui.notch {
        sync_notch(&app);
        place_island(&app);
    }
    if cfg.ui.scale != old.ui.scale {
        let _ = app.emit("ui:scale", cfg.ui.scale);
    }
    Ok(())
}

/// De qué función es un atajo en Ajustes.
#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Field {
    Read,
    Translate,
    Switcher,
}

impl Field {
    /// Revisa `accel` contra macOS y contra los demás atajos de `cfg`.
    fn check(self, accel: &str, cfg: &Config) -> Option<hotkeys::Conflict> {
        let mut others = Vec::new();
        if self != Field::Read {
            others.push(("Leer una zona", cfg.hotkey.as_str()));
        }
        if self != Field::Translate {
            others.push(("Traducir en su lugar", cfg.translate.hotkey.as_str()));
        }
        if self != Field::Switcher && cfg!(target_os = "macos") && cfg.switcher.enabled {
            others.push(("Cambiar de ventana", cfg.switcher.hotkey.as_str()));
        }
        hotkeys::check(accel, &others, self == Field::Switcher)
    }
}

/// Ajustes pregunta por un atajo antes de guardarlo; `cfg` trae lo que muestra el formulario.
#[tauri::command]
fn hotkey_check(field: Field, accel: String, cfg: Config) -> Option<hotkeys::Conflict> {
    field.check(&accel, &cfg)
}

/// Mientras se graba un atajo en Ajustes, los de Lector (y los de macOS, si se puede) se sueltan: si
/// no, pulsar uno que ya existe lo ejecutaría en vez de mostrarse en el campo.
#[tauri::command]
fn hotkeys_pause(app: AppHandle, on: bool) {
    let cfg = app.state::<AppState>().cfg.lock().unwrap().clone();
    let gs = app.global_shortcut();
    for hotkey in [&cfg.hotkey, &cfg.translate.hotkey] {
        let _ = gs.unregister(hotkey.as_str());
    }
    #[cfg(target_os = "macos")]
    {
        crate::switcher::pause(&app);
        let _ = app.run_on_main_thread(move || hotkeys::system::suspend(on));
    }
    if !on {
        register_hotkeys(&app, &cfg);
    }
}

/// La lista de atajos de macOS, para apagar o cambiar el que estorba.
#[tauri::command]
fn open_keyboard_settings() {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.Keyboard-Settings.extension?Shortcuts")
        .spawn();
}

/// El permiso de Accesibilidad, que necesita el cambiador de ventanas; con `ask`, además lo pide.
#[tauri::command]
fn accessibility(ask: bool) -> bool {
    #[cfg(target_os = "macos")]
    {
        let ok = crate::switcher::trusted();
        if ask && !ok {
            crate::switcher::ask_permission();
        }
        ok
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = ask;
        true
    }
}

#[tauri::command]
async fn list_voices(app: AppHandle, engine: Engine) -> Result<Vec<VoiceInfo>, String> {
    let tts = app.state::<AppState>().tts.clone();
    tts.voices(engine).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn test_voice(app: AppHandle, engine: Engine, voice: String, lang: Lang) -> Result<(), String> {
    let text = match lang {
        Lang::Es => "Hola, así suena esta voz. La raíz cuadrada de x es igual a dos.",
        Lang::En => "Hello, this is how this voice sounds. The square root of x equals two.",
    };
    stop_reading(&app);
    let (tts, player, rate) = {
        let st = app.state::<AppState>();
        let rate = st.cfg.lock().unwrap().tts.rate;
        (st.tts.clone(), st.player.clone(), rate)
    };
    let utt = tts
        .synthesize(engine, &voice, lang, rate, text)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let marks: Vec<(u32, Target)> = Vec::new();
    player.enqueue(PlayItem { tag: 0, audio: utt.audio, marks, end_ms: utt.end_ms });
    Ok(())
}

#[tauri::command]
async fn llm_status(model: String) -> Result<String, String> {
    let llm = ClaudeClient::new(&model, secrets::get_api_key().map(|(k, _)| k));
    match llm.check().await {
        Ok(()) => Ok(format!("Conectado: {model} está disponible y acepta imágenes.")),
        Err(e) if claude::is_unreachable(&e) => Err("Sin conexión con Anthropic.".to_owned()),
        Err(e) => Err(e.to_string()),
    }
}

#[derive(serde::Serialize)]
struct KeyStatus {
    present: bool,
    source: Option<KeySource>,
    /// Últimos 4 caracteres, para reconocerla sin mostrarla.
    hint: String,
}

#[tauri::command]
fn api_key_status() -> KeyStatus {
    match secrets::get_api_key() {
        Some((key, source)) => KeyStatus {
            present: true,
            source: Some(source),
            hint: key.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect(),
        },
        None => KeyStatus { present: false, source: None, hint: String::new() },
    }
}

/// Guarda (o borra, si viene vacía) la key en el almacén de credenciales y reconecta.
#[tauri::command]
fn set_api_key(app: AppHandle, key: String) -> Result<KeyStatus, String> {
    let key = key.trim();
    if key.is_empty() {
        secrets::clear_api_key()
    } else {
        secrets::set_api_key(key)
    }
    .map_err(|e| format!("No se pudo guardar la API key: {e:#}"))?;
    let st = app.state::<AppState>();
    let llm = make_client(&st.cfg.lock().unwrap());
    *st.llm.lock().unwrap() = llm.clone();
    tauri::async_runtime::spawn(check_llm(app.clone(), llm));
    Ok(api_key_status())
}
