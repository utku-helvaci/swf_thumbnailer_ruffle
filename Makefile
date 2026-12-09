# make                  build (as yourself: Cargo and rustup live in your home)
# make check            run the tests (rendering tests need a GPU)
# sudo make install     install to /usr/local (PREFIX=/usr for packages)
# sudo make uninstall

PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
DATADIR ?= $(PREFIX)/share
CARGO ?= cargo

BINARY = target/release/swf-thumbnailer
THUMBNAILER = $(DESTDIR)$(DATADIR)/thumbnailers/swf-thumbnailer.thumbnailer

all:
	$(CARGO) build --release --locked

check:
	$(CARGO) test --release --locked

$(BINARY):
	@echo "Build first: run 'make' as yourself, then 'sudo make install'." >&2
	@exit 1

# The installed thumbnailer entry names the binary by its full path, so it is
# found whatever PATH the file manager runs with.
install: $(BINARY)
	install -Dm755 $(BINARY) "$(DESTDIR)$(BINDIR)/swf-thumbnailer"
	install -d "$(DESTDIR)$(DATADIR)/thumbnailers"
	sed -e 's|^TryExec=swf-thumbnailer|TryExec=$(BINDIR)/swf-thumbnailer|' \
	    -e 's|^Exec=swf-thumbnailer|Exec=$(BINDIR)/swf-thumbnailer|' \
	    data/swf-thumbnailer.thumbnailer > "$(THUMBNAILER)"
	chmod 644 "$(THUMBNAILER)"

uninstall:
	rm -f "$(DESTDIR)$(BINDIR)/swf-thumbnailer" "$(THUMBNAILER)"

clean:
	$(CARGO) clean

.PHONY: all check install uninstall clean
