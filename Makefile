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
	logs pot po mo clean

build:
	cargo build

## Open the preferences (default subcommand).
run: schemas mo
	$(DEV_ENV) cargo run -- prefs

## Preview the screensaver; pick a style with `make preview STYLE=ken-burns`.
preview: schemas mo
	$(DEV_ENV) cargo run -- preview $(if $(STYLE),--style $(STYLE))

## Run the idle daemon in the foreground with the dev schema (Ctrl+C to stop).
## Only one daemon runs per session: stop the service first if it is running.
daemon: schemas mo
	$(DEV_ENV) cargo run -- daemon

test:
	cargo test

lint:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings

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

## Merge the template into every po/<lang>.po (creating the ones listed in LINGUAS that are missing).
po: pot
	@for lang in $(LINGUAS); do \
		if [ -f po/$$lang.po ]; then \
			echo "msgmerge $$lang"; msgmerge -q -U --backup=none po/$$lang.po $(POT); \
		else \
			echo "msginit $$lang"; msginit --no-translator -l $$lang -i $(POT) -o po/$$lang.po; \
		fi; done

## Compile translations into target/locale/<lang>/LC_MESSAGES/yourscreensaver.mo.
mo:
	@for lang in $(LINGUAS); do \
		mkdir -p $(LOCALE_DIR)/$$lang/LC_MESSAGES; \
		msgfmt --check -o $(LOCALE_DIR)/$$lang/LC_MESSAGES/$(DOMAIN).mo po/$$lang.po; done

clean:
	cargo clean
	rm -rf dist data/gschemas.compiled
