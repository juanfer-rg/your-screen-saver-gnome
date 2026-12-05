APP_ID      := io.github.juanfer_rg.YourScreenSaver
DOMAIN      := yourscreensaver
VERSION     := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
SCHEMA      := data/$(APP_ID).gschema.xml
SCHEMA_DIR  := $(HOME)/.local/share/glib-2.0/schemas
LOCALE_DIR  := $(CURDIR)/target/locale
POT         := po/$(DOMAIN).pot
LINGUAS     := $(shell grep -v '^\#' po/LINGUAS)
POTFILES    := $(shell grep -v '^\#' po/POTFILES)
STYLE       ?=
EXT_UUID    := yourscreensaver-helper@juanfer-rg.github.io
EXT_DIR     := $(HOME)/.local/share/gnome-shell/extensions/$(EXT_UUID)
UNIT        := yourscreensaver.service

# Development runs use the schema compiled in data/ and the .mo files in target/locale,
# so nothing has to be installed system-wide.
DEV_ENV     := GSETTINGS_SCHEMA_DIR=$(CURDIR)/data YOURSCREENSAVER_LOCALEDIR=$(LOCALE_DIR)

.PHONY: build run preview daemon test lint ext-lint fmt schemas install-dev uninstall-dev ext-enable ext-disable \
	mem-check perf-check logs pot po check-po mo desktop release deb rpm deb-container rpm-container clean

build:
	cargo build

## Open the preferences (default subcommand).
run: schemas mo
	$(DEV_ENV) cargo run -- prefs

## Preview the screensaver; pick a style with `make preview STYLE=ken-burns`.
## Release build: a debug build of our crate draws slower and makes the
## GPU look much busier than the installed package (Masonry: 54 % vs 30 %).
preview: schemas mo
	$(DEV_ENV) cargo run --release -- preview $(if $(STYLE),--style $(STYLE))

## Run the idle daemon in the foreground with the dev schema (Ctrl+C to stop).
## Only one daemon runs per session: stop the service first if it is running.
daemon: schemas mo
	$(DEV_ENV) cargo run -- daemon

test:
	cargo test

lint: check-po
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings

## Memory regression check: opens and closes the screensaver CYCLES times with
## each style in MEM_STYLES (full screen, closes by itself; input closes a cycle
## early) and logs the RSS after every close. It should stay flat, near the
## first value, instead of growing towards the peak.
CYCLES     ?= 4
SECONDS    ?= 15
MEM_STYLES ?= photo_wall classic shifting_tiles masonry
mem-check: schemas
	cargo build --release
	@for style in $(MEM_STYLES); do echo "== $$style"; \
		$(DEV_ENV) ./target/release/your-screen-saver preview --style $$style \
			--cycles $(CYCLES) --seconds $(SECONDS) 2>&1 | grep -E 'baseline|after cycle'; done

## Rendering cost per style: GPU busy % (AMD sysfs), CPU % of the main
## (rendering) thread and of the decoding threads, and fps. Full screen, each
## style closes by itself; pick styles with `make perf-check STYLE="tunnel cube"`.
## Each style runs PERF_SECONDS (default 90: ~17 min for all of them).
PERF_SECONDS ?= 90
perf-check: schemas
	cargo build --release
	$(DEV_ENV) SECONDS_PER_STYLE=$(PERF_SECONDS) scripts/perf-check.sh $(STYLE)

## Optional: ESLint over the helper extension (helper-extension/eslint.config.js).
## Uses $(ESLINT) if set, otherwise `npx eslint@9` (downloads it once).
ESLINT ?= npx --yes eslint@9
ext-lint:
	cd helper-extension && $(ESLINT) extension.js

fmt:
	cargo fmt

## Validate and compile the schema in place (data/gschemas.compiled, git-ignored).
schemas:
	glib-compile-schemas --strict data/

## Install the schema for the current user so plain `cargo run` and gsettings work,
## and symlink the helper extension into ~/.local/share/gnome-shell/extensions.
install-dev:
	@mkdir -p $(SCHEMA_DIR)
	install -m 644 $(SCHEMA) $(SCHEMA_DIR)/
	glib-compile-schemas $(SCHEMA_DIR)
	@echo "Schema installed. Try: gsettings list-recursively $(APP_ID)"
	@mkdir -p $(dir $(EXT_DIR))
	@if [ -e "$(EXT_DIR)" ] && [ ! -L "$(EXT_DIR)" ]; then \
		echo "$(EXT_DIR) exists and is not a symlink; remove it first"; exit 1; fi
	ln -sfn "$(CURDIR)/helper-extension" "$(EXT_DIR)"
	@echo "Extension linked. On Wayland, log out and back in once, then run: make ext-enable"

uninstall-dev:
	rm -f $(SCHEMA_DIR)/$(APP_ID).gschema.xml
	glib-compile-schemas $(SCHEMA_DIR)
	@if [ -L "$(EXT_DIR)" ]; then rm -f "$(EXT_DIR)"; fi

## Enable the helper extension (GNOME Shell must have seen it: log in again after install-dev).
ext-enable:
	gnome-extensions enable $(EXT_UUID)
	@gnome-extensions info $(EXT_UUID)

ext-disable:
	gnome-extensions disable $(EXT_UUID)

## Follow the daemon's service and GNOME Shell (the helper extension logs there).
logs:
	journalctl --user -f -o short-precise -u $(UNIT) -u 'org.gnome.Shell@*.service'

## Extract translatable strings into po/yourscreensaver.pot.
## xgettext 0.23 has no Rust parser; the C one handles gettext("…") calls fine.
pot:
	xgettext --from-code=UTF-8 --package-name=$(DOMAIN) --package-version=$(VERSION) \
		--msgid-bugs-address= -o $(POT) $(filter %.xml,$(POTFILES))
	xgettext -j --from-code=UTF-8 -L C -k -kgettext -kngettext:1,2 -kpgettext:1c,2 \
		--add-comments=Translators -o $(POT) $(filter %.rs,$(POTFILES))
	xgettext -j --from-code=UTF-8 -L Desktop -o $(POT) $(filter %.desktop,$(POTFILES))

## Merge the template into every po/<lang>.po (creating the ones listed in LINGUAS that are missing).
## No fuzzy matching: a guessed translation of a *different* string is worse than
## none (v0.1.0 shipped "Photo Wall" as "Photo folder"). New strings stay untranslated.
## en.po is regenerated from the template so every msgstr equals its msgid.
po: pot
	@for lang in $(LINGUAS); do \
		if [ "$$lang" = en ] && [ -f po/en.po ]; then \
			echo "msgen en"; awk '{ print } /^$$/ { exit }' po/en.po > po/en.po.tmp; \
			msgen $(POT) | awk 'body { print } /^$$/ { body = 1 }' >> po/en.po.tmp; \
			mv po/en.po.tmp po/en.po; \
			msgmerge -q -U --no-fuzzy-matching --backup=none po/en.po $(POT); \
		elif [ -f po/$$lang.po ]; then \
			echo "msgmerge $$lang"; msgmerge -q -U --no-fuzzy-matching --backup=none po/$$lang.po $(POT); \
			msgattrib --no-obsolete -o po/$$lang.po po/$$lang.po; \
		else \
			echo "msginit $$lang"; msginit --no-translator -l $$lang -i $(POT) -o po/$$lang.po; \
		fi; done

## Fail on fuzzy entries and on an en.po msgstr that differs from its msgid.
check-po:
	po/check-po.sh

## Compile translations into target/locale/<lang>/LC_MESSAGES/yourscreensaver.mo.
mo:
	@for lang in $(LINGUAS); do \
		mkdir -p $(LOCALE_DIR)/$$lang/LC_MESSAGES; \
		msgfmt --check -o $(LOCALE_DIR)/$$lang/LC_MESSAGES/$(DOMAIN).mo po/$$lang.po; done

## Merge the translations into the .desktop files (target/desktop/).
DESKTOP_FILES := data/$(APP_ID).desktop data/$(APP_ID).Daemon.desktop
desktop:
	@mkdir -p target/desktop
	@for f in $(DESKTOP_FILES); do \
		msgfmt --desktop -d po --template $$f -o target/desktop/$$(basename $$f); done

release: mo desktop
	glib-compile-schemas --strict --dry-run data/
	cargo build --release

## Build dist/your-screen-saver_<version>-1_<arch>.deb (installs cargo-deb if missing).
## For a .deb that also runs on Ubuntu 24.04, use `make deb-container` instead.
deb: release
	@command -v cargo-deb >/dev/null || cargo install cargo-deb
	@mkdir -p dist
	cargo deb --no-build -o dist/

## Build dist/your-screen-saver-<version>-1.<arch>.rpm (installs cargo-generate-rpm if missing).
rpm: release
	@command -v cargo-generate-rpm >/dev/null || cargo install cargo-generate-rpm
	@mkdir -p dist
	cargo generate-rpm -o dist/

## Build the .deb inside an ubuntu:24.04 container (podman or docker), so it links
## against the oldest supported glibc/GTK and runs on 24.04 and 26.04 alike.
CONTAINER ?= $(shell command -v podman || command -v docker)
deb-container:
	$(CONTAINER) run --rm -v $(CURDIR):/src:Z -w /src docker.io/library/ubuntu:24.04 \
		bash packaging/build-deb-in-container.sh

## Build the .rpm inside a Fedora container, linked against Fedora's libraries.
FEDORA ?= 42
rpm-container:
	$(CONTAINER) run --rm -v $(CURDIR):/src:Z -w /src registry.fedoraproject.org/fedora:$(FEDORA) \
		bash packaging/build-rpm-in-container.sh

clean:
	cargo clean
	rm -rf dist data/gschemas.compiled
