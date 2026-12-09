# swf-thumbnailer

Thumbnails of Adobe Flash movies (`.swf`) for Linux file managers: Dolphin
(KDE Plasma 6), Nautilus, Nemo, Thunar and others that follow the
freedesktop.org thumbnailer convention.

Movies are rendered with [Ruffle](https://ruffle.rs), the Flash Player
emulator, so ActionScript 1, 2 and 3 all run and the thumbnail shows what the
movie actually displays, not just its first frame.

## How it works

The movie is played for 3 seconds of movie time, as fast as the machine
allows, and a frame is captured every quarter of a second. The thumbnail is the
latest frame that is nearly as detailed as the most detailed one captured.
That gets past blank first frames, preloaders and fade-ins, onto title screens
and the like.

Movies that show nothing but a blank stage are often waiting for a click, so
the thumbnailer then clicks the middle of the stage, keeps the main timeline
playing, and looks again. If the movie still shows nothing, no thumbnail is
written and the file manager keeps its usual icon.

A thumbnailer runs on whatever lands in a folder, so the movie is fenced in:

- No sound, no network, no reading of local files (a movie asking for one gets
  a network error), no sockets, no clipboard.
- Scripts that run longer than a second are stopped.
- A movie claiming to inflate to more than 512 MiB is refused.
- It writes out the best frame it has and quits after 4 seconds whatever
  happens. Dolphin kills thumbnailers after 5.

Rendering uses the GPU through wgpu (Vulkan, or OpenGL if Vulkan fails). On
machines with two GPUs it picks the integrated one. The usual wgpu variables
override that, for example `WGPU_BACKEND=gl` or `WGPU_POWER_PREF=high`.

## Building and installing

You need [rustup](https://rustup.rs). The Rust version Ruffle needs is pinned
in `rust-toolchain.toml` and rustup fetches it.

```sh
make
sudo make install          # to /usr/local; `sudo make uninstall` removes it
```

On Arch Linux you can build a package instead, which pacman can then remove:

```sh
cd packaging/arch && makepkg -si
```

Then:

- **Dolphin** lists SWF thumbnails among its previews, under *Configure
  Dolphin… → Interface → Previews* as "Shockwave Flash file": make sure it is
  ticked, and restart Dolphin if it was running, because it reads the list of
  thumbnailers at startup.
- **Other file managers** pick up the installed
  `share/thumbnailers/swf-thumbnailer.thumbnailer` by themselves.

## Using it directly

```
swf-thumbnailer [-s PIXELS] [-t SECONDS] [-v] INPUT.swf OUTPUT.png
```

- `-s` sets the largest side of the thumbnail (default 256).
- `-t` sets how much of the movie to play (default 3; `0` takes the first frame).
- `-v` reports what is going on, frame by frame.

It exits with status 1 when it writes no thumbnail.

## Limitations

- Movies that build their picture from files or servers they load at run time
  show only what they display without them.
- Movies that take more than a couple of seconds to start (a few very large
  games) may get no thumbnail. So may movies that Ruffle itself cannot play
  yet, such as video fed through `NetStream.appendBytes`.

## Development

```sh
make check
```

`make check` runs the unit tests and end-to-end tests. The end-to-end tests
build small movies, thumbnail them and check the pixels. They need a GPU (or a
software Vulkan/OpenGL driver) and are skipped without one. Set
`SWF_THUMBNAILER_KEEP_TEST_FILES=1` to keep the movies and thumbnails they make.

Ruffle is pinned to a nightly tag in `Cargo.toml`, and `Cargo.lock` was seeded
from Ruffle's own lock file. To update, change the tag on all Ruffle crates,
set `rust-toolchain.toml` to the `rust-version` Ruffle's `Cargo.toml` asks
for, and run `cargo update` for the Ruffle crates.
