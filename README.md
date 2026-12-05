# YourScreenSaver

A macOS-style photo screensaver for GNOME.

GNOME blanks and locks the screen, but it has no screensaver. YourScreenSaver fills that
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
[Releases](https://github.com/juanfer-rg/your-screen-server-gnome/releases) page and
install it.

On Ubuntu or Debian:

```bash
sudo apt install ./yourscreensaver_*.deb
```

On Fedora:

```bash
sudo dnf install ./yourscreensaver-*.rpm
```

Then log out and back in once. Open **YourScreenSaver** from the app grid to pick your
photos and a style.

### Why a GNOME Shell extension is included

On Wayland, an application cannot bring its own window in front of the one you are using.
The package therefore ships a tiny helper extension whose only job is to raise the
screensaver window above everything else. YourScreenSaver enables it for you the first time
you open it. If you turn it off, the preferences window shows a button to turn it back on.

## Usage

```text
yourscreensaver            Open the preferences window
yourscreensaver preview    Show the screensaver now (--style <id> to try another style)
yourscreensaver daemon     Watch for inactivity (started automatically at login)
yourscreensaver helper     Show whether the helper extension is active (--enable to turn it on)
```

The screensaver closes as soon as you press a key, click, scroll or move the mouse.

The settings are stored in GSettings, so they can also be changed from a terminal:

```bash
gsettings list-recursively io.github.juanfer_rg.YourScreenSaver
```

## Uninstallation

Remove the `yourscreensaver` package with `sudo apt remove yourscreensaver` or
`sudo dnf remove yourscreensaver`. This removes the application, its background service and
the helper extension.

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

## Translations

Translations live in `po/`. To add a language, add its code to `po/LINGUAS` and run
`make po`. Then translate the new `po/<lang>.po` file.
