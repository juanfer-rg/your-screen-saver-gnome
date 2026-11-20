# YourScreenSaver — salvapantallas de fotos estilo macOS para GNOME, escrito en Rust

## Contexto
GNOME (Ubuntu 24.04 = GNOME 46, Ubuntu 26.04 = GNOME 50, Fedora 40–44 = GNOME 46–50, todos Wayland) no tiene salvapantallas: solo apaga y bloquea. El usuario quiere uno con las opciones de macOS, escrito en **Rust**, distribuido como **.deb y .rpm**.

Requisitos:
- Fuente: **carpeta** (con o sin subcarpetas, **sin límite**) **o fotos individuales** (máx. **100**).
- Estilos: Clásico, Ken Burns, Flotante, Reflejos, Muro de fotos, Mosaico, Impresiones vintage, Paneles deslizantes y **Fotos (Windows 11)** (fundido + paneo/zoom suave, velocidad Lenta/Media/Rápida).
- Opciones: iniciar tras N min, orden aleatorio, velocidad, vista previa, **mostrar reloj**, **pedir contraseña al salir**.
- UI español + inglés (gettext).

Directorio vacío: `/mnt/XFiles/Projects/YourScreenSaver`. App ID: `io.github.juanfer_rg.YourScreenSaver`.

## Arquitectura recomendada: app Rust + extensión auxiliar mínima
- **Todo en Rust** (un binario `yourscreensaver`): demonio de inactividad, carga/decodificación de fotos, render y animaciones, preferencias.
- **Extensión auxiliar JS (~100 líneas)** `yourscreensaver-helper@juanfer-rg.github.io`: solo detecta la ventana del salvapantallas (por app_id) y la pone **encima de todo con foco** (`make_above()` + `Main.activateWindow`). Motivo: en Wayland, Mutter bloquea el robo de foco; una ventana abierta por un demonio sin interacción queda **debajo de la ventana activa**. Superficie de API mínima → riesgo bajo entre GNOME 46–50.
- Sin la extensión la app funciona en modo "mejor esfuerzo" y prefs avisa que el auxiliar no está activo.

### Tecnologías
| Capa | Tecnología | Motivo |
|---|---|---|
| UI + render | **gtk4-rs + libadwaita-rs** (features `v4_14` / `v1_5` → compila y corre en Ubuntu 24.04) | Render por GPU con GSK (GL/Vulkan), HiDPI, multimonitor, aspecto nativo |
| Animaciones | Widget propio `SaverCanvas` con `snapshot()` + `add_tick_callback` (reloj de frames) | Transformaciones GPU: `gsk::Transform` (translate/scale/rotate/`perspective`+`rotate_3d` para volteos), opacidad, `append_outset_shadow`, `push_mask` con degradado para Reflejos. Sin relayout |
| Decodificación | **image** (+ zune-jpeg) en pool **rayon**, redimensionado SIMD con **fast_image_resize** al tamaño del monitor → `gdk::MemoryTexture` | Multinúcleo, más rápido que gdk-pixbuf; textura ya escalada → poca RAM/VRAM. Precarga de las 2 siguientes. Orientación EXIF con **kamadak-exif**. HEIC opcional con libheif-rs (feature) |
| Escaneo de carpetas | **jwalk** (paralelo) en hilo aparte, entrega rutas por canal | Carpetas enormes sin bloquear; el pase empieza con las primeras fotos encontradas |
| D-Bus | **zbus** (async) | `org.gnome.Mutter.IdleMonitor` (AddIdleWatch / AddUserActiveWatch / WatchFired), `org.gnome.SessionManager.IsInhibited(8)` (videos), `org.gnome.ScreenSaver.Lock` + `ActiveChanged` |
| Teclado | `gdk::Toplevel::inhibit_system_shortcuts()` | Bloquea Super/Alt+Tab (GNOME pide permiso una sola vez) |
| Configuración | **GSettings** (gio-rs) con schema propio | Cambios en vivo entre prefs y demonio |
| Inicio | Unidad **systemd --user** (`graphical-session.target`) + `.desktop` de autostart como respaldo | Arranque/reinicio automático |
| i18n | **gettext-rs**, `po/es.po`, `po/en.po` | |
| Paquetes | **cargo-deb** (.deb) y **cargo-generate-rpm** (.rpm); instala binario, schema, .desktop, servicio, iconos, traducciones y la extensión en `/usr/share/gnome-shell/extensions/` | |

Rendimiento esperado: CPU ~0 en espera (solo señales D-Bus, sin sondeo); 60 fps en todos los estilos; memoria ≈ base GTK + texturas vivas (una foto 4K RGBA ≈ 33 MB, se mantienen ≤3 por monitor; Muro/Mosaico usan miniaturas pequeñas).

## Estructura
```
Cargo.toml                 deps + [package.metadata.deb] + [package.metadata.generate-rpm]
src/main.rs                CLI: `daemon` | `preview` | `prefs` (default prefs)
src/daemon.rs              zbus: idle watch, inhibidores, lock, ciclo start/stop
src/settings.rs            wrapper tipado de GSettings
src/source.rs              PhotoSource: carpeta (recursiva sí/no, sin tope) | archivos (≤100), filtro extensiones, shuffle
src/loader.rs              decodificación rayon + resize + EXIF → MemoryTexture, caché LRU pequeña
src/saver/window.rs        una gtk::Window por gdk::Monitor (`fullscreen_on_monitor`), cursor oculto, salida por tecla/clic/scroll/movimiento > umbral
src/saver/canvas.rs        SaverCanvas (snapshot + tick), easing propio
src/saver/clock.rs         reloj superpuesto (pango), 12/24h
src/styles/mod.rs          trait Style { fn advance(&mut self, t, &mut Scene); fn on_photo(...) } + registro
src/styles/{classic,ken_burns,windows_photos,floating,reflections,photo_wall,shifting_tiles,vintage_prints,sliding_panels}.rs
src/prefs/                 ventana Adw: páginas Fuente / Estilo / General
data/io.github.juanfer_rg.YourScreenSaver.gschema.xml, .desktop, .service, iconos
helper-extension/          metadata.json (shell-version 46–50), extension.js
po/                        es.po, en.po, POTFILES
Makefile                   build, run, test, lint (clippy+fmt), install-dev, deb, rpm, logs
tests/source.rs            tempdir: recursivo sí/no, filtros, tope 100 en archivos, sin tope en carpeta
```

## Etapas (cada una en su propio chat hijo)
La carpeta no es repo git: la Etapa 1 hace `git init` + commit inicial, así cada chat hijo trabaja en su **propio worktree/rama** y no se pisan archivos. Al terminar cada etapa reviso su diff, la pruebo y (con tu OK) la fusiono en `main` antes de abrir las que dependen de ella.

```
Etapa 1 ──┬─> Etapa 2 ──┬─> Etapa 3 ──┐
          │             └─> Etapa 5 ──┼─> Etapa 6
          └─> Etapa 4 ────────────────┘
```
(2 y 4 corren en paralelo; luego 3 y 5 en paralelo.)

### Etapa 1 — Base del proyecto
`git init`, `Cargo.toml` (gtk4 `v4_14`, libadwaita `v1_5`, zbus, image, rayon, fast_image_resize, jwalk, kamadak-exif, gettext-rs), `src/main.rs` con subcomandos `daemon|preview|prefs` vacíos, `src/settings.rs`, schema GSettings completo, `src/source.rs` + `tests/source.rs`, esqueleto i18n (`po/`), `Makefile` (build/run/test/lint/install-dev), `.gitignore`, README inicial.
**Listo cuando:** `cargo build`, `cargo test`, `cargo clippy -D warnings` y `glib-compile-schemas --strict data/` pasan; tests cubren recursivo sí/no, filtros, tope 100 en archivos, sin tope en carpeta.

### Etapa 2 — Motor del salvapantallas + estilos base
`src/loader.rs` (rayon + resize + EXIF + caché), `src/saver/{window,canvas,clock}.rs`, `src/styles/mod.rs` (trait `Style` + registro), estilos **Clásico, Ken Burns, Fotos (Windows 11)**, reloj, salida por entrada, multimonitor, `yourscreensaver preview [--style X]`.
**Listo cuando:** `cargo run -- preview` muestra las fotos configuradas a pantalla completa en todos los monitores, fluido, con reloj, y sale con tecla/ratón; con 0 fotos muestra negro + reloj.

### Etapa 3 — Estilos avanzados (tras 2)
`src/styles/{floating,reflections,photo_wall,shifting_tiles,vintage_prints,sliding_panels}.rs` sobre el trait de la Etapa 2; miniaturas pequeñas para Muro/Mosaico.
**Listo cuando:** `preview --style <cada uno>` funciona fluido y sin crecer la memoria tras varios minutos; un estilo que falla cae a Clásico.

### Etapa 4 — Preferencias (en paralelo con 2)
`src/prefs/` Adw: páginas Fuente (carpeta/subcarpetas/fotos individuales ≤100 con miniaturas, contador, Toast), Estilo (lista, aleatorio, velocidad, botón Vista previa que lanza `preview`), General (minutos, reloj, contraseña+gracia, aviso de `idle-delay` de GNOME, aviso/botón de extensión), `.desktop` + icono.
**Listo cuando:** `cargo run -- prefs` guarda todo en GSettings (verificable con `gsettings list-recursively`) y no deja pasar de 100 fotos.

### Etapa 5 — Demonio + integración GNOME (tras 2)
`src/daemon.rs` con zbus: IdleMonitor (AddIdleWatch/AddUserActiveWatch), `SessionManager.IsInhibited(8)`, `ScreenSaver.Lock`/`ActiveChanged`, `inhibit_system_shortcuts`, recarga al cambiar `idle-minutes`; `data/yourscreensaver.service` (systemd --user); `helper-extension/` (make_above + activar ventana por app_id, shell-version 46–50); activación de la extensión vía `org.gnome.Shell.Extensions.EnableExtension`.
**Listo cuando:** con `idle-minutes=1` arranca solo, aparece encima de una ventana activa, no arranca con video a pantalla completa y bloquea al salir si está configurado.

### Etapa 6 — Empaquetado y cierre (tras todas)
Metadatos `cargo-deb` y `cargo-generate-rpm` (binario, schema, .desktop, servicio, iconos, traducciones, extensión en `/usr/share/gnome-shell/extensions/`), `postinst`/`postrm` (schemas, `systemctl --global enable`), traducciones es/en completas, README con instalación/desinstalación y notas para 24.04/Fedora, `make deb` / `make rpm`.
**Listo cuando:** el .deb se instala aquí (26.04), tras re-login el servicio corre y la extensión se activa al abrir la app; desinstalar limpia todo.

## Comportamiento
1. Demonio: `AddIdleWatch(idle-minutes*60000)` → al dispararse, si no hay inhibidor ni sesión bloqueada, abre ventanas del salvapantallas.
2. Ventanas: una por monitor, `inhibit_system_shortcuts`, la extensión las sube y enfoca. El escaneo de la fuente empieza y el estilo arranca con la primera foto (sin fotos: negro + reloj).
3. Salida por cualquier entrada → fundido y cierre. Si `require-password` y pasó la gracia → `org.gnome.ScreenSaver.Lock`.
4. Si GNOME bloquea/apaga pantalla (`ActiveChanged=true`) se cierran las ventanas y se liberan texturas.
5. Vista previa: `yourscreensaver preview` (botón en prefs) usa el estilo seleccionado.

## GSettings
`source-mode` (folder|files), `folder-path`, `recursive`, `files` (as, ≤100), `style`, `shuffle`, `speed` (slow|medium|fast), `idle-minutes` (1–60, 0=nunca), `show-clock`, `clock-24h`, `require-password`, `password-grace-seconds`.

## Preferencias (Adw)
- **Fuente**: ComboRow Carpeta/Fotos individuales; `gtk::FileDialog::select_folder`; SwitchRow "Incluir subcarpetas"; `open_multiple` con filtro de imágenes, lista con miniaturas, contador "N/100", quitar una/todas, Toast al recortar a 100.
- **Estilo**: lista de estilos con descripción, aleatorio, velocidad, botón Vista previa.
- **General**: iniciar tras N min, reloj + formato, contraseña + gracia; avisos si `org.gnome.desktop.session idle-delay` < tiempo del salvapantallas o si la extensión auxiliar no está activa (con botón para activarla).

## Experiencia de instalación (un solo paquete)
1. El usuario instala **un único** `.deb` / `.rpm` (App Center/Software con doble clic, o `apt install ./…deb` / `dnf install ./…rpm`). El paquete trae app + extensión auxiliar.
2. `postinst` habilita el servicio de usuario globalmente (`systemctl --global enable yourscreensaver.service`) y compila schemas.
3. Cerrar y abrir sesión **una vez** (GNOME en Wayland solo detecta extensiones nuevas al iniciar sesión).
4. Al abrir "YourScreenSaver" por primera vez, la app activa la extensión vía D-Bus `org.gnome.Shell.Extensions.EnableExtension` (sin ir a la app Extensiones) y muestra el asistente para elegir fotos. Si el usuario la desactiva después, prefs muestra un aviso con botón "Activar".
5. Desinstalar el paquete quita app, servicio y extensión.

## Requisitos de compilación
Rust estable vía rustup (el rustc de Ubuntu 24.04 es antiguo), `libgtk-4-dev`, `libadwaita-1-dev`, `gettext`. Para que el .deb funcione en 24.04 y 26.04, compilar contra GTK 4.14/Adw 1.5 (features) — idealmente en contenedor ubuntu:24.04 y fedora para el .rpm (se pedirá permiso para instalar herramientas).

## Verificación
1. `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test` (fuente de fotos).
2. `glib-compile-schemas --strict data/`.
3. `make install-dev` (schema en `~/.local/share/glib-2.0/schemas`, extensión symlinkeada), `cargo run -- prefs`: elegir carpeta y fotos (probar tope 100), `cargo run -- preview` con cada estilo; verificar reloj, multimonitor, salida, fps fluidos.
4. `cargo run -- daemon` con `idle-minutes=1`: arranca solo tras inactividad, no arranca con video a pantalla completa, aparece encima de una ventana activa (con extensión) y bloquea al salir si está configurado.
5. `make deb` / `make rpm`; instalar el .deb localmente (Ubuntu 26.04) y comprobar servicio systemd. Ubuntu 24.04 y Fedora no se pueden probar aquí: se documenta en README.
