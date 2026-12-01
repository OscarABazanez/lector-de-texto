# Lector

Lector de pantalla para Windows y macOS.

1. Pulsas un atajo (**Ctrl+Alt+L**) y seleccionas una zona de la pantalla.
2. Claude Haiku 5.5 (API de Anthropic) transcribe el texto y las fórmulas.
3. La app lo lee en voz alta. Arriba al centro de la pantalla aparece una isla negra, al estilo de la isla dinámica de Apple, que se abre en un panel con el texto y resalta la palabra o la parte de la fórmula que está diciendo. Se puede plegar para seguir trabajando mientras lee.

Las fórmulas se leen como lo haría un profesor: *"ese sub theta de v sub uno coma v sub dos es igual a v sub uno transpuesta por v sub dos entre la norma dos de v sub uno…"*.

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
- Si no hay internet o la API key falla, se usa el OCR de Windows como respaldo (sin fórmulas).
- Costo aproximado: ≈ $0.0003 por lectura ($0.10 / $0.50 por millón de tokens de entrada / salida).
- Si las voces de Edge fallan (no hay internet), se cambia solo a las voces del sistema.

## Requisitos

- Windows 10/11 con WebView2 (ya viene en Windows 11), o macOS 11 o posterior.
- Rust (toolchain MSVC) y Visual Studio Build Tools con C++.
- Una API key de Anthropic (console.anthropic.com). Se guarda desde **Ajustes** en el Administrador de credenciales de Windows, nunca en `config.toml`. También se acepta la variable de entorno `ANTHROPIC_API_KEY`.
- Las capturas se envían a Anthropic para transcribirlas.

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

Para probar la isla sin seleccionar con el mouse, la compilación de desarrollo lee una imagen al arrancar: `$env:LECTOR_DEMO="..\tests\fixtures\coseno.png"; cargo run`.

Las compilaciones se guardan en `src-tauri\target`, que crece con cada cambio: pasa de varios GB, y antes de ajustar `[profile.dev]` llegó a 21 GB. No forma parte de la app instalada, que ocupa unos 12 MB. Se puede borrar con `cargo clean` cuando se deje de programar; la siguiente compilación lo regenera.

## Instaladores

| Sistema | Cómo | Resultado |
|---|---|---|
| Windows | `powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1` | `src-tauri\target\release\bundle\nsis\Lector_<versión>_x64-setup.exe` |
| macOS (en una Mac) | `bash scripts/build-macos.sh` | `src-tauri/target/universal-apple-darwin/release/bundle/dmg/Lector_<versión>_universal.dmg` |
| Los dos, sin Mac | Subir el código a GitHub y lanzar **Actions → Instaladores** (`.github/workflows/instaladores.yml`) | Los dos archivos como *artifacts* |

El instalador de macOS sólo se puede generar en macOS, porque Apple no permite compilar sus apps desde Windows. Los instaladores no van firmados:
- en Windows, SmartScreen pide «Más información → Ejecutar de todas formas»;
- en macOS, la primera vez hay que abrir la app con clic derecho → Abrir.

## Configuración

La configuración vive en `%APPDATA%\lector\config.toml` y también se edita desde **Ajustes**: «Ajustes…» en el icono de la bandeja, o ⚙ en la isla. Los ajustes se abren dentro de la isla, con el mismo diseño; **Guardar** los aplica y **Cancelar** o Esc los cierra sin cambios.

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
| `src-tauri/src/capture.rs`, `ocr.rs` | Captura de pantalla y OCR de respaldo |
| `ui/` | HTML, CSS y JS sin bundler y KaTeX: `overlay.html` (selección) y `reader.html` (la isla; `settings.js` es su vista de ajustes) |

## macOS

- **Voz:** la del sistema, mediante el comando `say`. Usa la que elegiste en Ajustes del Sistema → Accesibilidad → Contenido leído; en Ajustes de Lector puedes elegir otra. `say` no informa cuándo empieza cada palabra, así que el resaltado se **estima** con la duración real de la voz.
- **Permisos:** la primera captura pide permiso de **Grabación de pantalla** (Ajustes del Sistema → Privacidad y seguridad). Después de darlo hay que reabrir Lector.
- **Atajo:** Control+Opción+L.
- **API key:** se guarda en el Llavero de macOS.
- **Sin internet:** no hay OCR de respaldo (el de Windows no existe en Mac); se muestra un aviso.
- Lo que es igual en los dos sistemas: Edge, el audio (rodio), la captura (xcap), el atajo y la interfaz.
- **No está probado en una Mac real.** El código específico de macOS se compila y sus pruebas corren en Windows, pero la llamada a `say` y los permisos sólo se pueden comprobar en una Mac.
