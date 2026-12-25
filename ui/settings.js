// Ajustes dentro de la isla: es la vista `settings` de reader.js, con la que comparte `$`,
// `invoke`, `closeSettings` y `showRate`.

const Settings = (() => {
  let cfg = null;
  /** motor → lista de voces (se piden una sola vez) */
  const voiceCache = {};

  const engine = () => document.querySelector('input[name=s-engine]:checked')?.value || 'system';
  const lang = () => document.querySelector('input[name=s-lang]:checked')?.value || 'es';
  const trTarget = () => document.querySelector('input[name=s-tr_target]:checked')?.value || 'es';
  const check = (name, value) => {
    const radio = document.querySelector(`input[name=${name}][value="${value}"]`);
    if (radio) radio.checked = true;
  };

  /** El campo muestra el atajo a la manera del sistema y guarda el valor de config.toml aparte. */
  function setHotkey(el, accel) {
    el.dataset.value = accel;
    el.value = keyLabel(accel);
  }

  /** Texto de estado: verde si `ok`, rojo si `ok === false`, gris si no se indica. */
  function setMsg(el, text, ok) {
    el.textContent = text;
    el.classList.toggle('ok', ok === true);
    el.classList.toggle('err', ok === false);
  }

  async function voices(eng) {
    if (!voiceCache[eng]) voiceCache[eng] = invoke('list_voices', { engine: eng });
    try {
      return await voiceCache[eng];
    } catch (e) {
      delete voiceCache[eng];
      throw e;
    }
  }

  function fill(select, list, prefix, selected, withDefault) {
    select.innerHTML = '';
    // Vacío = la voz que el sistema tenga configurada para ese idioma.
    if (withDefault) select.add(new Option('Predeterminada del sistema', ''));
    const matching = list.filter((v) => v.locale.toLowerCase().startsWith(prefix));
    for (const v of matching.length ? matching : list) select.add(new Option(`${v.name} (${v.locale})`, v.id));
    if (selected && ![...select.options].some((o) => o.value === selected)) {
      select.add(new Option(`${selected} (no instalada)`, selected), 0);
    }
    select.value = selected;
  }

  async function showVoices() {
    const eng = engine();
    setMsg($('s-voice_msg'), eng === 'edge' ? 'Cargando voces de Edge…' : '');
    try {
      const list = await voices(eng);
      fill($('s-voice_es'), list, 'es', cfg.tts[`${eng}_es`], eng === 'system');
      fill($('s-voice_en'), list, 'en', cfg.tts[`${eng}_en`], eng === 'system');
      setMsg($('s-voice_msg'), eng === 'edge' ? 'Las voces de Edge necesitan internet.' : '');
    } catch (e) {
      setMsg($('s-voice_msg'), `No se pudieron cargar las voces: ${e}`, false);
    }
  }

  /** Guarda en `cfg` lo que muestra el formulario. */
  function collect() {
    const eng = engine();
    cfg.hotkey = $('s-hotkey').dataset.value;
    cfg.llm.model = $('s-model').value.trim();
    cfg.llm.precise_mode = $('s-precise').checked;
    cfg.llm.adaptive = $('s-adaptive').checked;
    cfg.tts.engine = eng;
    // En las voces del sistema el valor vacío es válido (la predeterminada).
    if ($('s-voice_es').value || eng === 'system') cfg.tts[`${eng}_es`] = $('s-voice_es').value;
    if ($('s-voice_en').value || eng === 'system') cfg.tts[`${eng}_en`] = $('s-voice_en').value;
    cfg.tts.rate = parseFloat($('s-rate').value);
    cfg.ui.default_language = lang();
    cfg.ui.math_parts = $('s-math_parts').checked;
    cfg.ui.scale = parseFloat($('s-scale').value);
    cfg.ui.notch = document.querySelector('input[name=s-notch]:checked')?.value !== 'bar';
    cfg.translate.hotkey = $('s-tr_hotkey').dataset.value;
    cfg.translate.target = trTarget();
    cfg.translate.free_memory = $('s-tr_free').checked;
    cfg.switcher.enabled = $('s-sw_on').checked;
    cfg.switcher.hotkey = $('s-sw_hotkey').dataset.value;
    cfg.switcher.take_over = takeOver;
    cfg.switcher.tabs = parseInt($('s-sw_tabs').value, 10);
    cfg.switcher.scale = parseFloat($('s-sw_scale').value);
  }

  // ------------------------------------------------------- choques de atajos

  const SW_DEFAULT = 'Alt+Tab';
  const CMD_TAB = 'Super+Tab';
  /** El cambiador se queda con su atajo aunque sea de macOS. */
  let takeOver = false;

  /** Los campos de atajo: qué función son, y cuál es su valor de fábrica. */
  const HOTKEYS = {
    's-hotkey': { field: 'read', factory: 'Ctrl+Alt+L' },
    's-tr_hotkey': { field: 'translate', factory: 'Ctrl+Alt+T' },
    's-sw_hotkey': { field: 'switcher', factory: SW_DEFAULT },
  };

  /** Aviso bajo el campo: por qué no conviene el atajo y qué se puede hacer. */
  function showClash(input, text, actions = []) {
    const box = $(`${input.id}_clash`);
    box.hidden = !text;
    box.replaceChildren();
    if (!text) return;
    const p = document.createElement('p');
    p.textContent = text;
    box.append(p);
    for (const [label, run] of actions) {
      const b = document.createElement('button');
      b.className = 'pbtn';
      b.textContent = label;
      b.onclick = run;
      box.append(b);
    }
  }

  /** Revisa los tres atajos: cambiar uno puede arreglar o crear un choque en otro. */
  async function checkHotkeys() {
    if (!cfg) return;
    collect();
    for (const [id, { field, factory }] of Object.entries(HOTKEYS)) {
      const input = $(id);
      const mine = field === 'switcher';
      if (mine && (!IS_MAC || !cfg.switcher.enabled)) {
        showClash(input, '');
        continue;
      }
      const c = await invoke('hotkey_check', { field, accel: input.dataset.value, cfg });
      if (!c) {
        if (mine) takeOver = false;
        showClash(input, '');
        continue;
      }
      if (c.can_take && takeOver) {
        showClash(input, '');
        continue;
      }
      const actions = [];
      if (c.can_take) {
        actions.push(['Usarlo en Lector', () => {
          takeOver = true;
          refreshSwitcher();
        }]);
      }
      if (input.dataset.value !== factory) {
        actions.push([`Volver a ${keyLabel(factory)}`, () => {
          setHotkey(input, factory);
          refreshSwitcher();
        }]);
      }
      if (c.kind === 'system') actions.push(['Atajos de macOS…', () => invoke('open_keyboard_settings')]);
      showClash(input, c.text, actions);
    }
  }

  function refreshSwitcher() {
    const cmd = $('s-sw_hotkey').dataset.value === CMD_TAB && takeOver;
    $('s-sw_cmd').checked = cmd;
    $('s-sw_hotkey').disabled = !$('s-sw_on').checked;
    $('s-sw_cmd').disabled = !$('s-sw_on').checked;
    checkHotkeys().catch((e) => setMsg($('s-msg'), String(e), false));
    showPermission();
  }

  async function showPermission(ask = false) {
    if (!IS_MAC) return;
    const ok = await invoke('accessibility', { ask });
    $('s-sw_ax_btn').hidden = ok;
    setMsg($('s-sw_ax_msg'), ok ? 'Permitido' : takeOver
      ? 'Hace falta para usar un atajo de macOS y para ir a una ventana concreta'
      : 'Hace falta para ir a una ventana concreta; sin él sólo se abre la app', ok || undefined);
  }

  // Windows ya tiene su propio Alt+Tab.
  $('s-sw').hidden = !IS_MAC;
  $('s-sw_on').onchange = refreshSwitcher;
  $('s-sw_ax_btn').onclick = () => showPermission(true);
  // El permiso se da en Ajustes del Sistema: al volver se revisa otra vez.
  window.addEventListener('focus', () => cfg && showPermission());
  // ⌘⇥ no se puede grabar en el campo sin permiso (macOS cambia de app): por eso tiene interruptor.
  $('s-sw_cmd').onchange = (e) => {
    takeOver = e.target.checked;
    setHotkey($('s-sw_hotkey'), takeOver ? CMD_TAB : SW_DEFAULT);
    refreshSwitcher();
  };

  // ------------------------------------------------ OCR de «Traducir en su lugar»

  const MB = (b) => `${Math.round(b / 1048576)} MB`;
  let ocr = null;

  function showOcr(st) {
    ocr = st;
    const btn = $('s-ocr_btn');
    // El OCR del sistema (Vision en macOS) no se descarga ni ocupa memoria de Lector.
    $('s-tr_free').closest('.item').style.display = st.native ? 'none' : '';
    if (!st.supported || st.native) {
      $('s-ocr_status').textContent = st.supported
        ? 'OCR de macOS · viene con el sistema, sin descargas · japonés, chino, coreano y 30 idiomas más'
        : 'No está disponible en este sistema';
      btn.hidden = true;
      return;
    }
    btn.hidden = false;
    btn.disabled = false;
    $('s-ocr_status').textContent = st.installed
      ? `PaddleOCR v6 · instalado · ${MB(st.size)}`
      : `PaddleOCR v6 · ${MB(st.size)} · se descarga la primera vez que traduces`;
    btn.textContent = st.installed ? 'Quitar' : 'Descargar';
  }

  $('s-ocr_btn').onclick = async () => {
    if (!ocr) return;
    const btn = $('s-ocr_btn');
    btn.disabled = true;
    try {
      if (ocr.installed) {
        showOcr(await invoke('translate_models_remove'));
        setMsg($('s-ocr_msg'), 'Modelos borrados. Se descargarán otra vez al traducir.');
      } else {
        setMsg($('s-ocr_msg'), 'Descargando…');
        showOcr(await invoke('translate_models_download'));
        setMsg($('s-ocr_msg'), 'Listo: el OCR quedó instalado.', true);
      }
    } catch (e) {
      btn.disabled = false;
      setMsg($('s-ocr_msg'), String(e), false);
    }
  };
  listen('models:progress', ({ payload: [done, total] }) => {
    setMsg($('s-ocr_msg'), `Descargando el OCR · ${MB(done)} de ${MB(total)}`);
  });

  /** Elige `v` en el menú; un valor editado a mano en config.toml se agrega a la lista. */
  function selectValue(sel, v, label) {
    const value = String(v);
    if (![...sel.options].some((o) => o.value === value)) sel.add(new Option(label, value));
    sel.value = value;
  }

  /** Lee la configuración cada vez que se abren: la isla pudo cambiar la velocidad o el tamaño. */
  async function load() {
    for (const id of ['s-msg', 's-llm_msg', 's-voice_msg', 's-ocr_msg']) setMsg($(id), '');
    $('s-api_key').value = '';
    $('p-scroller').scrollTop = 0;
    try {
      cfg = await invoke('get_config');
      setHotkey($('s-hotkey'), cfg.hotkey);
      $('s-model').value = cfg.llm.model;
      $('s-precise').checked = cfg.llm.precise_mode;
      $('s-adaptive').checked = cfg.llm.adaptive;
      check('s-engine', cfg.tts.engine);
      selectValue($('s-rate'), cfg.tts.rate, `${cfg.tts.rate}×`);
      check('s-lang', cfg.ui.default_language);
      $('s-math_parts').checked = cfg.ui.math_parts;
      selectValue($('s-scale'), cfg.ui.scale, `${Math.round(cfg.ui.scale * 100)} %`);
      check('s-notch', cfg.ui.notch === false ? 'bar' : 'notch');
      setHotkey($('s-tr_hotkey'), cfg.translate.hotkey);
      check('s-tr_target', cfg.translate.target);
      $('s-tr_free').checked = cfg.translate.free_memory;
      setHotkey($('s-sw_hotkey'), cfg.switcher.hotkey);
      $('s-sw_on').checked = cfg.switcher.enabled;
      takeOver = cfg.switcher.take_over;
      selectValue($('s-sw_tabs'), cfg.switcher.tabs, `${cfg.switcher.tabs} más recientes`);
      selectValue($('s-sw_scale'), cfg.switcher.scale, `${Math.round(cfg.switcher.scale * 100)} %`);
      refreshSwitcher();
      showOcr(await invoke('translate_models'));
      showKeyStatus(await invoke('api_key_status'));
      await showVoices();
    } catch (e) {
      setMsg($('s-msg'), String(e), false);
    }
  }

  // El notch sólo existe en las Mac.
  $('s-notch_item').hidden = !IS_MAC;

  // Captura del atajo: clic en el campo y pulsar la combinación (Esc o Tab solos cancelan).
  const WAITING = 'Pulsa el atajo…';
  for (const id in HOTKEYS) captureHotkey($(id));
  function captureHotkey(hotkey) {
    let before = '';
    hotkey.addEventListener('focus', () => {
      before = hotkey.dataset.value;
      hotkey.classList.add('capturing');
      hotkey.value = WAITING;
      // Los atajos de Lector se sueltan: si no, pulsar uno lo ejecutaría.
      invoke('hotkeys_pause', { on: true });
    });
    hotkey.addEventListener('blur', () => {
      hotkey.classList.remove('capturing');
      invoke('hotkeys_pause', { on: false });
      if (hotkey.value !== WAITING) return refreshSwitcher();
      setHotkey(hotkey, before);
      // Se fue el foco sin que llegara ninguna tecla: macOS se quedó con la combinación.
      if (IS_MAC && !document.hasFocus()) {
        showClash(hotkey, 'Si al pulsar la combinación macOS hizo otra cosa, ese atajo ya es suyo. Elige otro, o apágalo en los atajos de macOS y vuelve a intentarlo.', [
          ['Atajos de macOS…', () => invoke('open_keyboard_settings')],
        ]);
      }
    });
    hotkey.addEventListener('keydown', (e) => {
      e.stopPropagation();
      if (e.key === 'Tab' && !e.altKey && !e.ctrlKey && !e.metaKey) return hotkey.blur();
      e.preventDefault();
      if (e.key === 'Escape' && !e.altKey && !e.ctrlKey && !e.metaKey) return hotkey.blur();
      if (['Control', 'Alt', 'Shift', 'Meta'].includes(e.key)) return;
      const parts = [];
      if (e.ctrlKey) parts.push('Ctrl');
      if (e.altKey) parts.push('Alt');
      if (e.shiftKey) parts.push('Shift');
      if (e.metaKey) parts.push('Super');
      let key = e.code;
      if (key.startsWith('Key')) key = key.slice(3);
      else if (key.startsWith('Digit')) key = key.slice(5);
      if (!parts.length) return setMsg($('s-msg'), IS_MAC ? 'El atajo necesita Control, Opción, Mayúsculas o Comando.' : 'El atajo necesita Ctrl, Alt, Shift o Win.', false);
      setHotkey(hotkey, [...parts, key].join('+'));
      if (hotkey.id === 's-sw_hotkey') takeOver = false;
      setMsg($('s-msg'), '');
      hotkey.blur();
    });
  }

  for (const radio of document.querySelectorAll('input[name=s-engine]')) {
    radio.addEventListener('change', () => {
      collect();
      showVoices();
    });
  }

  /** La key nunca vuelve a la interfaz: sólo si existe, su origen y sus últimos 4 caracteres. */
  function showKeyStatus(st) {
    const from =
      st.source === 'env' ? 'la variable de entorno ANTHROPIC_API_KEY' : 'el almacén de credenciales del sistema';
    if (st.present) setMsg($('s-key_msg'), `Key guardada en ${from} (…${st.hint}).`, true);
    else setMsg($('s-key_msg'), 'Falta la API key: sin ella se usa el OCR del sistema (sin fórmulas).', false);
  }

  async function testLlm() {
    setMsg($('s-llm_msg'), 'Probando…');
    try {
      setMsg($('s-llm_msg'), await invoke('llm_status', { model: $('s-model').value.trim() }), true);
    } catch (e) {
      setMsg($('s-llm_msg'), String(e), false);
    }
  }

  $('s-save_key').onclick = async () => {
    const key = $('s-api_key').value.trim();
    try {
      showKeyStatus(await invoke('set_api_key', { key }));
      $('s-api_key').value = '';
      if (key) testLlm();
    } catch (e) {
      setMsg($('s-key_msg'), String(e), false);
    }
  };
  $('s-test_llm').onclick = testLlm;

  async function testVoice(l) {
    const voice = $(l === 'es' ? 's-voice_es' : 's-voice_en').value;
    setMsg($('s-voice_msg'), 'Generando muestra…');
    try {
      await invoke('test_voice', { engine: engine(), voice, lang: l });
      setMsg($('s-voice_msg'), '');
    } catch (e) {
      setMsg($('s-voice_msg'), String(e), false);
    }
  }
  $('s-test_es').onclick = () => testVoice('es');
  $('s-test_en').onclick = () => testVoice('en');

  // Guardar aplica todo y vuelve a la forma anterior de la isla; si falla, el error se queda aquí.
  $('s-save').onclick = async () => {
    if (!cfg) return;
    collect();
    try {
      await invoke('save_config', { cfg });
      showRate(cfg.tts.rate);
      closeSettings();
    } catch (e) {
      setMsg($('s-msg'), String(e), false);
    }
  };
  $('s-cancel').onclick = () => closeSettings();
  $('p-close').onclick = () => closeSettings();

  window.__TAURI__.app
    ?.getVersion?.()
    .then((v) => ($('p-sub').textContent = `Lector ${v}`))
    .catch(() => {});

  return { load };
})();
