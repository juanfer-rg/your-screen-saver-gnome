# YourScreenSaver

Salvapantallas de fotos al estilo de macOS para GNOME (Wayland), escrito en Rust con
gtk4-rs y libadwaita. Pensado para Ubuntu 24.04 (GNOME 46), Ubuntu 26.04 (GNOME 50) y
Fedora 40–44. Se distribuirá como paquetes `.deb` y `.rpm`.

- **Fuente de fotos:** una carpeta (con o sin subcarpetas, sin límite de fotos) o hasta
  100 fotos elegidas a mano.
- **Estilos:** Clásico, Ken Burns, Fotos (Windows 11), Flotante, Reflejos, Muro de fotos,
  Mosaico, Impresiones vintage y Paneles deslizantes.
- **Opciones:** iniciar tras N minutos, orden aleatorio, velocidad, vista previa, reloj
  y pedir contraseña al salir.
- **Idiomas:** español e inglés (gettext).

Una pequeña extensión de GNOME Shell auxiliar solo se encarga de poner la ventana del
salvapantallas por encima de todo (en Wayland una aplicación no puede robar el foco).

El plan completo está en [docs/PLAN.md](docs/PLAN.md).

## Estado

| Etapa | Contenido | Estado |
|---|---|---|
| 1 | Base: Cargo, CLI, GSettings, fuente de fotos, i18n, Makefile | ✅ Hecha |
| 2 | Motor del salvapantallas + estilos Clásico, Ken Burns, Fotos (Windows 11) | Pendiente |
| 3 | Estilos avanzados | Pendiente |
| 4 | Ventana de preferencias (libadwaita) | Pendiente |
| 5 | Demonio de inactividad + integración con GNOME + extensión auxiliar | Pendiente |
| 6 | Empaquetado `.deb` / `.rpm` | Pendiente |

Por ahora los subcomandos `prefs`, `preview` y `daemon` solo registran un mensaje.

## Compilar

Requisitos: Rust estable vía [rustup](https://rustup.rs) (el `rustc` de Ubuntu 24.04 es
demasiado antiguo) y las bibliotecas de desarrollo:

```bash
# Ubuntu / Debian
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev gettext
```

```bash
# Fedora
sudo dnf install gcc pkgconf-pkg-config gtk4-devel libadwaita-devel gettext
```

Se compila contra GTK 4.14 y libadwaita 1.5 (features `v4_14` / `v1_5`) para que el
binario también funcione en Ubuntu 24.04.

## Uso en desarrollo

```bash
make build        # cargo build
make test         # cargo test
make lint         # cargo fmt --check + cargo clippy -D warnings
make run          # preferencias, con el schema de data/ y las traducciones de target/locale
make preview      # vista previa (make preview STYLE=ken-burns)
make install-dev  # instala el schema en ~/.local/share/glib-2.0/schemas
```

`make run` y `make preview` no necesitan instalar nada: exportan
`GSETTINGS_SCHEMA_DIR=data/` (schema compilado con `make schemas`) y
`YOURSCREENSAVER_LOCALEDIR=target/locale` (traducciones compiladas con `make mo`).
Para usar `cargo run` o `gsettings` directamente, ejecuta antes `make install-dev`:

```bash
gsettings list-recursively io.github.juanfer_rg.YourScreenSaver
```

### Traducciones

```bash
make pot   # extrae las cadenas a po/yourscreensaver.pot
make po    # actualiza po/es.po y po/en.po
make mo    # compila los .mo en target/locale
```

Las cadenas se marcan con `gettext("…")`. Los archivos con cadenas traducibles se
listan en `po/POTFILES`.
