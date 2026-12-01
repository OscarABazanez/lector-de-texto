// Tarjeta de «Traducir en su lugar»: la captura de la zona y, encima, cada párrafo traducido en
// las mismas líneas (giradas como el original), sobre un parche del color del fondo.

const { invoke, convertFileSrc } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const card = $('card');
const body = document.body;

/** Último evento aplicado (llegan en vivo y también en el saludo: se ignoran repetidos). */
let applied = 0;
let blocks = [];
let erase = [];
let width = 1;
/** id de bloque → traducción */
const tr = new Map();
let stage = 'ocr';
let target = 'es';
/** px de la captura → px CSS */
let s = 1;
let copiedTimer = null;
/** Último detalle del estado (un error no se pierde al volver a mostrar el estado). */
let lastDetail = '';
/** Se dibujó al menos un párrafo traducido. */
let drewAny = false;
/** Hasta tener la geometría de la tarjeta, los eventos esperan aquí. */
let ready = false;
const queue = [];

const MIN_FONT = 8;

// ------------------------------------------------------------------ medidas

const ctx = document.createElement('canvas').getContext('2d');
const FONT = (fs) => `500 ${fs}px Inter, "Segoe UI", sans-serif`;
function measure(text, fs) {
  ctx.font = FONT(fs);
  return ctx.measureText(text).width;
}

/**
 * Reparte la traducción en las líneas del bloque con la letra más grande que quepa (como hace
 * Google con las imágenes). Devuelve `{ fs, lines }`.
 */
function fit(block, text) {
  const isCjk = /[぀-ヿ㐀-鿿]/.test(text) && !/\s/.test(text.trim());
  const words = isCjk ? [...text] : text.split(/\s+/).filter(Boolean);
  const sep = isCjk ? '' : ' ';
  const widths = block.lines.map((l) => Math.max(4, l.w * s - 8));
  const maxFs = Math.max(MIN_FONT, Math.min(...block.lines.map((l) => l.h * s * 0.56)), MIN_FONT);
  let lines = [];
  let used = 0;
  let fs = Math.min(maxFs, 40);
  for (; fs >= MIN_FONT; fs -= 0.5) {
    lines = [];
    used = 0;
    for (const lim of widths) {
      let line = '';
      while (used < words.length) {
        const next = line ? line + sep + words[used] : words[used];
        // Una palabra más ancha que la línea entra sola (recortada) con la letra mínima.
        if (measure(next, fs) <= lim || (!line && fs - 0.5 < MIN_FONT)) {
          line = next;
          used++;
        } else break;
      }
      lines.push(line);
    }
    if (used >= words.length) return { fs, lines };
  }
  // Ni con la letra mínima: lo que sobra va al final de la última línea (se corta).
  lines[lines.length - 1] = [lines[lines.length - 1], ...words.slice(used)].filter(Boolean).join(sep);
  return { fs: MIN_FONT, lines };
}

// ------------------------------------------------------------------- dibujo

function place(el, l, grow = 0) {
  const w = l.w * s + 4;
  const h = l.h * s * (1 + grow);
  Object.assign(el.style, {
    left: `${l.cx * s - w / 2}px`,
    top: `${l.cy * s - h / 2}px`,
    width: `${w}px`,
    height: `${h}px`,
    transform: `rotate(${l.angle}deg)`,
  });
}

function patch(l) {
  const el = document.createElement('div');
  el.className = 'patch';
  // Un poco más alto que la línea: cubre acentos y furigana que el detector no incluyó.
  place(el, l, 0.18);
  el.style.background = `linear-gradient(90deg, ${l.bg[0]}, ${l.bg[1]})`;
  return el;
}

/** Normaliza para comparar con el original (si ya estaba en el idioma, no se toca). */
const norm = (t) => t.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, '');

function draw() {
  const patches = $('patches');
  const lines = $('lines');
  const boxes = $('boxes');
  patches.replaceChildren();
  lines.replaceChildren();
  boxes.replaceChildren();
  $('erase').replaceChildren();
  let any = false;
  for (const b of blocks) {
    const text = tr.get(b.id);
    if (text === undefined) {
      if (stage === 'translating') {
        for (const l of b.lines) {
          const el = document.createElement('div');
          el.className = 'box';
          place(el, l);
          boxes.append(el);
        }
      }
      continue;
    }
    if (norm(text) === norm(b.source)) continue;
    any = true;
    const { fs, lines: out } = fit(b, text);
    b.lines.forEach((l, i) => {
      patches.append(patch(l));
      const el = document.createElement('div');
      el.className = 'line';
      el.dataset.block = b.id;
      el.dataset.line = i;
      place(el, l);
      el.style.color = l.ink;
      el.style.fontSize = `${fs}px`;
      el.textContent = out[i] || '';
      lines.append(el);
    });
  }
  if (any) for (const l of erase) $('erase').append(patch(l));
  body.classList.toggle('has-tr', any);
  drewAny = any;
}

// ------------------------------------------------------------------- estado

const MB = (b) => (b / 1048576).toFixed(0);

const TARGET_NAME = { es: 'español', en: 'inglés' };

function showStatus(detail = lastDetail) {
  lastDetail = detail || '';
  body.dataset.stage = stage;
  const done = blocks.filter((b) => tr.has(b.id)).length;
  const text = {
    download: 'Descargando el OCR (sólo la primera vez)…',
    ocr: 'Reconociendo el texto…',
    translating: blocks.length > 1 ? `Traduciendo ${Math.min(done + 1, blocks.length)} de ${blocks.length}…` : 'Traduciendo…',
    // Si todo volvió igual, el texto ya estaba en el idioma de destino.
    done: drewAny || !blocks.length ? 'Traducido' : `Ya estaba en ${TARGET_NAME[target] || target}`,
    empty: detail || 'No encontré texto en la zona',
    offline: detail || 'Sin internet: no se pudo traducir',
    error: detail || 'No se pudo traducir',
  }[stage];
  $('status-text').textContent = text;
  $('status-text').title = detail || '';
}

const handlers = {
  status({ stage: st, detail }) {
    stage = st;
    draw();
    showStatus(detail);
  },
  download({ done, total }) {
    $('status-text').textContent = `Descargando el OCR · ${MB(done)} de ${MB(total)} MB`;
    $('bar').firstElementChild.style.width = `${Math.round((done / Math.max(1, total)) * 100)}%`;
  },
  layout(ev) {
    blocks = ev.blocks;
    erase = ev.erase;
    width = Math.max(1, ev.width);
    s = card.clientWidth / width;
    draw();
  },
  block({ id, text }) {
    tr.set(id, text);
    draw();
    showStatus();
  },
};

function apply(seq, ev) {
  if (seq <= applied) return;
  applied = seq;
  handlers[ev.type]?.(ev);
}

// -------------------------------------------------------------- controles

function setMode(original) {
  body.classList.toggle('original', original);
  $('b-tr').setAttribute('aria-pressed', String(!original));
  $('b-or').setAttribute('aria-pressed', String(original));
}

function translatedText() {
  return blocks.map((b) => tr.get(b.id) ?? b.source).join('\n\n');
}

$('b-tr').onclick = () => setMode(false);
$('b-or').onclick = () => setMode(true);
$('b-close').onclick = () => invoke('translate_close');
$('b-copy').onclick = async () => {
  try {
    await navigator.clipboard.writeText(translatedText());
    $('status-text').textContent = 'Copiado';
  } catch (e) {
    $('status-text').textContent = `No se pudo copiar: ${e}`;
  }
  clearTimeout(copiedTimer);
  copiedTimer = setTimeout(() => showStatus(), 1500);
};
// Leer: la isla lee la traducción con la voz del sistema o de Edge.
$('b-read').onclick = () => {
  setMode(false);
  invoke('translate_read', { text: translatedText() });
};

// Mantener pulsado sobre la tarjeta muestra el original.
card.addEventListener('mousedown', (e) => {
  if (e.button === 0) body.classList.add('peek');
});
for (const ev of ['mouseup', 'mouseleave', 'blur']) {
  (ev === 'blur' ? window : card).addEventListener(ev, () => body.classList.remove('peek'));
}
window.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') invoke('translate_close');
  else if (e.key === 'o' || e.key === 'O') setMode(!body.classList.contains('original'));
});
window.addEventListener('contextmenu', (e) => e.preventDefault());

// ------------------------------------------------------------------ inicio

function setup(hello) {
  const dpr = window.devicePixelRatio || 1;
  const [x, y, w, h] = hello.card.map((v) => v / dpr);
  Object.assign(card.style, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px` });
  $('shot').src = convertFileSrc(`t${hello.id}`, 'shot');
  target = hello.target;
  $('target').textContent = `→ ${target.toUpperCase()}`;
  const wrap = $('pillwrap');
  const pillH = 46;
  const gap = 10;
  const top = { below: y + h + gap, above: y - pillH - gap, inside: y + h - pillH - gap }[hello.pill];
  Object.assign(wrap.style, { left: '0px', right: '0px', top: `${Math.max(0, top)}px` });
}

(async () => {
  await listen('translate:event', ({ payload }) => (ready ? apply(payload[0], payload[1]) : queue.push(payload)));
  await document.fonts.load(FONT(16)).catch(() => {});
  const hello = await invoke('translate_hello');
  if (!hello) return invoke('translate_close');
  setup(hello);
  ready = true;
  for (const [seq, ev] of [...hello.events, ...queue]) apply(seq, ev);
  showStatus();
})();
