# Build and install OpenCoolScan (release build, desktop entry and icons).
#
#   make                  build the release binaries (as your user)
#   make install          install them: into ~/.local as a user, /usr/local as root
#   sudo make install     system-wide install (PREFIX=/usr/local)
#   make uninstall        remove what `make install` installed (same PREFIX)
#
# PREFIX, BINDIR, DATADIR and DESTDIR (for packaging) can be overridden.

APP_ID  := io.github.jeromeboivin.OpenCoolScan
CARGO   ?= cargo
PREFIX  ?= $(if $(filter 0,$(shell id -u)),/usr/local,$(HOME)/.local)
BINDIR  ?= $(PREFIX)/bin
DATADIR ?= $(PREFIX)/share
DESTDIR ?=

ICON_SIZES := 16 22 24 32 48 64 128 256 512
BINARIES   := opencoolscan ocs

.PHONY: all build install uninstall clean

all: build

build:
	$(CARGO) build --release --locked

install:
	@for b in $(BINARIES); do \
	  test -x target/release/$$b || { echo "target/release/$$b is missing: run 'make' first (as your user)."; exit 1; }; \
	done
	for b in $(BINARIES); do install -Dm755 target/release/$$b "$(DESTDIR)$(BINDIR)/$$b"; done
	install -d "$(DESTDIR)$(DATADIR)/applications"
	sed 's|@BINDIR@|$(BINDIR)|g' assets/$(APP_ID).desktop.in > "$(DESTDIR)$(DATADIR)/applications/$(APP_ID).desktop"
	chmod 644 "$(DESTDIR)$(DATADIR)/applications/$(APP_ID).desktop"
	for s in $(ICON_SIZES); do \
	  install -Dm644 assets/icons/hicolor/$${s}x$${s}/apps/$(APP_ID).png \
	    "$(DESTDIR)$(DATADIR)/icons/hicolor/$${s}x$${s}/apps/$(APP_ID).png"; \
	done
	@if [ -z "$(DESTDIR)" ]; then \
	  touch "$(DATADIR)/icons/hicolor"; \
	  gtk-update-icon-cache -q -t -f "$(DATADIR)/icons/hicolor" 2>/dev/null || true; \
	  update-desktop-database -q "$(DATADIR)/applications" 2>/dev/null || true; \
	fi
	@echo "Installed OpenCoolScan in $(DESTDIR)$(PREFIX)"

uninstall:
	for b in $(BINARIES); do rm -f "$(DESTDIR)$(BINDIR)/$$b"; done
	rm -f "$(DESTDIR)$(DATADIR)/applications/$(APP_ID).desktop"
	for s in $(ICON_SIZES); do rm -f "$(DESTDIR)$(DATADIR)/icons/hicolor/$${s}x$${s}/apps/$(APP_ID).png"; done
	@if [ -z "$(DESTDIR)" ]; then \
	  gtk-update-icon-cache -q -t -f "$(DATADIR)/icons/hicolor" 2>/dev/null || true; \
	  update-desktop-database -q "$(DATADIR)/applications" 2>/dev/null || true; \
	fi

clean:
	$(CARGO) clean
