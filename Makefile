# jfbg, the wallpaper for jff.
#
#     make                           build target/release/jfbg
#     make install                   install to /usr/local/bin (sudo only for the binary)
#     make install PREFIX=$HOME/.local SUDO=   install for one user, no root
#     make install-wallpaper         only copy assets/jff-wallpaper.png to ~/.config/jff/fav.png
#     make uninstall
#     make test                      the layout maths and the command line, no display needed
#
# Run make as yourself: cargo and the wallpaper copy run as you, and only the step that writes the
# binary into BINDIR runs under $(SUDO). Pass SUDO= when BINDIR is somewhere you can write.

CARGO ?= cargo
PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
BIN := target/release/jfbg

SUDO ?= sudo
CONFIGDIR ?= $(HOME)/.config/jff
WALLPAPER := assets/jff-wallpaper.png

all: $(BIN)

$(BIN): Cargo.toml $(wildcard Cargo.lock) $(wildcard src/*.rs)
	$(CARGO) build --release

install: $(BIN) install-wallpaper
	$(SUDO) install -Dm755 $(BIN) $(DESTDIR)$(BINDIR)/jfbg

install-wallpaper:
	mkdir -p $(DESTDIR)$(CONFIGDIR)
	install -m644 $(WALLPAPER) $(DESTDIR)$(CONFIGDIR)/fav.png

uninstall:
	$(SUDO) rm -f $(DESTDIR)$(BINDIR)/jfbg

test:
	$(CARGO) test

clean:
	$(CARGO) clean

.PHONY: all install install-wallpaper uninstall test clean
