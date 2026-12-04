# jfbg, the wallpaper for jff.
#
#     make                           build target/release/jfbg
#     sudo make install              install to /usr/local/bin
#     make install PREFIX=$HOME/.local   install for one user, no root
#     sudo make uninstall
#     make test                      the layout maths and the command line, no display needed
#
# Build first, install second. `sudo make install` only copies the binary when it is up to date,
# so cargo does not run as root (and root does not need cargo on its PATH).

CARGO ?= cargo
PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
BIN := target/release/jfbg

all: $(BIN)

$(BIN): Cargo.toml $(wildcard Cargo.lock) $(wildcard src/*.rs)
	$(CARGO) build --release

install: $(BIN)
	install -Dm755 $(BIN) $(DESTDIR)$(BINDIR)/jfbg

uninstall:
	rm -f $(DESTDIR)$(BINDIR)/jfbg

test:
	$(CARGO) test

clean:
	$(CARGO) clean

.PHONY: all install uninstall test clean
