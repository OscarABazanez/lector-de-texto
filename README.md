# Lector

Lector de pantalla para Windows y macOS.

1. Pulsas un atajo (**Ctrl+Alt+L**; en Mac **⌃⌥L**) y seleccionas una zona de la pantalla.
2. Claude Haiku 5.5 (API de Anthropic) transcribe el texto y las fórmulas.
3. La app lo lee en voz alta. Arriba al centro de la pantalla aparece una isla negra, al estilo de la isla dinámica de Apple, que se abre en un panel con el texto y resalta la palabra o la parte de la fórmula que está diciendo. Se puede plegar para seguir trabajando mientras lee.

Con **Ctrl+Alt+T** (**⌃⌥T** en Mac) la zona se **traduce en su lugar**, como Google Traductor con imágenes: la traducción queda encima del texto original, en la misma posición e inclinación, sobre el color del fondo (ver [Traducir en su lugar](#traducir-en-su-lugar)).

Las fórmulas se leen como lo haría un profesor: *"ese sub theta de v sub uno coma v sub dos es igual a v sub uno transpuesta por v sub dos entre la norma dos de v sub uno…"*.

En Mac, **⌥⇥** abre un **cambiador de ventanas** como el Alt+Tab de Windows: cada ventana por separado, con su miniatura (ver [Cambiar de ventana](#cambiar-de-ventana-mac)).

## Descargar

El instalador de Windows de cada versión está en [**Releases**](https://github.com/OscarABazanez/lector-de-texto/releases/latest), con sus novedades y su huella SHA-256. Se instala encima de la versión anterior sin perder los ajustes ni la API key.

## Cómo funciona

```
Atajo → captura del monitor (xcap) → overlay de selección → recorte PNG
  → Etapa 1, Claude Haiku 5.5 con visión y streaming: Markdown + LaTeX
      → parser incremental → segmentos de texto y fórmulas → ventana (KaTeX)
  → detección de idioma es/en
  → Etapa 2, LLM solo texto, en paralelo y con caché: cada fórmula → lectura hablada
  → fragmentos por oración → voz (del sistema o Edge) → audio + marcas por palabra
  → reproductor (rodio) → resaltado sincronizado
```

- La primera oración empieza a sonar mientras el modelo sigue transcribiendo el resto.
- El modo rápido usa `thinking: {type: "disabled"}` con effort `low`: en las pruebas tardó entre 0.6 y 1.2 s al primer token y acertó todos los subíndices. El *modo preciso* usa thinking adaptativo.
- Si no hay internet o la API key falla, se usa el OCR del sistema como respaldo (sin fórmulas): el de Windows o Vision en macOS.
- Costo aproximado: ≈ $0.0003 por lectura ($0.10 / $0.50 por millón de tokens de entrada / salida).
- Si las voces de Edge fallan (no hay internet), se cambia solo a las voces del sistema.

## Requisitos

- Windows 10/11 con WebView2 (ya viene en Windows 11), o macOS 11 o posterior (para traducir japonés o coreano, macOS 13).
- Para compilar: Rust y, en Windows, Visual Studio Build Tools con C++ (toolchain MSVC); en macOS, las herramientas de Xcode (`xcode-select --install`).
- Una API key de Anthropic (console.anthropic.com). Se guarda desde **Ajustes** en el Administrador de credenciales de Windows o en el Llavero de macOS, nunca en `config.toml`. También se acepta la variable de entorno `ANTHROPIC_API_KEY`.
- Las capturas se envían a Anthropic para transcribirlas. Al **traducir en su lugar** no: el texto se reconoce en el equipo y a Anthropic sólo va el texto.
- Para traducir en su lugar en Windows, la primera vez se descargan los modelos de OCR (31 MB) de ModelScope (`modelscope.cn`, el repositorio de RapidOCR); van con el hash fijo y se guardan en `%LOCALAPPDATA%\lector\models`. En macOS no hay descarga: se usa el OCR del sistema (Vision).

## Compilar y ejecutar

```powershell
cd src-tauri
cargo test                      # pruebas unitarias
cargo run                       # la app (queda en la bandeja del sistema)
cargo run --example pipeline -- ..\tests\fixtures\coseno.png          # prueba sin interfaz
cargo run --example pipeline -- --edge ..\tests\fixtures\coseno.png   # con voz de Edge
cargo run --example pipeline -- --text "Sea $v_1$ un vector."          # sin transcribir imagen
cargo run --example tts_marks -- "Similitud del coseno."            # marcas de tiempo de cada voz
cargo clean                     # borra src-tauri\target (la caché de compilación)
```

En macOS los mismos comandos, con `/` en las rutas (`../tests/fixtures/coseno.png`).

Para ver el cambiador de ventanas sin tocar el teclado, `LECTOR_DEMO_SW="Finder,Notas" cargo run` lo abre al arrancar sólo con las ventanas de esas apps. Con `LECTOR_DEMO_SW_N=5` lo abre cinco veces seguidas a los 10 segundos, para medir CPU y memoria.

Para medir el consumo sin estorbar: `LECTOR_DEMO=<imagen>` con `LECTOR_DEMO_MUDO=1` (sin sonar), `LECTOR_DEMO_OCULTA=1` (sin mostrar la isla), `LECTOR_DEMO_CERRAR=<s>` (la cierra y lee otra vez) y `LECTOR_DEMO_SOLTAR=<s>` (cuándo suelta las páginas); `LECTOR_DEMO_SEL=<veces>` mide cuánto tarda en aparecer la selección.

Para probar la isla sin seleccionar con el mouse, la compilación de desarrollo lee una imagen al arrancar: `$env:LECTOR_DEMO="..\tests\fixtures\coseno.png"; cargo run`.

Las compilaciones se guardan en `src-tauri\target`, que crece con cada cambio: pasa de varios GB, y antes de ajustar `[profile.dev]` llegó a 21 GB. No forma parte de la app instalada: `lector.exe` ocupa unos 35 MB desde la 0.8.0 (lleva ONNX Runtime dentro), más 31 MB de modelos de OCR si se usa Traducir en su lugar. Se puede borrar con `cargo clean` cuando se deje de programar; la siguiente compilación lo regenera.

## Instaladores

| Sistema | Cómo | Resultado |
|---|---|---|
| Windows | `powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1` | `src-tauri\target\release\bundle\nsis\Lector_<versión>_x64-setup.exe` |
| macOS (en una Mac) | `bash scripts/build-macos.sh` | `src-tauri/target/universal-apple-darwin/release/bundle/dmg/Lector_<versión>_universal.dmg` |
| Los dos, sin Mac | Subir el código a GitHub y lanzar **Actions → Instaladores** (`.github/workflows/instaladores.yml`) | Los dos archivos como *artifacts* |

Para publicar una versión: subir la versión en `src-tauri/Cargo.toml` y `tauri.conf.json`, generar el instalador, crear la etiqueta `v<versión>` en ese commit y un Release con el `.exe` adjunto (`gh release create v<versión> <instalador> --verify-tag`). Las versiones no se guardan como carpetas: el código de cada una queda en su etiqueta.

El instalador de macOS sólo se puede generar en macOS, porque Apple no permite compilar sus apps desde Windows. Los instaladores no van firmados con un certificado de desarrollador:
- en Windows, SmartScreen pide «Más información → Ejecutar de todas formas»;
- en macOS (firma *ad hoc*), la primera vez macOS dice que no puede verificar Lector: hay que cerrar el aviso e ir a Ajustes del Sistema → Privacidad y seguridad → «Abrir igualmente». Desde macOS 15 el clic derecho → Abrir ya no sirve. Al instalar una versión nueva, macOS puede volver a pedir el permiso de Grabación de pantalla.

## Configuración

La configuración vive en `%APPDATA%\lector\config.toml` (en macOS, `~/Library/Application Support/lector/config.toml`) y también se edita desde **Ajustes**: «Ajustes…» en el icono de la bandeja (la barra de menús en Mac), o ⚙ en la isla. Los ajustes se abren dentro de la isla, con el mismo diseño; **Guardar** los aplica y **Cancelar** o Esc los cierra sin cambios.

| Clave | Por defecto |
|---|---|
| `hotkey` | `Ctrl+Alt+L` |
| `llm.model` | `claude-haiku-5-5` |
| `llm.precise_mode` | `false` |
| `tts.engine` | `system` (voces del sistema) o `edge` |
| `tts.rate` | `1.0` |
| `tts.system_es` / `system_en` | Windows: `Microsoft Sabina` / `Microsoft Zira`. macOS: vacío, que usa la voz del sistema |
| `tts.edge_es` / `edge_en` | `es-MX-DaliaNeural` / `en-US-AriaNeural` |
| `ui.default_language` | `es` |
| `ui.scale` | `1.0`: tamaño de la isla (0.85, 1, 1.15, 1.3 o 1.5; se acepta de 0.5 a 2) |
| `ui.notch` | `true`: en una Mac con notch la isla sale de él; `false` la deja bajo la barra de menús. En Ajustes: «Dónde aparece la isla» |
| `translate.hotkey` | `Ctrl+Alt+T`: traducir una zona en su lugar |
| `translate.target` | `es` (o `en`): idioma al que se traduce |
| `switcher.enabled` | `true`: cambiador de ventanas (sólo en macOS) |
| `switcher.hotkey` | `Alt+Tab` |
| `switcher.take_over` | `false`; `true` usa el atajo aunque sea de macOS (por ejemplo `Super+Tab`, ⌘⇥) |
| `switcher.tabs` | `5`: pestañas que se muestran de cada navegador, contando la que ya se ve; `0`, ninguna |
| `switcher.scale` | `0.75`: tamaño del panel (de 0.4 a 1.5) |
| `translate.free_memory` | `true`: el OCR sale de la memoria tras un minuto sin usarlo (en macOS no aplica: siempre se cierra) |

## Uso del lector

La isla aparece arriba al centro del monitor donde seleccionaste, siempre encima de las demás ventanas:

1. Mientras transcribe es una píldora («Leyendo la imagen…»).
2. Cuando llega el texto se abre en un panel con el texto, los controles y, arriba, la frase de la fórmula que se está leyendo. El panel toma el alto de su texto (entre 170 px y el 60 % de la pantalla, máximo 520 px en tamaño Normal); con más texto se desplaza.
3. Con **⌃** se pliega en una píldora con la frase actual, para seguir trabajando; **⌄** o un clic en la píldora la vuelve a abrir.
4. Plegada, al terminar se oculta sola a los 4 segundos.
5. Con el botón de la bocina aparece la barra de **volumen del sistema**: la misma que la de la barra de tareas de Windows (o la de macOS) y las teclas de volumen. Muestra su valor, lo cambia, y si se cambia desde fuera la barra lo refleja en menos de un segundo.
6. Con **Aa** aparece una regla para cambiar el tamaño de toda la isla (letra, fórmulas y botones): Pequeño 85 %, Normal 100 %, Grande 115 %, Muy grande 130 % y Máximo 150 %. Se guarda, y también se elige en Ajustes.
7. Con **⚙** la isla muestra los ajustes; al cerrarlos vuelve al texto, que sigue leyéndose mientras tanto. **⧉**, abajo junto a ■, copia el texto con las fórmulas en LaTeX.

| Tecla / control | Acción |
|---|---|
| Espacio | Pausa o continuar |
| ← / → (botones «2») | Retroceder / adelantar 2 palabras |
| Ctrl+← / Ctrl+→ (⌘ en Mac) | Oración anterior o siguiente |
| R | Repetir la oración |
| Clic en una palabra o en una parte de una fórmula | Leer desde ahí |
| ⌃ / ⌄ | Plegar / abrir la isla |
| ⚙ | Ajustes en la isla (Esc los cierra sin guardar) |
| ↑ / ↓ (o la bocina) | Subir / bajar el volumen del sistema de 5 en 5 % |
| M | Silenciar o quitar el silencio del sistema |
| Aa, Ctrl + / Ctrl − (⌘ en Mac) | Tamaño de la isla; Ctrl 0 vuelve a Normal |
| Esc o ✕ | Cerrar (si la barra de volumen o la regla de tamaño está abierta, primero la cierra) |

La letra es Inter (licencia SIL OFL, `ui/vendor/inter/OFL.txt`), parecida a la de Apple, que no se puede incluir fuera de sus sistemas.

## Traducir en su lugar

1. Pulsa **Ctrl+Alt+T** (o «Traducir zona en su lugar» en la bandeja, o el botón de traducir en la isla) y arrastra sobre el texto. El aviso de arriba dice «Traducir en su lugar».
2. Sobre la zona aparece una **tarjeta** del mismo tamaño, siempre encima: mientras reconoce el texto la recorre un brillo; luego marca en azul las líneas encontradas y las va reemplazando por la traducción, párrafo por párrafo.
3. Debajo (o arriba, si no cabe) está la **píldora**: **Traducción / Original** (o la tecla **O**), el idioma de destino, 🔊 **leer** la traducción con la isla, ⧉ **copiar** y ✕. **Mantén pulsada** la tarjeta para ver el original. **Esc** la cierra.
4. Si al leer con Ctrl+Alt+L el texto resulta estar en japonés o chino (no hay voz para esos idiomas), la isla ofrece **Traducir en su lugar** con la misma zona.

Cómo funciona:

```
Zona → OCR local: PaddleOCR PP-OCRv6 small en ONNX Runtime (detector DB → líneas giradas → reconocedor CTC);
       en macOS, Vision (líneas con sus cuatro esquinas)
  → párrafos: líneas con el mismo ángulo, alto y renglón seguido; fondo (en cada extremo) y tinta de cada línea
  → Claude Haiku 5.5, sólo texto y en streaming: una línea «n|traducción» por párrafo
  → la tarjeta pinta un parche del color del fondo sobre cada línea y reparte la traducción en sus
     líneas con la letra más grande que quepa, girada como el original
```

- Un solo modelo reconoce japonés, chino, inglés, español y ~40 idiomas latinos. El texto vertical (tategaki) todavía no.
- Medido con capturas de 0.9–2 MP: OCR en 0.7–1.1 s (compilación de desarrollo) y la primera traducción a los ~0.8 s; memoria del OCR cargado ≈ +70 MB y pico ≈ +170 MB. Tras un minuto sin traducir el OCR sale de la memoria.
- En Ajustes → «Traducir en su lugar»: atajo, idioma de destino, descargar o quitar el OCR y liberar memoria.
- Prueba sin interfaz: `cargo run --example translate -- [--traducir] [--cajas <carpeta>] imagen.png` (tiempos, memoria pico y, con `--cajas`, las líneas dibujadas). En desarrollo, `LECTOR_DEMO_TR=<imagen>` abre la tarjeta al arrancar.
- ONNX Runtime va enlazado dentro de `lector.exe`; DirectML se carga en diferido (nunca, porque sólo se usa la CPU) y el instalador lleva junto al exe el runtime de C++ (`msvcp140*.dll`, `vcruntime140*.dll`), que `build.rs` toma de las Build Tools de Visual Studio.
- En macOS el OCR es Vision, el del sistema (el de «Texto en vivo»): no hay modelos que descargar y reconoce japonés, chino, coreano y ~30 idiomas más. Medido en una Mac con Apple Silicon: ~0.05–0.3 s por captura.
- Modelos: PaddleOCR (Apache-2.0), convertidos a ONNX por RapidOCR (Apache-2.0).

## Cambiar de ventana (Mac)

El ⌘⇥ de macOS cambia de app; éste cambia de ventana. Si hay dos ventanas de Edge y dos de Finder, salen las cuatro.

| Teclas | Acción |
|---|---|
| Mantener ⌥ y pulsar ⇥ | Abre el panel con la ventana anterior ya elegida; cada ⇥ avanza (mantenida, se repite) |
| Soltar ⌥ | Va a la ventana elegida |
| Toque rápido de ⌥⇥ | Vuelve a la ventana anterior, sin mostrar el panel |
| ⌥⇧⇥, ⌥← ⌥→ ⌥↑ ⌥↓, ratón | Retrocede o elige; un clic va a esa ventana |
| ⌥ Esc, clic fuera | Cancela |

- Aparecen también las minimizadas, las de apps ocultas y las de otros escritorios.
- **Pestañas:** de cada navegador (Edge, Chrome, Safari, Firefox, Brave, Vivaldi, Opera) salen las 5 más recientes, como en Windows; en Ajustes se cambia a 3, todas o ninguna. macOS no entrega la imagen de una pestaña de fondo, así que Lector guarda la miniatura cuando la ves; las que no has abierto desde que Lector está encendido salen con el icono. De un navegador en otro escritorio sólo salen las ventanas.
- Si la ventana está en otro escritorio o a pantalla completa, te lleva ahí.
- El orden es el de uso: primero la actual y luego la anterior.
- **Permisos:** *Accesibilidad*, para llevarte a una ventana concreta (sin él sólo se puede activar la app, y no salen las minimizadas), y *Grabación de pantalla*, que Lector ya usa, para las miniaturas. Las miniaturas se quedan en la memoria: no se guardan ni se envían.
- **Al actualizar Lector:** como no va firmado con un certificado de desarrollador, macOS trata cada versión como otra app. Si el permiso de Accesibilidad aparece activado pero no hace efecto, quita Lector de la lista con «−» y vuelve a darlo.
  Para no repetirlo en tu propia Mac: `bash scripts/firmar-macos.sh /Applications/Lector.app` después de cada instalación. Lo firma con un certificado que crea la primera vez, y los permisos se conservan de una versión a otra. El Llavero sí vuelve a pedir tu contraseña una vez por versión («Permitir siempre»); hasta que contestes, Lector no termina de abrir.
- **Consumo:** el panel se dibuja con Core Animation, no con una página web, y existe sólo mientras se ve; un minuto después de usarlo se sueltan las capturas y los iconos. Un toque rápido no captura nada, y el navegador sólo se vigila mientras está al frente.
- Las miniaturas necesitan macOS 14; en los anteriores sale el icono de la app. El fondo es el Liquid Glass de macOS 26 tal como viene, con la intensidad de Ajustes del Sistema → Apariencia (en los anteriores, un desenfoque).
- **Tamaño:** en Ajustes → «Tamaño del panel», del 50 % al 150 % (75 % de fábrica). Con muchas ventanas las miniaturas se reducen solas para que quepan.

### Cambiar el atajo y choques con macOS

En Ajustes → «Cambiar de ventana», haz clic en el atajo y pulsa el nuevo. Necesita ⌃, ⌥ o ⌘, que es la tecla que se mantiene; ⇧ queda para retroceder.

macOS no avisa cuando un atajo ya es suyo: acepta el registro y se queda con las teclas. Por eso Lector revisa su lista de atajos activos antes de guardar (también para leer y traducir) y, si choca, dice cuál es y ofrece:

- **Usarlo en Lector** (sólo el cambiador): Lector lee esas teclas antes que macOS mientras esté abierto. No cambia ningún ajuste del sistema: al salir de Lector, o si falla, el atajo vuelve a ser de macOS. Es lo que hace «Usar ⌘⇥ en lugar del de Apple». Necesita Accesibilidad.
- **Volver** al atajo de fábrica.
- **Atajos de macOS…**, para apagar o cambiar el del sistema.

Tampoco deja usar los de casi todas las apps (⌘C, ⌘V, ⌘Q…) ni uno que ya use Lector. Los atajos de *otras* apps no se pueden consultar: si uno no responde, prueba con otro. Si macOS estrena después un atajo igual, el menú de Lector lo indica.

## Estructura

| Ruta | Contenido |
|---|---|
| `src-tauri/src/app.rs` | Tauri: bandeja, atajo, ventanas y comandos |
| `src-tauri/src/pipeline.rs` | Orquestación (productor y alimentador) y cancelación |
| `src-tauri/src/doc/` | Parser incremental, fragmentos y guion con mapa de palabras |
| `src-tauri/src/llm/` | Cliente de la API de Claude (HTTP + SSE), prompts, etapa 1 y etapa 2 |
| `src-tauri/src/secrets.rs` | API key en el almacén de credenciales del sistema |
| `src-tauri/src/tts/` | Motores `winrt` (Windows), `say` (macOS) y `edge` |
| `src-tauri/src/player.rs` | Audio y tiempos de resaltado |
| `src-tauri/src/capture.rs`, `ocr.rs` | Captura de pantalla (xcap en Windows, CoreGraphics en macOS) y OCR de respaldo de Windows |
| `src-tauri/src/bigalloc.rs` | Asignador de memoria de macOS para bloques grandes |
| `src-tauri/src/vision.rs` | OCR de macOS (Vision): respaldo del lector y Traducir en su lugar |
| `src-tauri/src/macos.rs` | Permiso de Grabación de pantalla, y ventanas sobre la barra de menús y la pantalla completa |
| `src-tauri/src/hotkeys.rs` | Revisión de atajos: choques con macOS, con otras funciones y con los de todas las apps |
| `src-tauri/src/switcher/` | Cambiador de ventanas (Mac): sesión (`mod.rs`), lista (`windows.rs`), orden (`order.rs`), medidas (`layout.rs`), dibujo (`panel.rs`), Accesibilidad (`ax.rs`), miniaturas (`thumbs.rs`) y atajos de macOS (`tap.rs`) |
| `src-tauri/src/translate/` | Traducir en su lugar: OCR PaddleOCR (`paddle.rs`), geometría del detector (`geom.rs`), párrafos y colores (`layout.rs`), descarga de modelos (`models.rs`) |
| `src-tauri/src/llm/translate.rs` | Petición de traducción a Claude y lectura de las líneas `n|texto` |
| `ui/translate.html`, `translate.js` | La tarjeta que dibuja la traducción sobre la zona |
| `ui/` | HTML, CSS y JS sin bundler y KaTeX: `overlay.html` (selección) y `reader.html` (la isla; `settings.js` es su vista de ajustes) |

## macOS

- **Barra de menús:** Lector vive en la barra de menús, sin icono en el Dock. Su icono es monocromo, como los del sistema.
- **Notch:** en las Mac con notch la isla sale de él, del mismo negro: crece desde la cámara, muestra el indicador a la izquierda y el texto o los botones a la derecha, y lo que no cabe va en un renglón debajo. El aviso de la selección también sale del notch. Las medidas no están fijas: se leen de la pantalla (`NSScreen`, `safeAreaInsets` y `auxiliaryTopLeftArea` / `auxiliaryTopRightArea`) cada vez que aparece la isla. En monitores sin notch, o con «Bajo la barra» en Ajustes, la isla flota bajo la barra de menús, como en Windows.
- **Permiso:** la primera captura pide permiso de **Grabación de pantalla**. Sin él, macOS no da error: entrega sólo el fondo de escritorio. Por eso Lector lo revisa antes de capturar, muestra un aviso en la isla y, en el siguiente intento, abre Ajustes del Sistema → Privacidad y seguridad → Grabación de pantalla. Después de darlo hay que reabrir Lector.
- **Atajos:** ⌃⌥L para leer, ⌃⌥T para traducir y ⌥⇥ para cambiar de ventana; en la isla, ⌘ hace lo mismo que Ctrl.
- **Voz:** la del sistema, mediante el comando `say`. Usa la que elegiste en Ajustes del Sistema → Accesibilidad → Contenido leído; en Ajustes de Lector puedes elegir otra. `say` no informa cuándo empieza cada palabra, así que el resaltado se **estima** con la duración real de la voz.
- **OCR:** Vision, el del sistema. Sirve de respaldo sin internet (sin fórmulas) y para Traducir en su lugar. A veces la primera solicitud tarda de 13 a 39 s mientras macOS prepara el modelo (pasó siempre la primera vez que se abría un programa nuevo); Lector lo precalienta la primera vez que abres cada versión y al pulsar ⌃⌥T, mientras seleccionas la zona. Corre en un proceso aparte (`lector --ocr`) que se cierra tras un minuto sin uso, porque Vision no suelta su memoria.
- **Volumen:** el de la barra de menús, con CoreAudio.
- **Consumo:** en reposo Lector es un solo proceso. Las páginas de la isla y de la selección se crean al usarlas y se sueltan tras dos minutos; la salida de audio se abre al leer y se cierra 5 s después; la captura no se copia entera, sólo la zona elegida, y los bloques grandes de memoria se devuelven directo al sistema (`bigalloc.rs`).
- **Ventanas:** la selección cubre también la barra de menús y el Dock, y la isla y la tarjeta aparecen sobre las apps en pantalla completa y en todos los escritorios. Con monitores de distinta escala (una pantalla Retina y una normal) las ventanas se colocan en puntos.
- **API key:** se guarda en el Llavero de macOS.
- Lo que es igual en los dos sistemas: Edge, el audio (rodio), el atajo y la interfaz.
