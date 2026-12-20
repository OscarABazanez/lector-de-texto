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
  }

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
  window.__TAURI__.event.listen('models:progress', ({ payload: [done, total] }) => {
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
      showOcr(await invoke('translate_models'));
      showKeyStatus(await invoke('api_key_status'));
      await showVoices();
    } catch (e) {
      setMsg($('s-msg'), String(e), false);
    }
  }

  // El notch sólo existe en las Mac.
  $('s-notch_item').hidden = !IS_MAC;

  // Captura del atajo: clic en el campo y pulsar la combinación (Esc o Tab cancelan).
  const WAITING = 'Pulsa el atajo…';
  for (const hotkey of [$('s-hotkey'), $('s-tr_hotkey')]) captureHotkey(hotkey);
  function captureHotkey(hotkey) {
    let before = '';
    hotkey.addEventListener('focus', () => {
      before = hotkey.dataset.value;
      hotkey.classList.add('capturing');
      hotkey.value = WAITING;
    });
    hotkey.addEventListener('blur', () => {
      hotkey.classList.remove('capturing');
      if (hotkey.value === WAITING) setHotkey(hotkey, before);
    });
    hotkey.addEventListener('keydown', (e) => {
      e.stopPropagation();
      if (e.key === 'Tab') return hotkey.blur();
      e.preventDefault();
      if (e.key === 'Escape') return hotkey.blur();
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
