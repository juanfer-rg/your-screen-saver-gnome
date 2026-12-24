# YourScreenSaver: a macOS-style photo screensaver for GNOME, written in Rust

## Context
GNOME (Ubuntu 24.04 = GNOME 46, Ubuntu 26.04 = GNOME 50, Fedora 40–44 = GNOME 46–50, all on Wayland) has no screensaver: it only blanks and locks the screen. The goal is a screensaver with the macOS options, written in **Rust** and distributed as **.deb and .rpm**.

Requirements:
- Source: a **folder** (with or without subfolders, **no limit**) **or individual photos** (at most **100**).
- Styles: Classic, Ken Burns, Floating, Reflections, Photo Wall, Shifting Tiles, Vintage Prints, Sliding Panels and **Photos (Windows 11)** (crossfade plus a gentle pan/zoom, Slow/Medium/Fast speed).
- Options: start after N minutes, shuffle, speed, preview, **show clock**, **require password on exit**.
- English and Spanish UI (gettext).

Directory: `/mnt/XFiles/Projects/YourScreenSaver`. App ID: `io.github.juanfer_rg.YourScreenSaver`.

## Status (2026-12-05)
| Stage | State | Where |
|---|---|---|
| 1. Project base | ✅ Done and verified (19 tests, `make lint` clean) | `main` @ `b070a5d`; follow-up `5225b07` (English README + plan) |
| 2. Engine + base styles | ✅ Done and merged (68 tests, `make lint` clean; Classic, Ken Burns and Photos (Windows) compose several photos per slide; previewed on both monitors with the Wallpapers folder) | `main` @ `d239f5c` (branch `claude/zealous-williams-69783b` @ `88abb8b`) |
| 4. Preferences | ✅ Merged; window opened from `main` and Preview used from it (Sliding Panels with the Wallpapers folder). Still to try by hand: the multi-select "Add photos" dialog | `main` @ `618f494` (branch `etapa4-preferencias` @ `c656410`) |
| 3. Advanced styles | ✅ Merged, then reworked style by style with the user (one child session per style) and merged again: Classic, Ken Burns, Photos (Windows), Floating, Photo Wall, Shifting Tiles, Vintage Prints, Sliding Panels, plus new **Tunnel**, **3D Cube** and **Masonry (Tablero)**; **Reflections removed** (old setting falls back to Classic). 167 tests, `make lint` clean | `main` (style chain merged from `claude/estilo-mosaico-8f112b` @ `3721a8f`) |
| 5. Daemon + GNOME integration | ✅ Merged; hand-tested on GNOME 50 (idle start, video inhibit, on top with the helper, lock on exit, stop on GNOME lock, systemd user unit) | `main` (branch `claude/etapa5-demonio-a4d9ca` @ `adea5e4`) |
| 6. Packaging (.deb/.rpm) | ✅ Done: `.deb` built in an ubuntu:24.04 container (glibc ≤ 2.35) installed on 26.04, service started at login, helper enabled on first app launch, `apt remove` left nothing behind; `.deb` install/remove also checked in an ubuntu:24.04 container and `.rpm` (built in a Fedora 42 container) in a fedora:42 container. Translations regenerated, GPL-3.0-or-later | `main` @ `fd6600a` |

Repository: `origin` = `github.com/juanfer-rg/your-screen-saver-gnome`; `main` in sync with `origin/main`. All stage branches and worktrees were deleted after merging; only `main` remains.

**Workflow from v0.1.1 on:** no more worktrees or side branches. All work, including child sessions, happens directly on `main` in `/mnt/XFiles/Projects/YourScreenSaver`, one session at a time.

**Release v0.1.0** (2026-12-05): GitHub release from `main`, created by the user in the web UI, with `your-screen-saver_0.1.0-1_amd64.deb` (SHA-256 `3a6275fae0078c5f329136f5a6d3eca3ce1b8ba4b5e71107233ce6743a3670b1`) and `your-screen-saver-0.1.0-1.x86_64.rpm` (SHA-256 `24b6f98c0b64b7deed8490d6c190ab224ab20c4e7c74c0d2362cd0542d582259`), both built with `make deb-container` / `make rpm-container` (glibc ≤ 2.35). Packages built directly on 26.04 need glibc 2.43 and must not be released. The repository answered 404 to anonymous requests on 2026-12-05, so the public release page could not be checked.

**Release v0.1.1** (2026-12-05, published by the user from branch `fix-v0.1.1`, then fast-forwarded into `main` and the branch deleted): fixes the memory kept after closing (glibc arena fragmentation: fixed `M_MMAP_THRESHOLD` + `malloc_trim` after teardown; Photo Wall / Classic / Shifting Tiles / Masonry stay at ~125 MB after 4 cycles each, v0.1.0 kept 300–580 MB) and the English catalog (fuzzy msgmerge matches; `msgmerge --no-fuzzy-matching`, `make check-po` in `make lint`). See `CHANGELOG.md`. Measure with `make mem-check`.

**Release v0.1.2** (2026-12-24, published by the user from `main` @ `60a55fb`; the repository is public now and the published packages match these checksums): Shifting Tiles repaints whole frames while a tile flips (no black bands) and its cells meet on whole device pixels (no black lines). See `CHANGELOG.md`. Packages built with `make deb-container` / `make rpm-container` (glibc ≤ 2.35): `your-screen-saver_0.1.2-1_amd64.deb` (SHA-256 `2f400abac75d41b0ad6470c6a478b218701ee375e1b6f56e85db34e23ea09d85`) and `your-screen-saver-0.1.2-1.x86_64.rpm` (SHA-256 `398b57c626f91e2b9d74f3b5aa172bec6a6d7d9e7570df0c692b5a40edf5c74e`).

**Test photos:** all manual tests and previews use `/mnt/XFiles/CloudFiles/Mega/Wallpapers` (1,880 photos, 4.3 GB, JPG/JPEG/PNG, no subfolders), set in the dev GSettings (`source-mode=folder`, `folder-path`). It is also the large-folder stress test: unlimited folder mode, fast first photo, no memory growth. The schema default stays `''` (= the user's Pictures folder) because the package is public.

Next (after v0.1.2): remaining GSK cost is rotation: a rotated (or 3D) item is drawn through a fresh offscreen image every frame (perf: ~40 % of the render thread in amdgpu ioctls, vkCreateImage/vkDestroyImage); Floating, Vintage Prints and Tunnel tilt their photos, Photo Wall no longer does (user's choice); Preview launched from prefs showed only on eDP-1, not HDMI-1; try the multi-select "Add photos" dialog by hand; check that prefs lists the new styles and not Reflections; test the packages on real Ubuntu 24.04 and Fedora systems.

## Architecture: Rust app plus a minimal helper extension
- **Everything in Rust** (one `your-screen-saver` binary): idle daemon, photo loading and decoding, rendering and animation, preferences.
- **JS helper extension (~100 lines)** `yourscreensaver-helper@juanfer-rg.github.io`: it only finds the screensaver window (by app_id) and puts it **on top of everything with focus** (`make_above()` + `Main.activateWindow`). Reason: on Wayland, Mutter blocks focus stealing, so a window opened by a daemon without user interaction ends up **below the active window**. The API surface is minimal, so the risk across GNOME 46–50 is low.
- Without the extension the app runs in "best effort" mode, and the preferences warn that the helper is not active.

### Technologies
| Layer | Technology | Why |
|---|---|---|
| UI + rendering | **gtk4-rs + libadwaita-rs** (features `v4_14` / `v1_5`, so it builds and runs on Ubuntu 24.04) | GPU rendering through GSK (GL/Vulkan), HiDPI, multi-monitor, native look |
| Animation | Custom `SaverCanvas` widget with `snapshot()` + `add_tick_callback` (frame clock) | GPU transforms: `gsk::Transform` (translate/scale/rotate/`perspective`+`rotate_3d` for flips), opacity, `append_outset_shadow`, `push_mask` with a gradient for Reflections. No relayout |
| Decoding | **image** (+ zune-jpeg) on a **rayon** pool, SIMD resizing with **fast_image_resize** to the monitor size → `gdk::MemoryTexture` | Multi-core and faster than gdk-pixbuf; pre-scaled textures keep RAM/VRAM low. Preloads the next 2. EXIF orientation with **kamadak-exif**. Optional HEIC through libheif-rs (feature) |
| Folder scanning | **jwalk** (parallel) on a separate thread, streaming paths through a channel | Huge folders without blocking; the slideshow starts with the first photos found |
| D-Bus | **zbus** (async) | `org.gnome.Mutter.IdleMonitor` (AddIdleWatch / AddUserActiveWatch / WatchFired), `org.gnome.SessionManager.IsInhibited(8)` (videos), `org.gnome.ScreenSaver.Lock` + `ActiveChanged` |
| Keyboard | `gdk::Toplevel::inhibit_system_shortcuts()` | Blocks Super/Alt+Tab (GNOME asks for permission once) |
| Settings | **GSettings** (gio-rs) with its own schema | Live changes between the preferences and the daemon |
| Startup | **systemd --user** unit (`graphical-session.target`) + autostart `.desktop` as a fallback | Automatic start and restart |
| i18n | **gettext-rs**, `po/es.po`, `po/en.po` | |
| Packages | **cargo-deb** (.deb) and **cargo-generate-rpm** (.rpm); installs the binary, schema, .desktop, service, icons, translations and the extension in `/usr/share/gnome-shell/extensions/` | |

Expected performance: ~0 CPU while waiting (D-Bus signals only, no polling); 60 fps in every style; memory ≈ GTK baseline + live textures (a 4K RGBA photo ≈ 33 MB, at most 3 kept per monitor; Photo Wall and Shifting Tiles use small thumbnails).

## Layout
```
Cargo.toml                 deps + [package.metadata.deb] + [package.metadata.generate-rpm]
src/main.rs                CLI: `daemon` | `preview` | `prefs` (prefs by default)
src/daemon.rs              zbus: idle watch, inhibitors, lock, start/stop cycle
src/settings.rs            typed GSettings wrapper
src/source.rs              PhotoSource: folder (recursive or not, no limit) | files (≤100), extension filter, shuffle
src/loader.rs              rayon decoding + resize + EXIF → MemoryTexture, small LRU cache
src/saver/window.rs        one gtk::Window per gdk::Monitor (`fullscreen_on_monitor`), hidden cursor, exit on key/click/scroll/movement above a threshold
src/saver/canvas.rs        SaverCanvas (snapshot + tick), custom easing
src/saver/clock.rs         clock overlay (pango), 12/24h
src/styles/mod.rs          trait Style { fn advance(&mut self, t, &mut Scene); fn on_photo(...) } + registry
src/styles/{classic,ken_burns,windows_photos,floating,reflections,photo_wall,shifting_tiles,vintage_prints,sliding_panels}.rs
src/prefs/                 Adw window: Source / Style / General pages
data/io.github.juanfer_rg.YourScreenSaver.gschema.xml, .desktop, .service, icons
helper-extension/          metadata.json (shell-version 46–50), extension.js
po/                        es.po, en.po, POTFILES
Makefile                   build, run, test, lint (clippy+fmt), install-dev, deb, rpm, logs
tests/source.rs            tempdir: recursive or not, filters, 100 cap in files mode, no cap in folder mode
```

## Stages (each one in its own child session)
The folder was not a git repository: Stage 1 runs `git init` and makes the first commit, so every child session worked in its **own worktree/branch** (Stages 1–6 and v0.1.1 only; since then everything is done on `main`). When a stage is done its diff is reviewed and tested, and (with the user's OK) merged into `main` before the stages that depend on it start.

```
Stage 1 ──┬─> Stage 2 ──┬─> Stage 3 ──┐
          │             └─> Stage 5 ──┼─> Stage 6
          └─> Stage 4 ────────────────┘
```
(2 and 4 run in parallel; then 3 and 5 in parallel.)

### Stage 1: Project base
`git init`, `Cargo.toml` (gtk4 `v4_14`, libadwaita `v1_5`, zbus, image, rayon, fast_image_resize, jwalk, kamadak-exif, gettext-rs), `src/main.rs` with empty `daemon|preview|prefs` subcommands, `src/settings.rs`, the full GSettings schema, `src/source.rs` + `tests/source.rs`, i18n skeleton (`po/`), `Makefile` (build/run/test/lint/install-dev), `.gitignore`, initial README.
**Done when:** `cargo build`, `cargo test`, `cargo clippy -D warnings` and `glib-compile-schemas --strict data/` pass; the tests cover recursive or not, filters, the 100 cap in files mode and no cap in folder mode.

### Stage 2: Screensaver engine + base styles
`src/loader.rs` (rayon + resize + EXIF + cache), `src/saver/{window,canvas,clock}.rs`, `src/styles/mod.rs` (`Style` trait + registry), the **Classic, Ken Burns and Photos (Windows 11)** styles, clock, exit on input, multi-monitor, `your-screen-saver preview [--style X]`.
**Done when:** `cargo run -- preview` shows the configured photos full screen on every monitor, smoothly, with the clock, and exits on key/mouse input; with 0 photos it shows black + clock.

### Stage 3: Advanced styles (after 2)
`src/styles/{floating,reflections,photo_wall,shifting_tiles,vintage_prints,sliding_panels}.rs` on top of the Stage 2 trait; small thumbnails for Photo Wall and Shifting Tiles.
**Done when:** `preview --style <each one>` runs smoothly without memory growth after several minutes; a failing style falls back to Classic.

### Stage 4: Preferences (in parallel with 2)
`src/prefs/` with Adw: Source page (folder/subfolders/individual photos ≤100 with thumbnails, counter, Toast), Style page (list, shuffle, speed, Preview button that launches `preview`), General page (minutes, clock, password + grace period, warning about GNOME's `idle-delay`, extension warning/button), `.desktop` + icon.
**Done when:** `cargo run -- prefs` saves everything to GSettings (verifiable with `gsettings list-recursively`) and never allows more than 100 photos.

### Stage 5: Daemon + GNOME integration (after 2)
`src/daemon.rs` with zbus: IdleMonitor (AddIdleWatch/AddUserActiveWatch), `SessionManager.IsInhibited(8)`, `ScreenSaver.Lock`/`ActiveChanged`, `inhibit_system_shortcuts`, reload when `idle-minutes` changes; `data/yourscreensaver.service` (systemd --user); `helper-extension/` (make_above + activate the window by app_id, shell-version 46–50); enabling the extension through `org.gnome.Shell.Extensions.EnableExtension`.
**Done when:** with `idle-minutes=1` it starts on its own, appears above an active window, does not start during a full-screen video, and locks on exit when configured.

### Stage 6: Packaging and wrap-up (after all)
`cargo-deb` and `cargo-generate-rpm` metadata (binary, schema, .desktop, service, icons, translations, extension in `/usr/share/gnome-shell/extensions/`), `postinst`/`postrm` (schemas, `systemctl --global enable`), complete es/en translations, README with installation/uninstallation and notes for 24.04/Fedora, `make deb` / `make rpm`.
**Done when:** the .deb installs here (26.04), after logging back in the service runs and the extension is enabled when the app is opened; uninstalling cleans everything up.

## Behavior
1. Daemon: `AddIdleWatch(idle-minutes*60000)` → when it fires, if there is no inhibitor and the session is not locked, open the screensaver windows.
2. Windows: one per monitor, `inhibit_system_shortcuts`, the extension raises and focuses them. Scanning the source starts and the style begins with the first photo (no photos: black + clock).
3. Any input → fade out and close. If `require-password` is set and the grace period has passed → `org.gnome.ScreenSaver.Lock`.
4. If GNOME locks or blanks the screen (`ActiveChanged=true`), the windows close and the textures are freed.
5. Preview: `your-screen-saver preview` (button in the preferences) uses the selected style.

## GSettings
`source-mode` (folder|files), `folder-path`, `recursive`, `files` (as, ≤100), `style`, `shuffle`, `speed` (slow|medium|fast), `idle-minutes` (1–60, 0 = never), `show-clock`, `clock-24h`, `require-password`, `password-grace-seconds`.

## Preferences (Adw)
- **Source**: ComboRow Folder/Individual photos; `gtk::FileDialog::select_folder`; SwitchRow "Include subfolders"; `open_multiple` with an image filter, list with thumbnails, "N/100" counter, remove one/all, Toast when truncating to 100.
- **Style**: list of styles with descriptions, shuffle, speed, Preview button.
- **General**: start after N minutes, clock + format, password + grace period; warnings if `org.gnome.desktop.session idle-delay` is shorter than the screensaver delay or if the helper extension is not active (with a button to enable it).

## Installation experience (a single package)
1. The user installs **one** `.deb` / `.rpm` (App Center/Software with a double click, or `apt install ./…deb` / `dnf install ./…rpm`). The package contains the app and the helper extension.
2. `postinst` enables the user service globally (`systemctl --global enable yourscreensaver.service`) and compiles the schemas.
3. Log out and back in **once** (GNOME on Wayland only detects new extensions at login).
4. The first time "YourScreenSaver" is opened, the app enables the extension through D-Bus `org.gnome.Shell.Extensions.EnableExtension` (no need to open the Extensions app) and shows the assistant to pick photos. If the user disables it later, the preferences show a warning with an "Enable" button.
5. Uninstalling the package removes the app, the service and the extension.

## Build requirements
Stable Rust through rustup (Ubuntu 24.04's rustc is old), `libgtk-4-dev`, `libadwaita-1-dev`, `gettext`. For the .deb to work on both 24.04 and 26.04, build against GTK 4.14/Adw 1.5 (features), ideally in an ubuntu:24.04 container, and in a fedora container for the .rpm (permission will be requested to install tools).

## Verification
1. `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test` (photo source).
2. `glib-compile-schemas --strict data/`.
3. `make install-dev` (schema in `~/.local/share/glib-2.0/schemas`, extension symlinked), `cargo run -- prefs`: pick a folder and photos (test the 100 cap), `cargo run -- preview` with every style using `/mnt/XFiles/CloudFiles/Mega/Wallpapers`; check the clock, multi-monitor, exit, smooth fps.
4. `cargo run -- daemon` with `idle-minutes=1`: starts on its own after inactivity, does not start during a full-screen video, appears above an active window (with the extension) and locks on exit when configured.
5. `make deb` / `make rpm`; install the .deb locally (Ubuntu 26.04) and check the systemd service. Ubuntu 24.04 and Fedora cannot be tested here: documented in the README.

## Implementation notes (Stage 1)
- `image` is built with decoders only (jpeg, png, webp, gif, bmp, tiff, rayon); the default AVIF encoder (rav1e) is left out. HEIC/AVIF pass the extension filter but still need a decoder (Stage 2).
- Folder shuffle is done in batches while scanning (16, then 256, flushed after 250 ms); the player should pick randomly among the photos received so far. Without shuffle, folder entries are sorted by name.
- Files mode drops missing files, unsupported extensions and duplicates first, then caps at 100.
- xgettext 0.23 has no Rust parser: `make pot` reads `.rs` files as C.
- Schema defaults chosen: `recursive=true`, `shuffle=true`, `speed=medium`, `idle-minutes=5`, `show-clock=false`, `clock-24h=true`, `require-password=false`, `password-grace-seconds=5` (0–3600), `folder-path=''` (= the Pictures folder).

## Implementation notes (Stage 5)
- `src/daemon.rs`: `Daemon<S: Session, V: Saver>` is the state machine (unit tested with mocks); `run()` wires it to zbus 6 on the glib main loop (D-Bus signals → `futures_channel::mpsc` → one event at a time). zbus' own runtime drives the socket from a helper thread; there is no polling anywhere.
- Mutter idle watches are **persistent**: `WatchFired` comes again every time the user goes idle, so the watch is only registered again when `idle-minutes` changes (0 removes it) or the IdleMonitor gets a new owner. While gnome-session's idle flag is inhibited (videos, `gnome-session-inhibit --inhibit idle`, Wayland idle-inhibit, Claude's "keep awake" option…) Mutter does not fire idle watches at all and re-arms them from the moment the inhibitor goes away (verified: start 60 s after the inhibitor ended). The daemon still checks `IsInhibited(8)` and, if inhibited, keeps a pending start until `InhibitorRemoved` or user activity (`AddUserActiveWatch`).
- Single instance: the gtk::Application is `NON_UNIQUE` with `APP_ID` (the windows keep the Wayland app id the helper looks for) and the daemon owns the D-Bus name `io.github.juanfer_rg.YourScreenSaver.Daemon` (`DO_NOT_QUEUE`); a second daemon exits 0. Outside GNOME (no `org.gnome.Mutter.IdleMonitor`) it exits 2, which the unit lists in `RestartPreventExitStatus`.
- Lock: on `ExitReason::Dismissed`, if `require-password` and the screensaver ran ≥ `password-grace-seconds` → `org.gnome.ScreenSaver.Lock`. `ActiveChanged(true)` → `SaverHandle::stop()` (no second lock).
- Autostart fallback `data/io.github.juanfer_rg.YourScreenSaver.Daemon.desktop`: `X-GNOME-Autostart-Phase=Applications` makes systemd-xdg-autostart-generator skip it and `X-GNOME-HiddenUnderSystemd=true` hides it from gnome-session under systemd, so it only runs in non-systemd GNOME sessions; the D-Bus name prevents duplicates anyway.
- Helper extension: tracks windows whose gtk app id / wm_class is `APP_ID` and only acts while they are **full screen** (the preferences window shares the app id). Uses `display::window-created`, `ShellWM::map` (the app id is often unknown at creation on Wayland), `notify::focus-window/fullscreen/minimized/above`; raises in an idle callback. Shell APIs used are the window-menu ones (`make_above`, `stick`, `is_above`…), present in 46–50.
- `src/shell_ext.rs` (for Stage 4): `ShellExtensions::session()/new(&conn)`, `helper_status()`, `enable_helper()`, `enable_user_extensions()`, `helper_changes()` (stream), `shell_version()`; `HelperStatus { state: Option<ExtensionState>, enabled, error, user_extensions_enabled }` with `is_active()`, `needs_relogin()`, `can_enable()`, `describe()`. CLI: `your-screen-saver helper [--enable]`.
- `make install-dev` symlinks `helper-extension/` from the checkout it runs in: run it again from `main` after merging.
- GNOME Shell logs `Buggy client (io.github.juanfer_rg.YourScreenSaver) committed initial non-empty content without acknowledging configuration` when the windows open (Stage 2 window code; Mutter works around it, nothing visible).

## Implementation notes (Stage 4)
- `src/prefs/`: `mod.rs` (adw::Application, unique, + PreferencesWindow), `source_page.rs`, `style_page.rs`, `general_page.rs`, `thumbnails.rs` (GNOME thumbnail cache `~/.cache/thumbnails/*/md5(uri).png`, else a 96 px decode with `loader::decode` on one background thread), `logic.rs` (pure: `merge_files` dedup + 100 cap, `blanks_before_saver`, style names/descriptions and `STYLE_ORDER`), `ui_tests.rs` (needs a display: `GSETTINGS_SCHEMA_DIR=data cargo test --lib -- --ignored --test-threads=1 prefs`).
- The folder counter polls `PhotoSource::scan()` every 100 ms (1,880 Wallpapers photos counted without blocking); changing the folder or the subfolder switch restarts it, dropping the old scan cancels it.
- New schema key `helper-auto-enabled` (b, internal): set once the first run has tried to enable the helper, so turning it off later is respected. Only `EnableExtension` is called automatically, never GNOME's global "Extensions" switch (the "Enable" button does both). Guarded with `has_key` in case an older schema is installed.
- `data/io.github.juanfer_rg.YourScreenSaver.desktop` (validated) and icons in `data/icons/hicolor/{scalable,symbolic}/apps/`. `po/POTFILES` lists the new files; `make pot` only extracts `.xml`/`.rs`, so the `.desktop` needs a `-L Desktop` pass in Stage 6. The `.po` files were not touched: the new strings show in English until Stage 6.
- AT-SPI on GTK 4 exposes no actions for check buttons, combo rows or file-chooser selection, so those were tested with `ui_tests.rs` instead of from outside.


## Implementation notes (Stage 6)
- Packaging metadata in `Cargo.toml` (`[package.metadata.deb]`, `[package.metadata.generate-rpm]`); maintainer scripts in `packaging/deb/` (postinst/prerm/postrm) and `packaging/rpm/` (post/postun). They compile schemas, refresh the icon cache and `systemctl --global enable|disable` the user unit; disabling happens only on real removal, never on upgrade.
- Dependencies are explicit (`auto-req = "no"` for the rpm, no `$auto` for the deb) because automatic ones list the build host's sonames and versions.
- `make deb-container` / `make rpm-container` build inside ubuntu:24.04 / fedora:$(FEDORA) with their own `target/<distro>/` toolchain and build dirs. A host build on 26.04 needs glibc 2.43, so release packages must come from the containers.
- `.desktop` files are translated at build time with `msgfmt --desktop` into `target/desktop/`; the autostart fallback goes to `/etc/xdg/autostart/` (conffile).
- `make pot` now has a `-L Desktop` pass; `make po` drops obsolete entries. The Rust `\` line continuation in a gettext string made xgettext (C parser) keep the indentation in the msgid, so that string is now on one line.
- The command is `your-screen-saver` and the app grid shows “Your Screen Saver”; the package is `your-screen-saver` too; the crate, service, gettext domain and app id keep the `yourscreensaver` / `YourScreenSaver` spelling.
- Memory (v0.1.1): `memory::tune_allocator()` runs first in `main` (fixed 1 MiB mmap threshold, so photo buffers are unmapped when freed) and `saver::State::finish` calls `memory::trim()` 1 s after the windows close. Rust objects (state, players, canvases, windows) were already dropped on close in v0.1.0; the RSS was free memory glibc could not return. The ~77 MB above the pre-window baseline is GTK/GL/Mesa initialization, the same with the cairo, gl and vulkan renderers. `tests/memory.rs` fails without the tuning (3 → 188 MB).
- Rendering (v0.1.1): `make perf-check` / `scripts/perf-check.sh`. A/B on the AMD Renoir (GPU %, main-thread %, decode %): changes were within noise except Tunnel decode 48 → 39 and GPU 38 → 35, Photo Wall decode 68 → 51, Floating GPU 45 → 39. A per-item radial gradient with 13 stops was *slower* than the shadow (GSK splits many-stop gradients), hence the glow texture. Shadows and layer blur measured cheap except Tunnel's glow; removing clips did not help.
- GSK findings (v0.1.1, perf with `kernel.perf_event_paranoid=1`): any transform node over a clipped/rounded item, even a plain scale, made GSK use an offscreen per frame. `canvas::bake_affine` applies scale + translation to the item geometry instead; rotations keep their node. Photo Wall dropped its tilt and draws the wall in screen coordinates. Clips, item opacity, shadows and layer blur measured cheap.
- `make po` no longer fuzzy-matches; en.po is rebuilt with `msgen`; `po/check-po.sh` (`make check-po`) fails on fuzzy entries and on en.po msgstr ≠ msgid.
- Uninstalling does not stop a daemon that is already running; it exits at logout (documented in the README).
