#!/bin/bash
# Builds the .deb inside an ubuntu:24.04 container (see `make deb-container`).
# Linking against Ubuntu 24.04's glibc, GTK 4.14 and libadwaita 1.5 gives a
# package that also runs on newer releases such as 26.04.
# The build uses its own target directory so it never mixes with host builds;
# cargo-deb maps the `target/release/` asset paths to it.
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends \
    build-essential pkg-config curl ca-certificates gettext \
    libgtk-4-dev libadwaita-1-dev libglib2.0-dev-bin >/dev/null

export CARGO_HOME=/src/target/ubuntu-24.04/cargo-home
export RUSTUP_HOME=/src/target/ubuntu-24.04/rustup-home
export CARGO_TARGET_DIR=/src/target/ubuntu-24.04/build
export PATH="$CARGO_HOME/bin:$PATH"
if ! command -v cargo >/dev/null; then
    curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal --no-modify-path
fi

make mo desktop
glib-compile-schemas --strict --dry-run data/
cargo build --release --locked
command -v cargo-deb >/dev/null || cargo install --locked cargo-deb
mkdir -p dist
cargo deb --no-build -o dist/
