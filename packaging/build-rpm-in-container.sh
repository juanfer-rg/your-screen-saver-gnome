#!/bin/bash
# Builds the .rpm inside a Fedora container (see `make rpm-container`), so the
# binary links against Fedora's glibc and libraries instead of the host's.
# The build uses its own target directory so it never mixes with host builds.
set -euo pipefail

dnf install -y -q gcc make pkgconf-pkg-config gettext gtk4-devel libadwaita-devel \
    glib2-devel rustup >/dev/null

export CARGO_HOME=/src/target/fedora/cargo-home
export RUSTUP_HOME=/src/target/fedora/rustup-home
export CARGO_TARGET_DIR=/src/target/fedora/build
export PATH="$CARGO_HOME/bin:$PATH"
if ! command -v cargo >/dev/null; then
    rustup-init -y -q --profile minimal --no-modify-path
fi

make mo desktop
glib-compile-schemas --strict --dry-run data/
cargo build --release --locked
command -v cargo-generate-rpm >/dev/null || cargo install --locked cargo-generate-rpm
mkdir -p dist
cargo generate-rpm --target-dir "$CARGO_TARGET_DIR" -o dist/
