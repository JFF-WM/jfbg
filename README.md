# jfbg

The wallpaper for jff. A small client of `wlr-layer-shell`: one surface on the background layer of
each monitor you name, with an image laid out by a mode over a colour. It stays running, in the
background with `--daemon`, so start it from jff's config:

```
sh-autostart "jfbg --daemon -i ~/Pictures/wall.jpg"
```

A monitor that is plugged in later gets its wallpaper, one that goes away loses it, and a change
of size or scale redraws it. The surface's namespace is `jfbg` (see `jff msg layers`), the name
jff's `blur` rules (`ignore-layer`, `only-layer`) match on.

## Use

```
jfbg [-d] [-o OUTPUT] [-i IMAGE] [-m MODE] [-c COLOR] [-o OUTPUT ...]
```

`-o` starts the options of one monitor, named as `jff msg outputs` names it. Options before any
`-o`, and after `-o '*'`, are for every monitor that has none of its own.

| option               | meaning                                                                                                                                                                                      |
| -------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `-i, --image PATH`   | png, jpeg, webp, gif or bmp. A photo's EXIF rotation is applied.                                                                                                                             |
| `-m, --mode MODE`    | `fill` (default), `fit`, `stretch`, `center`, `tile`                                                                                                                                         |
| `-d, --daemon`       | run in the background. jfbg returns once the wallpaper is up, or prints why it could not start and exits 1. Without it jfbg stays in the terminal, which is what to use to see its messages. |
| `-c, --color RRGGBB` | a plain wallpaper, or the colour around a `fit` or `center` image. Black by default.                                                                                                         |

| mode      |                                                                          |
| --------- | ------------------------------------------------------------------------ |
| `fill`    | covers the monitor, keeps the aspect ratio, crops the overflow           |
| `fit`     | whole image inside the monitor, keeps the aspect ratio, colour around it |
| `stretch` | covers the monitor, ignores the aspect ratio                             |
| `center`  | native size in the middle, cropped or surrounded by the colour           |
| `tile`    | native size, repeated from the top left                                  |

`center` and `tile` use the image's own pixels as device pixels: on a scaled monitor they are
not enlarged.

```sh
jfbg -c 101018                                   # a plain colour everywhere
jfbg -i day.jpg -o DP-2 -i wide.png -m fit -c 000000
jfbg -o DP-1 -i only-this-one.png                # other monitors are left alone
```

A bad image path stops jfbg before it draws anything.

## Change it while it runs

`jfbg set` talks to the running jfbg, which swaps the picture once the new image is decoded: no
flash, and the old wallpaper stays if the new image cannot be read.

```sh
jfbg set -i new.jpg                    # every monitor
jfbg set -o DP-1 -i new.jpg -m fit     # one monitor
jfbg set -m tile                       # only the mode: the image stays
jfbg set -o DP-1 -i none -c 101018     # no image, a plain colour
```

Only what you give changes. Without `-o` it reaches every monitor, the ones with options of their
own too. `-o DP-3` for a monitor that had none gives it a wallpaper. A relative image path is
read from where you ran `jfbg set`. Prints nothing and exits 0 when it worked, the reason on stderr
and exit 1 when not.

The socket is `$XDG_RUNTIME_DIR/jfbg-$WAYLAND_DISPLAY.sock` (`JFBG_SOCKET` overrides it), one jfbg
per Wayland display: a second `jfbg` on the same display stops with a message, and a socket left by
a jfbg that was killed is replaced. A request is the arguments of `set` joined by NUL bytes; the
answer is `ok` or `error: ...`. A keybind in jff's config (inside the block where the other binds are) is one line:

```
Super+W { spawn-sh "jfbg set -i \"$(ls ~/Pictures/walls/* | shuf -n1)\""; }
```

## How it draws

- Fractional scale: with `wp_fractional_scale_v1` and `wp_viewporter` (jff has both) the buffer is
  the monitor's size in device pixels and the viewport maps it to the logical size. Without them
  the buffer scale is the whole number the compositor reports.
- A plain colour is a 1x1 buffer stretched by the viewport (a full size buffer without one).
- Pixels are `Xrgb8888` in `wl_shm` memory (`memfd`). A buffer is freed when jff releases it.
- Resizing is Lanczos3 on the CPU, once per monitor size or scale change. It runs on the one
  thread that also answers jff, so a very large image holds the wallpaper of every monitor for a
  moment.

## Build and install

```sh
cd tools/jfbg
make                            # target/release/jfbg
sudo make install               # /usr/local/bin/jfbg
make install PREFIX=$HOME/.local   # for one user, no root
sudo make uninstall
make test                       # the layout maths and the command line, no display needed
```

`PREFIX`, `BINDIR` and `DESTDIR` are the usual ones. Run `make` before `sudo make install`: the
install step only copies, so cargo never runs as root. Its own package, not part of jff's build
(`cargo build --release --manifest-path tools/jfbg/Cargo.toml` from the repo root does the same as
`make`).
