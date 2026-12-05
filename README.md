# Your Screen Saver

A macOS-style photo screensaver for GNOME.

GNOME blanks and locks the screen, but it has no screensaver. Your Screen Saver fills that
gap: after a few minutes of inactivity it turns your screens into a slideshow of your own
photos, with the styles and options you know from macOS.

## Features

- **Your photos:** a whole folder (optionally including subfolders, with no limit on the
  number of photos) or up to 100 hand-picked photos.
- **Styles:** Classic, Ken Burns, Photos (Windows 11), Floating, Tunnel, Cube, Board,
  Photo Wall, Shifting Tiles, Vintage Prints and Sliding Panels.
- **Options:** start after 1–60 minutes of inactivity, shuffle, slow/medium/fast speed,
  live preview, an optional clock, and asking for your password when you come back.
- **Smart:** does not start while a video is playing full screen, and gets out of the way
  when GNOME locks or turns off the screen.
- **Native:** GPU-accelerated rendering with GTK 4, HiDPI and multi-monitor support, and a
  libadwaita preferences window.
- **Languages:** English and Spanish.

Supported formats: JPEG, PNG, WebP, GIF, BMP and TIFF.

## Requirements

- GNOME 46 or later on Wayland, for example Ubuntu 24.04, Ubuntu 26.04 or Fedora 40 and
  later.

## Installation

Download the package for your distribution from the
[Releases](https://github.com/juanfer-rg/your-screen-saver-gnome/releases) page and
install it. A single package contains the application, its background service and the
helper GNOME Shell extension.

> **No release has been published yet.** Until the first one is out, build the packages
> yourself as described in [Building from source](#building-from-source) (`make
> deb-container` or `make rpm-container`) and install the file from `dist/`.

On Ubuntu (24.04 or later) or Debian, open the `.deb` with App Center, or run:

```bash
sudo apt install ./your-screen-saver_*.deb
```

On Fedora (40 or later):

```bash
sudo dnf install ./your-screen-saver-*.rpm
```

The package compiles the GSettings schema and enables the `yourscreensaver.service` systemd
user service for every user (`systemctl --global enable`).

**Then log out and back in once.** GNOME Shell on Wayland only discovers new extensions at
login, and the service starts with your next graphical session. After that, open
**Your Screen Saver** from the app grid to pick your photos and a style.

### Why a GNOME Shell extension is included

On Wayland, an application cannot bring its own window in front of the one you are using.
The package therefore ships a tiny helper extension
(`yourscreensaver-helper@juanfer-rg.github.io`, installed in
`/usr/share/gnome-shell/extensions/`) whose only job is to raise the screensaver window
above everything else.

You do not need the Extensions app: the first time you open Your Screen Saver after logging
back in, it enables the helper for you through GNOME Shell's D-Bus interface. If you turn it
off later, the **General** page of the preferences shows a warning with an **Enable** button.
You can also check it from a terminal with `your-screen-saver helper` (add `--enable` to turn
it on). Without the helper the screensaver still works, but it may open behind the active
window.

### Tested platforms

The packages were built and tested on Ubuntu 26.04 (GNOME 50, Wayland, two monitors).
Ubuntu 24.04 (GNOME 46) and Fedora (GNOME 46–50) are supported targets that could not be
tested on real hardware yet: the binary only uses GTK 4.14 and libadwaita 1.5 APIs and the
helper extension declares GNOME Shell 46–50, but please report any problem you find there.

## Usage

```text
your-screen-saver            Open the preferences window
your-screen-saver preview    Show the screensaver now (--style <id> to try another style)
your-screen-saver daemon     Watch for inactivity (started automatically at login)
your-screen-saver helper     Show whether the helper extension is active (--enable to turn it on)
```

The screensaver closes as soon as you press a key, click, scroll or move the mouse.

The settings are stored in GSettings, so they can also be changed from a terminal:

```bash
gsettings list-recursively io.github.juanfer_rg.YourScreenSaver
```

## Uninstallation

On Ubuntu or Debian:

```bash
sudo apt remove your-screen-saver
```

On Fedora:

```bash
sudo dnf remove your-screen-saver
```

This removes the application, the helper extension and the schema, and disables the
service for every user. A daemon that is already running stops when you log out (or run
`systemctl --user stop yourscreensaver.service`). Your settings stay in your user's dconf
database; remove them with `gsettings reset-recursively io.github.juanfer_rg.YourScreenSaver`
before uninstalling if you want a clean slate.

## Building from source

You need a recent stable Rust toolchain from [rustup](https://rustup.rs) and the GTK 4
(4.14 or later) and libadwaita (1.5 or later) development files.

On Ubuntu or Debian:

```bash
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev gettext
```

On Fedora:

```bash
sudo dnf install gcc pkgconf-pkg-config gtk4-devel libadwaita-devel gettext
```

Then build and run the tests:

```bash
make build
make test
```

### Development

`make install-dev` installs the GSettings schema for your user and symlinks
`helper-extension/` into `~/.local/share/gnome-shell/extensions/`. GNOME Shell on Wayland
only discovers new extensions at login, so log out and back in once, then run
`make ext-enable`.

`make daemon` runs the idle daemon in the foreground with the development schema (only one
daemon runs per session). `make logs` follows the systemd service and GNOME Shell's log,
where the helper extension reports errors.

### Packages

```bash
make deb    # dist/your-screen-saver_<version>-1_amd64.deb
make rpm    # dist/your-screen-saver-<version>-1.x86_64.rpm
```

Both targets build the release binary, compile the translations and merge them into the
`.desktop` files, and install `cargo-deb` / `cargo-generate-rpm` with `cargo install` if
they are missing. The packaging metadata lives in `Cargo.toml`
(`[package.metadata.deb]` and `[package.metadata.generate-rpm]`) and the maintainer scripts
in `packaging/`.

A package links against the C libraries of the system it is built on, so build each one on
the oldest system it has to run on:

- `make deb-container` builds the `.deb` in an `ubuntu:24.04` container (podman or docker),
  so the same package installs on Ubuntu 24.04 and 26.04. A `.deb` built directly on 26.04
  needs 26.04's glibc.
- `make rpm-container` builds the `.rpm` in a Fedora container (`FEDORA=42` by default;
  pass another release with `make rpm-container FEDORA=41`).

The containers keep their toolchain and build files in `target/ubuntu-24.04/` and
`target/fedora/`, so they never mix with your host build.

## License

Your Screen Saver is free software, released under the GNU General Public License, version 3
or (at your option) any later version. See [LICENSE](LICENSE).

## Translations

Translations live in `po/`. To add a language, add its code to `po/LINGUAS` and run
`make po`. Then translate the new `po/<lang>.po` file.
