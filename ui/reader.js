const { invoke } = window.__TAURI__.core;

/** Rust puede crear esta página en el momento de usarla: guarda lo que le manda hasta que avisa que ya
 *  escucha (`page_ready`, al final de la carga). */
const waits = [];
const listen = (name, fn) => waits.push(window.__TAURI__.event.listen(name, fn));
window.addEventListener('load', () => Promise.all(waits).then(() => invoke('page_ready')));

const $ = (id) => document.getElementById(id);

/** En Mac los atajos se escriben como en el resto del sistema (también lo usa settings.js). */
const IS_MAC = navigator.userAgent.includes('Mac');
if (IS_MAC) {
  // ⌃⌥L para los atajos globales y ⌘ para los de la isla, donde Ctrl y ⌘ hacen lo mismo.
  const macKeys = (s) =>
    s.replace(/Ctrl\+Alt\+/g, '⌃⌥').replace(/Ctrl ([+−0])/g, '⌘$1').replace(/Ctrl\+/g, '⌘');
  for (const el of document.querySelectorAll('[title]')) el.title = macKeys(el.title);
  const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  for (let n = walk.nextNode(); n; n = walk.nextNode()) {
    if (n.nodeValue.includes('Ctrl')) n.nodeValue = macKeys(n.nodeValue);
  }
}

/** Un atajo de config.toml («Ctrl+Alt+L») como lo escribe cada sistema: igual en Windows, «⌃⌥L» en macOS. */
function keyLabel(accel) {
  if (!IS_MAC) return accel;
  const sym = { ctrl: '⌃', control: '⌃', alt: '⌥', option: '⌥', shift: '⇧', super: '⌘', cmd: '⌘', command: '⌘', meta: '⌘' };
  const parts = accel.split('+');
  const names = { Tab: '⇥', Space: 'Espacio', ArrowLeft: '←', ArrowRight: '→', ArrowUp: '↑', ArrowDown: '↓' };
  const last = parts.pop();
  const key = names[last] ?? last;
  // macOS siempre los ordena ⌃⌥⇧⌘.
  const order = '⌃⌥⇧⌘';
  const mods = parts.map((p) => sym[p.trim().toLowerCase()] ?? p).sort((x, y) => order.indexOf(x) - order.indexOf(y));
  return mods.join('') + key;
}

const island = $('island');
const pill = $('pill');
const panel = $('panel');
const scroller = $('scroller');
const content = $('content');
const notice = $('notice');
const sizer = $('sizer');
const prefs = $('prefs');
const volumer = $('volumer');
const trOffer = $('tr-offer');

const STATUS = {
  transcribing: 'Leyendo la imagen…',
  thinking: 'Analizando con más detalle…',
  reading: 'Leyendo en voz alta',
  paused: 'En pausa',
  stopped: 'Detenido',
  done: 'Terminado',
  error: 'Error',
};

/**
 * Tamaños de la isla en el nivel Normal (px lógicos) y margen de la ventana a su alrededor para
 * la sombra; se multiplican por `scale`. El panel toma el alto de su texto, entre `minH` y `maxH`
 * (nunca más del 60 % de la pantalla); con más texto, se desplaza.
 */
const PANEL = { w: 620, minH: 170, maxH: 520 };
const FOLDED = { w: 440, h: 40 };
const PILL = { h: 36, minW: 120, maxW: 520 };
const MARGIN = { side: 18, top: 10, bottom: 28 };
/** Alto máximo de los ajustes en tamaño Normal (y nunca más del 85 % de la pantalla). */
const SETTINGS_MAX_H = 960;

/** Niveles de tamaño de toda la isla (letra, fórmulas y botones). */
const SCALES = [
  { v: 0.85, name: 'Pequeño' },
  { v: 1, name: 'Normal' },
  { v: 1.15, name: 'Grande' },
  { v: 1.3, name: 'Muy grande' },
  { v: 1.5, name: 'Máximo' },
];
let scale = 1;
/** Medida del nivel Normal → px en el tamaño actual. */
const sc = (v) => Math.round(v * scale);
/** Lo que dura la animación de la isla (`--morph` en reader.css), con un poco de holgura. */
const MORPH_MS = 420;
/** Plegada y terminada, la isla se oculta sola tras este tiempo. */
const AUTO_HIDE_MS = 4000;

/** id de segmento → { el, kind, words, display, block, spoken } */
let segs = new Map();
let order = [];
let paragraph = null;
let current = null;
/** Fragmento de fórmula resaltado (dentro de `current`). */
let currentPart = null;
/** Lo que suena ahora: `{ s, word }` en texto o `{ s }` en una fórmula. */
let now = null;
let status = 'done';
let detail = '';
let langLabel = '';
/** 'hidden' | 'pill' | 'panel' | 'settings' */
let mode = 'hidden';
/** Forma a la que vuelve la isla al cerrar los ajustes. */
let prevMode = 'hidden';
/** El usuario plegó la isla en esta lectura: sigue leyendo sin abrir el panel. */
let folded = false;
/** Notch de la cámara del que sale la isla (`{ w, h }` en px de la página, que son puntos);
 *  `null` si flota bajo la barra de menús. */
let notch = null;
let hideTimer = null;

listen('reader:event', ({ payload }) => handlers[payload.type]?.(payload));

const handlers = {
  reset() {
    segs = new Map();
    order = [];
    paragraph = null;
    current = null;
    currentPart = null;
    now = null;
    langLabel = '';
    content.innerHTML = '<div class="skeleton"><div></div><div></div><div></div></div>';
    notice.hidden = true;
    trOffer.hidden = true;
    showRow(null);
    folded = false;
    mode = 'pill';
    setStatus('transcribing', '');
  },
  segment({ seg }) {
    render(seg);
    if (folded) return;
    if (mode === 'pill') setMode('panel');
    // Con los ajustes abiertos, el texto espera en el panel para cuando se cierren.
    else if (mode === 'settings' && prevMode === 'pill') prevMode = 'panel';
  },
  mathSpoken({ seg, spoken, pieces, annotated, kinds }) {
    const s = segs.get(seg);
    if (!s) return;
    s.spoken = spoken;
    s.pieces = pieces || [];
    s.kinds = kinds || [];
    s.el.title = spoken;
    if (annotated) markParts(s, annotated);
    if (current === s.el) showNow();
  },
  highlight({ seg, word }) {
    highlight(seg, word);
  },
  status({ status, detail }) {
    setStatus(status, detail);
  },
  lang({ lang, voice }) {
    // Sin nombre cuando suena la voz predeterminada del sistema.
    langLabel = [lang === 'en' ? 'Inglés' : 'Español', voiceName(voice)].filter(Boolean).join(' · ');
    showNow();
  },
  notice({ msg }) {
    notice.textContent = msg;
    notice.hidden = false;
    if (folded) return;
    if (mode === 'settings') prevMode = 'panel';
    else if (mode !== 'panel') setMode('panel');
  },
};

function setStatus(s, d) {
  status = s;
  detail = d || '';
  island.dataset.status = s;
  if (s === 'error' && d) handlers.notice({ msg: d });
  if (s === 'done') offerTranslation();
  if (s === 'done' || s === 'stopped' || s === 'error') {
    content.querySelector('.skeleton')?.remove();
    current?.classList.remove('hl');
    currentPart?.classList.remove('hlp');
    current = null;
    currentPart = null;
    now = null;
  }
  showNow();
  layout();
  scheduleHide();
}

/** Si casi todo el texto está en japonés o chino (sin voz para leerlo), ofrece traducirlo. */
function offerTranslation() {
  const text = plainText().replace(/\s+/g, '');
  if (text.length < 4) return;
  const cjk = (text.match(/[\u3040-\u30ff\u3400-\u9fff\uf900-\ufaff]/g) || []).length;
  if (cjk / text.length < 0.3) return;
  const kana = /[\u3040-\u30ff]/.test(text);
  $('tr-offer-text').textContent = `El texto está en ${kana ? 'japonés' : 'chino'} y Lector no tiene voz para ese idioma.`;
  trOffer.hidden = false;
  if (!folded && mode === 'pill') setMode('panel');
}

/** «es-MX-DaliaNeural» → «Dalia»; «Microsoft Sabina» → «Sabina». */
function voiceName(voice) {
  const edge = /^[a-z]{2,3}-[A-Z]{2}-(.+?)(?:Multilingual)?Neural$/.exec(voice);
  if (edge) return edge[1];
  return voice.replace(/^Microsoft\s+/, '').replace(/\s+(Desktop|Online)\b.*$/, '');
}

// --------------------------------------------------------- forma de la isla

function setMode(m) {
  mode = m;
  showNow();
  layout();
  scheduleHide();
}

/** Plegada y terminada, la isla se oculta sola al poco tiempo. */
function scheduleHide() {
  clearTimeout(hideTimer);
  if (mode === 'pill' && status === 'done') hideTimer = setTimeout(close, AUTO_HIDE_MS);
}

function layout() {
  island.classList.toggle('hidden', mode === 'hidden');
  if (mode !== 'pill') island.classList.remove('chin');
  island.classList.toggle('open', mode === 'panel' || mode === 'settings');
  island.classList.toggle('settings', mode === 'settings');
  island.classList.toggle('folded', mode === 'pill' && folded);
  watchVolume(mode !== 'hidden');
  if (mode === 'hidden') return;
  let w;
  let h;
  if (mode === 'settings') {
    w = panelWidth();
    prefs.style.width = `${w}px`;
    h = settingsHeight();
  } else if (mode === 'panel') {
    w = panelWidth();
    panel.style.width = `${w}px`;
    h = panelHeight();
  } else if (notch) {
    ({ w, h } = notchPill());
  } else if (folded && (status === 'reading' || status === 'paused')) {
    w = Math.min(sc(FOLDED.w), maxWidth());
    h = sc(FOLDED.h);
  } else {
    // Sólo cambia con el estado, no con cada palabra: la ventana no se redimensiona al leer.
    w = measurePill();
    h = sc(folded ? FOLDED.h : PILL.h);
  }
  pill.style.width = `${w}px`;
  resize(w, h);
}

/**
 * La píldora saliendo del notch: alas iguales a los lados de la cámara (el indicador a la izquierda,
 * texto y botones a la derecha) y, si el texto no cabe o es la frase que se lee, un renglón abajo.
 */
function notchPill() {
  const reading = status === 'reading' || status === 'paused';
  const btns = folded ? (reading ? 2 : 1) : 0;
  const btnW = btns ? btns * sc(30) + (btns - 1) * sc(4) : 0;
  const clone = $('pill-text').cloneNode(true);
  clone.removeAttribute('id');
  clone.style.cssText = 'position: absolute; width: max-content; visibility: hidden;';
  pill.appendChild(clone);
  const textW = Math.ceil(clone.getBoundingClientRect().width) + 2;
  clone.remove();
  // Más el margen al borde de la isla y el aire junto a la cámara.
  const right = textW + (btns ? btnW + sc(8) : 0) + sc(16) + sc(14);
  const chin = (folded && reading) || right > sc(170);
  const wing = Math.max(sc(120), chin ? btnW + sc(14) : right);
  // Con letra grande los botones no caben en el alto del notch: la franja crece.
  const band = Math.max(notch.h, sc(36));
  island.classList.toggle('chin', chin);
  island.style.setProperty('--band', `${band}px`);
  return {
    w: Math.min(Math.round(notch.w + 2 * wing), maxWidth()),
    h: Math.round(band + (chin ? sc(34) : 0)),
  };
}

/** Suma de propiedades de CSS en px (márgenes, rellenos) de un elemento. */
function px(el, ...props) {
  const cs = getComputedStyle(el);
  return props.reduce((sum, p) => sum + parseFloat(cs[p]), 0);
}

/** Lo más ancho que puede ser la isla en esta pantalla, con su margen. */
const maxWidth = () => Math.round(screen.availWidth * 0.94) - 2 * sc(MARGIN.side);
const panelWidth = () => Math.min(sc(PANEL.w), maxWidth());

/**
 * Alto que necesita el panel: encabezado, regla de tamaños, aviso, texto y controles. No depende del alto actual
 * del panel (que puede estar a media animación), sólo de las piezas y del ancho fijo del texto.
 */
function panelHeight() {
  const box = (el) => (el.hidden ? 0 : el.offsetHeight + px(el, 'marginTop', 'marginBottom'));
  const h =
    px(panel, 'paddingTop', 'paddingBottom') +
    panel.querySelector('header').offsetHeight +
    panel.querySelector('footer').offsetHeight +
    box(sizer) +
    box(volumer) +
    box(notice) +
    box(trOffer) +
    px(scroller, 'marginTop', 'paddingTop', 'paddingBottom') +
    content.offsetHeight +
    // KaTeX dibuja unos píxeles fuera de su caja: sin holgura saldría una barra de desplazamiento.
    sc(8);
  const maxH = Math.min(sc(PANEL.maxH), Math.round(screen.availHeight * 0.6));
  return Math.round(Math.min(maxH, Math.max(sc(PANEL.minH), h)));
}

/** Alto de los ajustes: todos sus grupos, hasta el 85 % de la pantalla; con más, se desplazan. */
function settingsHeight() {
  const h =
    px(prefs, 'paddingTop', 'paddingBottom') +
    prefs.querySelector('header').offsetHeight +
    px($('p-scroller'), 'marginTop', 'paddingTop', 'paddingBottom') +
    $('p-content').offsetHeight +
    prefs.querySelector('.prefs-foot').offsetHeight +
    sc(4);
  const maxH = Math.min(sc(SETTINGS_MAX_H), Math.round(screen.availHeight * 0.85));
  return Math.round(Math.min(maxH, Math.max(sc(300), h)));
}

// Al llegar texto (o al dibujarse una fórmula) el panel se ajusta, agrupando los cambios.
let fitTimer = null;
const refit = () => {
  clearTimeout(fitTimer);
  fitTimer = setTimeout(() => (mode === 'panel' || mode === 'settings') && layout(), 60);
};
new ResizeObserver(refit).observe(content);
new ResizeObserver(refit).observe(notice);
new ResizeObserver(refit).observe(trOffer);
new ResizeObserver(refit).observe(sizer);
new ResizeObserver(refit).observe(volumer);
new ResizeObserver(refit).observe($('p-content'));

/** Ancho natural de la píldora con su contenido actual. */
function measurePill() {
  const clone = pill.cloneNode(true);
  clone.removeAttribute('id');
  clone.querySelectorAll('[id]').forEach((el) => el.removeAttribute('id'));
  clone.style.cssText = 'width: max-content; visibility: hidden; transform: none; left: 0;';
  island.appendChild(clone);
  // Redondeado hacia arriba, con holgura: con un píxel de menos el texto sale con «…».
  const w = Math.ceil(clone.getBoundingClientRect().width) + 2;
  clone.remove();
  return Math.min(Math.max(w, sc(PILL.minW)), sc(PILL.maxW), maxWidth());
}

let win = { w: 0, h: 0 };
let shrinkTimer = null;

/**
 * La isla anima su tamaño dentro de una ventana transparente que la rodea. Al crecer, la
 * ventana se agranda antes de la animación; al encoger, cuando termina. Así nunca se recorta
 * y la ventana no tapa más pantalla de la necesaria.
 */
function resize(w, h) {
  const ww = w + 2 * sc(MARGIN.side);
  // Saliendo del notch, la isla va pegada al borde de arriba de la ventana.
  const wh = h + (notch ? 0 : sc(MARGIN.top)) + sc(MARGIN.bottom);
  clearTimeout(shrinkTimer);
  if (ww > win.w || wh > win.h) setWindow(Math.max(ww, win.w), Math.max(wh, win.h));
  island.style.width = `${w}px`;
  island.style.height = `${h}px`;
  if (ww !== win.w || wh !== win.h) shrinkTimer = setTimeout(() => setWindow(ww, wh), MORPH_MS);
}

function setWindow(w, h) {
  if (w === win.w && h === win.h) return;
  win = { w, h };
  invoke('island_resize', { w, h }).catch(() => {});
}

// ----------------------------------------------------------- tamaño de la isla

/**
 * Cambia el tamaño de toda la isla: todas sus medidas están en rem, así que basta con la letra
 * raíz; luego se vuelve a calcular la forma (la isla anima el cambio). `save` lo guarda en la
 * configuración (no hace falta cuando el valor viene de ella).
 */
function applyScale(v, save) {
  const next = Math.min(2, Math.max(0.5, Number(v) || 1));
  if (next !== scale) {
    scale = next;
    document.documentElement.style.fontSize = `${16 * scale}px`;
    layout();
  }
  showScale();
  if (save) invoke('set_ui_scale', { scale }).catch(() => {});
}

/** Nivel siguiente (+1) o anterior (−1) al actual, aunque el actual no sea uno de los niveles. */
function stepScale(dir) {
  const levels = SCALES.map((l) => l.v);
  const next =
    dir > 0 ? levels.find((v) => v > scale + 1e-6) : levels.reverse().find((v) => v < scale - 1e-6);
  if (next != null) applyScale(next, true);
}

/** Regla de tamaños: punto del nivel actual, nombre y botones A / A en los extremos. */
function showScale() {
  const level = SCALES.find((l) => Math.abs(l.v - scale) < 1e-6);
  for (const b of $('steps').children) b.setAttribute('aria-pressed', String(Number(b.dataset.v) === level?.v));
  const pct = `${Math.round(scale * 100)} %`;
  $('size-name').innerHTML = level ? `<b>${level.name}</b> · ${pct}` : `<b>${pct}</b>`;
  $('size-down').disabled = scale <= SCALES[0].v + 1e-6;
  $('size-up').disabled = scale >= SCALES[SCALES.length - 1].v - 1e-6;
}

/** Abre la regla de tamaño (`'size'`), la de volumen (`'vol'`) o ninguna (`null`): una a la vez. */
function showRow(which) {
  sizer.hidden = which !== 'size';
  volumer.hidden = which !== 'vol';
  $('size').setAttribute('aria-expanded', String(which === 'size'));
  $('vol').setAttribute('aria-expanded', String(which === 'vol'));
  refit();
}
const toggleRow = (which) => {
  if (which === 'vol') refreshVolume();
  showRow((which === 'size' ? sizer : volumer).hidden ? which : null);
};

for (const l of SCALES) {
  const b = document.createElement('button');
  b.dataset.v = l.v;
  b.title = `${l.name} (${Math.round(l.v * 100)} %)`;
  b.setAttribute('aria-label', `Tamaño ${l.name}`);
  b.onclick = () => applyScale(l.v, true);
  $('steps').appendChild(b);
}
showScale();

// ----------------------------------------------------------------- volumen

/**
 * La barra de volumen es la del sistema (la de la barra de tareas y las teclas de volumen):
 * muestra su valor y lo cambia. Mientras la isla está visible se vuelve a leer cada poco, por si
 * se cambia desde fuera.
 */
const sys = { level: 1, muted: false, ok: false };
/** Cambio en curso: el nivel que falta mandar (las barras mandan muchos `input` seguidos). */
let pending = null;
let sending = false;
/** Momento del último cambio desde la isla: mientras tanto no se lee (no «brinca» la barra). */
let touched = 0;
let dragging = false;

function showVolume() {
  const pct = Math.round(sys.level * 100);
  const range = $('volume');
  range.value = String(pct);
  range.style.setProperty('--f', String(sys.level));
  range.setAttribute('aria-valuetext', sys.muted ? `${pct} %, en silencio` : `${pct} %`);
  const silent = sys.muted || pct === 0;
  $('vol-name').innerHTML = !sys.ok
    ? '<b>Sin acceso al volumen</b>'
    : silent
      ? '<b>Silencio</b>'
      : `<b>Volumen</b> · ${pct} %`;
  $('vol').dataset.level = silent ? '0' : sys.level <= 0.5 ? '1' : '2';
  for (const id of ['volume', 'vol-down', 'vol-up']) $(id).disabled = !sys.ok;
  if (sys.ok) {
    $('vol-down').disabled = pct <= 0;
    $('vol-up').disabled = pct >= 100;
  }
}

function applySys(v) {
  sys.level = v.level;
  sys.muted = v.muted;
  sys.ok = true;
  showVolume();
}

/** Lee el volumen del sistema, salvo que se esté cambiando desde la isla. */
function refreshVolume() {
  if (dragging || sending || Date.now() - touched < 800) return;
  invoke('system_volume')
    .then((v) => !dragging && !sending && Date.now() - touched >= 800 && applySys(v))
    .catch(() => {
      sys.ok = false;
      showVolume();
    });
}

/** Manda el cambio al sistema; si llegan más mientras tanto, sólo el último. */
function sendVolume(change) {
  touched = Date.now();
  pending = { ...(pending || {}), ...change };
  if (sending) return;
  sending = true;
  const next = pending;
  pending = null;
  invoke('set_system_volume', next)
    .then(applySys)
    .catch(() => {})
    .finally(() => {
      sending = false;
      touched = Date.now();
      if (pending) sendVolume({});
    });
}

/** Nivel de 0 a 1. Al subirlo se quita el silencio, como en la barra de tareas. */
function setVolume(level) {
  sys.level = Math.min(1, Math.max(0, Math.round(level * 100) / 100));
  const change = { level: sys.level };
  if (sys.muted && sys.level > 0) {
    sys.muted = false;
    change.muted = false;
  }
  showVolume();
  sendVolume(change);
}

const stepVolume = (dir) => setVolume(Math.round((sys.level + dir * 0.05) * 20) / 20);

function toggleMute() {
  sys.muted = !sys.muted;
  showVolume();
  sendVolume({ muted: sys.muted });
}

showVolume();
const range = $('volume');
range.addEventListener('pointerdown', () => (dragging = true));
window.addEventListener('pointerup', () => (dragging = false));
range.addEventListener('input', (e) => setVolume(Number(e.target.value) / 100));
/** El volumen también se cambia desde fuera: se consulta mientras la isla se ve, no con ella oculta. */
let volumeTimer = null;
function watchVolume(on) {
  if (on && !volumeTimer) {
    refreshVolume();
    volumeTimer = setInterval(refreshVolume, 700);
  } else if (!on && volumeTimer) {
    clearInterval(volumeTimer);
    volumeTimer = null;
  }
}

// ----------------------------------------------------------------- ajustes

/** Abre los ajustes en la isla (desde ⚙ o desde «Ajustes…» de la bandeja). */
function openSettings() {
  if (mode === 'settings') return;
  prevMode = mode;
  clearTimeout(hideTimer);
  showRow(null);
  mode = 'settings';
  layout();
  // Al cargar aparecen los mensajes (key, voces): se vuelve a medir.
  Settings.load().then(refit);
}

/** Vuelve a la forma de antes (sin guardar); si la isla estaba oculta, se oculta. */
function closeSettings() {
  if (mode !== 'settings') return;
  if (prevMode === 'hidden') close();
  else setMode(prevMode);
}

/** Velocidad del menú «1×» del panel; si no es una de la lista, se agrega. */
function showRate(rate) {
  const value = String(rate);
  const sel = $('rate');
  if (![...sel.options].some((o) => o.value === value)) sel.add(new Option(`${value}×`, value));
  sel.value = value;
}

function close() {
  clearTimeout(hideTimer);
  mode = 'hidden';
  layout();
  invoke('reader_close');
}

// ------------------------------------------- títulos: panel y píldora

/** Actualiza el título del panel y el texto de la píldora con lo que suena. */
function showNow() {
  const math = now && now.s.kind === 'math' ? now.s : null;
  const reading = status === 'reading' || status === 'paused';
  const piece = math ? math.pieces[math.piece] || math.spoken : '';

  $('title').textContent = reading && piece ? piece : STATUS[status] || status;
  // El detalle de un error ya va en el aviso, debajo.
  $('sub').textContent = [reading && math ? 'Leyendo fórmula' : '', langLabel, status === 'error' ? '' : detail]
    .filter(Boolean)
    .join(' · ');

  const text = $('pill-text');
  if (folded && reading && now) {
    if (math) text.textContent = piece || STATUS[status];
    else text.replaceChildren(...snippet(now.s, now.word));
  } else {
    text.textContent = STATUS[status] || status;
  }
}

/** «…qué tan **parecidos** son dos…»: la palabra que suena con unas cuantas alrededor. */
function snippet(s, word) {
  const words = s.words.map((w) => w.textContent);
  if (word == null || !words.length) return [words.slice(0, 8).join(' ')];
  const a = Math.max(0, word - 3);
  const b = Math.min(words.length, word + 5);
  const b0 = document.createElement('b');
  b0.textContent = words[word];
  const before = words.slice(a, word).join(' ');
  const after = words.slice(word + 1, b).join(' ');
  return [
    `${a > 0 ? '…' : ''}${before}${before ? ' ' : ''}`,
    b0,
    `${after ? ' ' : ''}${after}${b < words.length ? '…' : ''}`,
  ];
}

// ------------------------------------------------------------------ texto

function block(tag, cls) {
  content.querySelector('.skeleton, .placeholder')?.remove();
  const el = document.createElement(tag);
  if (cls) el.className = cls;
  content.appendChild(el);
  return el;
}

function wordsInto(el, seg) {
  seg.words.forEach((w, i) => {
    if (i) el.appendChild(document.createTextNode(' '));
    const span = document.createElement('span');
    span.className = 'w';
    span.textContent = w;
    span.dataset.seg = seg.id;
    span.dataset.word = i;
    el.appendChild(span);
  });
}

function mathInto(el, tex, display) {
  try {
    katex.render(tex, el, { displayMode: display, throwOnError: false });
  } catch {
    el.textContent = tex;
  }
  el.classList.add('m');
}

function render(seg) {
  let el;
  if (seg.kind === 'heading') {
    el = block('h2');
    wordsInto(el, seg);
    paragraph = null;
  } else if (seg.kind === 'math' && seg.block) {
    el = block('div', 'math-block');
    mathInto(el, seg.display, true);
    paragraph = null;
  } else {
    if (!paragraph || seg.para) paragraph = block('p');
    else paragraph.appendChild(document.createTextNode(' '));
    el = document.createElement('span');
    if (seg.kind === 'math') mathInto(el, seg.display, false);
    else wordsInto(el, seg);
    paragraph.appendChild(el);
  }
  el.dataset.seg = seg.id;
  segs.set(seg.id, {
    el,
    kind: seg.kind,
    words: [...el.querySelectorAll('.w')],
    display: seg.display,
    block: seg.block,
    para: seg.para,
    spoken: '',
    pieces: [],
    /** por frase: 'part' (tiene fragmento), 'link' («entre», «por») o 'lost' (no se pudo marcar) */
    kinds: [],
    /** frase → elemento `[data-part]` de la fórmula marcada */
    parts: new Map(),
    piece: null,
  });
  order.push(seg.id);
}

/**
 * Vuelve a dibujar la fórmula con cada fragmento envuelto en `\htmlData{part=i}`.
 * Si KaTeX rechaza una marca se quita sólo esa y se reintenta, para no perder las demás;
 * si aun así falla se queda el dibujo original (y se resalta la fórmula completa).
 */
function markParts(s, annotated) {
  const holder = document.createElement('span');
  const log = (msg) => invoke('ui_log', { msg: `lector: ${msg}` }).catch(() => {});
  let dropped = 0;
  for (;;) {
    try {
      katex.render(annotated, holder, {
        displayMode: s.block,
        throwOnError: true,
        trust: (ctx) => ctx.command === '\\htmlData',
        strict: 'ignore',
      });
      break;
    } catch (e) {
      const next = dropped < 30 ? dropMark(annotated, e.position) : null;
      if (next == null) return log(`no se pudo marcar la fórmula (${e.message})`);
      annotated = next;
      dropped++;
    }
  }
  if (dropped) log(`se quitaron ${dropped} marcas que KaTeX rechazó`);
  if (currentPart && s.el.contains(currentPart)) currentPart = null;
  s.el.replaceChildren(...holder.childNodes);
  s.parts = new Map([...s.el.querySelectorAll('[data-part]')].map((el) => [Number(el.dataset.part), el]));
}

/**
 * Quita la marca `\htmlData{part=N}{…}` donde KaTeX encontró el error (la última que empieza
 * antes de `pos`; sin posición, la última) y deja su contenido. `null` si no queda ninguna.
 */
function dropMark(tex, pos) {
  let mark = null;
  for (const m of tex.matchAll(/\\htmlData\{part=\d+\}\{/g)) {
    if (pos == null || m.index <= pos) mark = m;
  }
  if (!mark) return null;
  const open = mark.index + mark[0].length;
  let depth = 1;
  let i = open;
  for (; i < tex.length && depth; i++) {
    if (tex[i] === '\\') i++;
    else if (tex[i] === '{') depth++;
    else if (tex[i] === '}') depth--;
  }
  if (depth) return null;
  return tex.slice(0, mark.index) + tex.slice(open, i - 1) + tex.slice(i);
}

function highlight(segId, word) {
  const s = segs.get(segId);
  if (!s) return;
  if (s.kind === 'math') return highlightMath(s, word);
  now = { s, word };
  const target = word == null ? s.el : s.words[word] || s.el;
  if (target !== current) {
    current?.classList.remove('hl');
    currentPart?.classList.remove('hlp');
    currentPart = null;
    target.classList.add('hl');
    current = target;
    ensureVisible(target);
  }
  showNow();
}

/** La fórmula completa lleva contorno y el fragmento de la frase que suena, fondo amarillo. */
function highlightMath(s, piece) {
  now = { s };
  if (current !== s.el) {
    current?.classList.remove('hl');
    currentPart?.classList.remove('hlp');
    currentPart = null;
    s.el.classList.add('hl');
    current = s.el;
    ensureVisible(s.el);
  }
  if (piece != null) {
    s.piece = piece;
    const part = s.parts.get(piece);
    if (part && part !== currentPart) {
      currentPart?.classList.remove('hlp');
      part.classList.add('hlp');
      currentPart = part;
    } else if (!part && s.kinds[piece] !== 'link') {
      // Sin fragmento marcado: mejor sólo el contorno que una parte equivocada.
      // Las palabras de enlace («entre», «por») sí dejan el fragmento anterior.
      currentPart?.classList.remove('hlp');
      currentPart = null;
    }
  }
  showNow();
}

function ensureVisible(el) {
  if (mode !== 'panel') return;
  const r = el.getBoundingClientRect();
  const c = scroller.getBoundingClientRect();
  if (r.top < c.top + 8 || r.bottom > c.bottom - 8) {
    el.scrollIntoView({ block: 'center', behavior: 'smooth' });
  }
}

/** Texto plano con las fórmulas en LaTeX, para copiar. */
function plainText() {
  let out = '';
  for (const id of order) {
    const s = segs.get(id);
    if (s.kind === 'heading') out += `\n\n${s.display}\n\n`;
    else if (s.kind === 'math' && s.block) out += `\n\n$$${s.display}$$\n\n`;
    else {
      if (s.para) out += '\n\n';
      else if (out && !out.endsWith('\n')) out += ' ';
      out += s.kind === 'math' ? `$${s.display}$` : s.display;
    }
  }
  return out.replace(/\n{3,}/g, '\n\n').trim();
}

// ----------------------------------------------------------------- controles

$('play').onclick = () => invoke('player_toggle');
$('pill-play').onclick = (e) => {
  e.stopPropagation();
  invoke('player_toggle');
};
$('stop').onclick = () => invoke('player_stop');
$('prev').onclick = () => invoke('player_seek', { delta: -1 });
$('next').onclick = () => invoke('player_seek', { delta: 1 });
$('back2').onclick = () => invoke('player_seek_words', { delta: -2 });
$('fwd2').onclick = () => invoke('player_seek_words', { delta: 2 });
$('repeat').onclick = () => invoke('player_seek', { delta: 0 });
$('rate').onchange = (e) => invoke('set_rate', { rate: parseFloat(e.target.value) });
$('copy').onclick = async () => {
  try {
    await navigator.clipboard.writeText(plainText());
    handlers.notice({ msg: 'Texto copiado al portapapeles.' });
    setTimeout(() => (notice.hidden = true), 1500);
  } catch (e) {
    handlers.notice({ msg: `No se pudo copiar: ${e}` });
  }
};
$('close').onclick = close;
$('translate-open').onclick = () => invoke('translate_last');
$('tr-offer-btn').onclick = () => invoke('translate_last');
$('prefs-open').onclick = openSettings;
listen('reader:settings', openSettings);
$('size').onclick = () => toggleRow('size');
$('vol').onclick = () => toggleRow('vol');
$('vol-down').onclick = () => stepVolume(-1);
$('vol-up').onclick = () => stepVolume(1);
$('size-down').onclick = () => stepScale(-1);
$('size-up').onclick = () => stepScale(1);
$('fold').onclick = () => {
  showRow(null);
  folded = true;
  setMode('pill');
};
// Plegada, un clic en la píldora (o en la flecha) vuelve a abrir el texto.
pill.onclick = () => {
  if (mode !== 'pill' || !folded) return;
  folded = false;
  setMode('panel');
  current && ensureVisible(current);
};

// Clic en una palabra (o en una parte de una fórmula): leer desde ahí.
content.addEventListener('click', (e) => {
  const el = e.target.closest('[data-seg]');
  if (!el) return;
  const word = e.target.closest('.w');
  const part = e.target.closest('[data-part]');
  let index = null;
  if (word) index = Number(word.dataset.word);
  else if (part && el.contains(part)) index = Number(part.dataset.part);
  invoke('player_seek_segment', { seg: Number(el.dataset.seg), word: index });
});

window.addEventListener('keydown', (e) => {
  // En los ajustes se escribe: las teclas del lector no aplican, sólo Esc (cerrar sin guardar).
  if (mode === 'settings') {
    if (e.key === 'Escape') {
      e.preventDefault();
      closeSettings();
    }
    return;
  }
  // Ctrl + / Ctrl − / Ctrl 0 (⌘ en Mac): tamaño de la isla, como el zoom de un navegador.
  if ((e.ctrlKey || e.metaKey) && !e.altKey) {
    const dir = { '+': 1, '=': 1, '-': -1, _: -1 }[e.key];
    if (dir || e.key === '0') {
      e.preventDefault();
      if (dir) stepScale(dir);
      else applyScale(1, true);
      return;
    }
  }
  if (e.target.tagName === 'SELECT') return;
  // En la barra de volumen las flechas la mueven (lo hace el navegador).
  if (e.target.id === 'volume' && /^(Arrow|Home|End|Page)/.test(e.key)) return;
  if (e.key === ' ') {
    e.preventDefault();
    invoke('player_toggle');
  } else if (e.key === 'Escape') {
    // Primero cierra la regla de tamaño o de volumen, si hay una abierta.
    if (!sizer.hidden || !volumer.hidden) showRow(null);
    else close();
  } else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
    e.preventDefault();
    stepVolume(e.key === 'ArrowUp' ? 1 : -1);
  } else if (e.key === 'm' || e.key === 'M') {
    toggleMute();
  } else if (e.key === 'ArrowLeft') {
    // ← / → saltan 2 palabras; con Ctrl (o ⌘ en Mac), una oración.
    if (e.ctrlKey || e.metaKey) invoke('player_seek', { delta: -1 });
    else invoke('player_seek_words', { delta: -2 });
  } else if (e.key === 'ArrowRight') {
    if (e.ctrlKey || e.metaKey) invoke('player_seek', { delta: 1 });
    else invoke('player_seek_words', { delta: 2 });
  } else if (e.key === 'r' || e.key === 'R') {
    invoke('player_seek', { delta: 0 });
  }
});

// La píldora se mide con el texto: si la letra carga después, se vuelve a medir.
document.fonts.addEventListener('loadingdone', () => layout());

/** La isla sale del notch (`n` = `{ w, h }`) o flota bajo la barra de menús (`null`). */
function applyNotch(n) {
  notch = n && n.w > 0 && n.h > 0 ? n : null;
  document.body.classList.toggle('notch', !!notch);
  if (notch) {
    document.body.style.setProperty('--notch-w', `${notch.w}px`);
    document.body.style.setProperty('--notch-h', `${notch.h}px`);
  }
  layout();
}
listen('island:notch', ({ payload }) => applyNotch(payload));
invoke('island_notch').then(applyNotch).catch(() => {});

// Recién mostrada, la isla crece desde el notch en vez de aparecer de golpe.
listen('island:shown', () => {
  if (!notch || mode === 'hidden') return;
  const { width, height } = island.style;
  island.style.transition = 'none';
  island.style.width = `${notch.w}px`;
  island.style.height = `${notch.h}px`;
  void island.offsetWidth;
  island.style.transition = '';
  island.style.width = width;
  island.style.height = height;
});

// Cambiado desde Ajustes (o guardado aquí mismo, que no cambia nada).
listen('ui:scale', ({ payload }) => applyScale(payload, false));

invoke('get_config').then((cfg) => {
  applyScale(cfg.ui?.scale ?? 1, false);
  refreshVolume();
  showRate(cfg.tts.rate);
  const placeholder = document.querySelector('.placeholder');
  if (placeholder) {
    placeholder.textContent = `Pulsa ${keyLabel(cfg.hotkey)} y selecciona una zona de la pantalla para escucharla.`;
  }
});
