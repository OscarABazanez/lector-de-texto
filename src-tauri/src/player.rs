//! Reproductor en un hilo propio (rodio) que avisa cuándo empieza cada palabra.

use std::collections::VecDeque;
use std::io::Cursor;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::Duration;

use rodio::Source;

use crate::doc::Target;

/// Audio de un fragmento y en qué milisegundo se resalta cada palabra/fórmula.
pub struct PlayItem {
    pub tag: u64,
    pub audio: Vec<u8>,
    pub marks: Vec<(u32, Target)>,
    /// Fin de la voz; se corta ahí (más un margen) el silencio que dejan los motores.
    pub end_ms: Option<u32>,
}

#[derive(Clone, Debug)]
pub enum PlayerEvent {
    Started { tag: u64 },
    Highlight { tag: u64, target: Target },
    Finished { tag: u64 },
    Paused(bool),
    Error(String),
}

enum Cmd {
    Enqueue(PlayItem),
    TogglePause,
    Clear,
}

pub struct Player {
    tx: Sender<Cmd>,
}

struct Current {
    tag: u64,
    marks: Vec<(u32, Target)>,
    next: usize,
}

/// La salida de audio. Se abre al empezar a leer y se cierra poco después de terminar: abierta gasta CPU
/// aunque esté en silencio, y seguiría en la bocina de antes al conectar unos audífonos.
struct Output {
    sink: rodio::MixerDeviceSink,
    player: rodio::Player,
}

impl Output {
    fn open() -> Result<Self, String> {
        let mut sink = rodio::DeviceSinkBuilder::open_default_sink().map_err(|e| e.to_string())?;
        sink.log_on_drop(false);
        let player = Self::player(&sink);
        Ok(Self { sink, player })
    }

    fn player(sink: &rodio::MixerDeviceSink) -> rodio::Player {
        let player = rodio::Player::connect_new(sink.mixer());
        // Sólo en desarrollo: LECTOR_DEMO_MUDO lee sin sonar, para medir el consumo.
        #[cfg(debug_assertions)]
        if std::env::var_os("LECTOR_DEMO_MUDO").is_some() {
            player.set_volume(0.0);
        }
        player
    }

    /// Un Player nuevo: corta lo que sonaba y `get_pos` arranca en cero.
    fn restart(&mut self) {
        self.player = Self::player(&self.sink);
    }
}

const RELEASE_AFTER: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_millis(15);
/// Pausa natural que se conserva después de la última palabra.
const TAIL_MS: u64 = 280;

impl Player {
    pub fn new(on_event: impl Fn(PlayerEvent) + Send + 'static) -> Player {
        let (tx, rx) = channel::<Cmd>();
        std::thread::Builder::new()
            .name("player".into())
            .spawn(move || {
                let mut out: Option<Output> = None;
                let mut queue: VecDeque<PlayItem> = VecDeque::new();
                let mut current: Option<Current> = None;
                let mut paused = false;

                loop {
                    let busy = current.is_some() || !queue.is_empty();
                    let cmd = if busy {
                        rx.recv_timeout(TICK)
                    } else if out.is_some() {
                        rx.recv_timeout(RELEASE_AFTER)
                    } else {
                        rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
                    };
                    match cmd {
                        Ok(Cmd::Enqueue(item)) => queue.push_back(item),
                        Ok(Cmd::TogglePause) => {
                            if current.is_some() || !queue.is_empty() {
                                paused = !paused;
                                if let Some(o) = &out {
                                    if paused {
                                        o.player.pause();
                                    } else {
                                        o.player.play();
                                    }
                                }
                                on_event(PlayerEvent::Paused(paused));
                            }
                        }
                        Ok(Cmd::Clear) => {
                            queue.clear();
                            if current.take().is_some() {
                                // Al soltar el Player anterior se corta su sonido.
                                if let Some(o) = out.as_mut() {
                                    o.restart();
                                }
                            }
                            if paused {
                                paused = false;
                                on_event(PlayerEvent::Paused(false));
                            }
                        }
                        Err(RecvTimeoutError::Timeout) if busy => {}
                        Err(RecvTimeoutError::Timeout) => out = None,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }

                    if let (Some(cur), Some(o)) = (current.as_mut(), &out) {
                        let pos = o.player.get_pos().as_millis() as u32;
                        while cur.next < cur.marks.len() && cur.marks[cur.next].0 <= pos {
                            on_event(PlayerEvent::Highlight { tag: cur.tag, target: cur.marks[cur.next].1 });
                            cur.next += 1;
                        }
                        if o.player.empty() {
                            on_event(PlayerEvent::Finished { tag: cur.tag });
                            current = None;
                        }
                    }

                    if current.is_none() && !paused {
                        while let Some(item) = queue.pop_front() {
                            if out.is_none() {
                                match Output::open() {
                                    Ok(o) => out = Some(o),
                                    Err(e) => on_event(PlayerEvent::Error(format!("no hay salida de audio: {e}"))),
                                }
                            }
                            let Some(o) = out.as_mut() else {
                                on_event(PlayerEvent::Finished { tag: item.tag });
                                continue;
                            };
                            match rodio::Decoder::new(Cursor::new(item.audio)) {
                                Ok(src) => {
                                    // Un Player nuevo por fragmento: así `get_pos` arranca en cero.
                                    o.restart();
                                    match item.end_ms {
                                        Some(end) => o.player.append(
                                            src.take_duration(Duration::from_millis(u64::from(end) + TAIL_MS)),
                                        ),
                                        None => o.player.append(src),
                                    }
                                    on_event(PlayerEvent::Started { tag: item.tag });
                                    current = Some(Current { tag: item.tag, marks: item.marks, next: 0 });
                                    break;
                                }
                                Err(e) => {
                                    on_event(PlayerEvent::Error(format!("audio inválido: {e}")));
                                    on_event(PlayerEvent::Finished { tag: item.tag });
                                }
                            }
                        }
                    }
                }
            })
            .expect("hilo de audio");
        Player { tx }
    }

    pub fn enqueue(&self, item: PlayItem) {
        let _ = self.tx.send(Cmd::Enqueue(item));
    }

    pub fn toggle_pause(&self) {
        let _ = self.tx.send(Cmd::TogglePause);
    }

    /// Detiene lo que suena y vacía la cola.
    pub fn clear(&self) {
        let _ = self.tx.send(Cmd::Clear);
    }
}
