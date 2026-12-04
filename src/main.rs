//! jfbg: wallpaper for jff. One `wlr-layer-shell` surface on the background layer of every
//! monitor the command line names, redrawn when a monitor changes size or scale, added when one
//! is plugged in, dropped when one goes away. Stays running: start it from jff's `autostart`.

mod cli;
mod ipc;
mod render;

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::AsFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{self, Stdio};

use anyhow::{bail, Context, Result};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader, RgbaImage};
use rustix::event::{poll, PollFd, PollFlags};
use rustix::fs::{memfd_create, MemfdFlags};
use rustix::io::Errno;
use rustix::pipe::{pipe_with, PipeFlags};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::{self, WlSurface};
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{
    Layer, ZwlrLayerShellV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1,
};

use cli::{Command, Specs};

/// What `jff msg layers` shows, and what jff's `blur` rules (`ignore-layer`, `only-layer`) match.
const NAMESPACE: &str = "jfbg";

/// What was last committed, so a repeated event does not draw the same picture again.
#[derive(Clone, Copy, PartialEq)]
struct Drawn {
    buffer: (u32, u32),
    logical: (u32, u32),
    scale: i32,
}

struct Surf {
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    viewport: Option<WpViewport>,
    fractional: Option<WpFractionalScaleV1>,
    /// Logical size from the first `configure`. Nothing is attached before it.
    size: Option<(u32, u32)>,
    scale_120: Option<u32>,
    buffer_scale: Option<i32>,
    drawn: Option<Drawn>,
}

impl Surf {
    fn destroy(self) {
        if let Some(f) = self.fractional {
            f.destroy();
        }
        if let Some(v) = self.viewport {
            v.destroy();
        }
        self.layer.destroy();
        self.surface.destroy();
    }
}

struct OutputState {
    global: u32,
    wl_output: WlOutput,
    name: Option<String>,
    int_scale: i32,
    surf: Option<Surf>,
    /// The compositor closed the surface: not asked for again.
    closed: bool,
}

struct App {
    specs: Specs,
    images: HashMap<PathBuf, RgbaImage>,
    compositor: WlCompositor,
    shm: WlShm,
    layer_shell: ZwlrLayerShellV1,
    viewporter: Option<WpViewporter>,
    fractional_mgr: Option<WpFractionalScaleManagerV1>,
    outputs: Vec<OutputState>,
}

impl App {
    fn output_mut(&mut self, global: u32) -> Option<&mut OutputState> {
        self.outputs.iter_mut().find(|o| o.global == global)
    }

    fn surf_mut(&mut self, global: u32) -> Option<&mut Surf> {
        self.output_mut(global).and_then(|o| o.surf.as_mut())
    }

    fn add_output(
        &mut self,
        registry: &WlRegistry,
        qh: &QueueHandle<Self>,
        global: u32,
        version: u32,
    ) {
        let wl_output = registry.bind::<WlOutput, _, _>(global, version.min(4), qh, global);
        self.outputs.push(OutputState {
            global,
            wl_output,
            name: None,
            int_scale: 1,
            surf: None,
            closed: false,
        });
    }

    fn remove_output(&mut self, global: u32) {
        let Some(i) = self.outputs.iter().position(|o| o.global == global) else {
            return;
        };
        let out = self.outputs.remove(i);
        if let Some(surf) = out.surf {
            surf.destroy();
        }
        if out.wl_output.version() >= 3 {
            out.wl_output.release();
        }
    }

    /// `done` closes a batch of wl_output events: the name is known by now.
    fn output_done(&mut self, qh: &QueueHandle<Self>, global: u32) {
        let mapped = self.output_mut(global).is_some_and(|o| o.surf.is_some());
        if mapped {
            self.redraw(qh, global, false);
        } else {
            self.setup(qh, global);
        }
    }

    fn setup(&mut self, qh: &QueueHandle<Self>, global: u32) {
        let Some(i) = self.outputs.iter().position(|o| o.global == global) else {
            return;
        };
        let out = &self.outputs[i];
        if out.surf.is_some() || out.closed || self.specs.for_output(out.name.as_deref()).is_none()
        {
            return;
        }
        let surface = self.compositor.create_surface(qh, global);
        let viewport = self
            .viewporter
            .as_ref()
            .map(|v| v.get_viewport(&surface, qh, ()));
        let fractional = self
            .fractional_mgr
            .as_ref()
            .map(|m| m.get_fractional_scale(&surface, qh, global));
        let layer = self.layer_shell.get_layer_surface(
            &surface,
            Some(&out.wl_output),
            Layer::Background,
            NAMESPACE.to_owned(),
            qh,
            global,
        );
        layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        surface.commit();
        self.outputs[i].surf = Some(Surf {
            surface,
            layer,
            viewport,
            fractional,
            size: None,
            scale_120: None,
            buffer_scale: None,
            drawn: None,
        });
    }

    fn drop_surface(&mut self, global: u32) {
        if let Some(out) = self.output_mut(global) {
            out.closed = true;
            if let Some(surf) = out.surf.take() {
                surf.destroy();
            }
        }
    }

    /// `commit` is for a configure: it has to be answered with a commit even when the picture
    /// is the same.
    fn redraw(&mut self, qh: &QueueHandle<Self>, global: u32, commit: bool) {
        if let Err(err) = self.try_redraw(qh, global, commit) {
            eprintln!("jfbg: {err:#}");
        }
    }

    fn try_redraw(&mut self, qh: &QueueHandle<Self>, global: u32, commit: bool) -> Result<()> {
        let Some(i) = self.outputs.iter().position(|o| o.global == global) else {
            return Ok(());
        };
        let out = &self.outputs[i];
        let Some(surf) = out.surf.as_ref() else {
            return Ok(());
        };
        let Some((lw, lh)) = surf.size.filter(|&(w, h)| w > 0 && h > 0) else {
            return Ok(());
        };
        let Some(spec) = self.specs.for_output(out.name.as_deref()) else {
            return Ok(());
        };
        let image = spec.image.as_ref().and_then(|p| self.images.get(p));

        let scale_120 = surf
            .scale_120
            .unwrap_or_else(|| surf.buffer_scale.unwrap_or(out.int_scale).max(1) as u32 * 120);
        let surface = surf.surface.clone();
        let viewport = surf.viewport.clone();
        let drawn = surf.drawn;

        // With a viewport the buffer is the monitor's size in device pixels, and the viewport maps
        // it to the logical size. Without one the buffer scale has to be a whole number.
        let (mut buffer_px, buffer_scale) = if viewport.is_some() {
            let px = |l: u32| ((l as u64 * scale_120 as u64 + 60) / 120).max(1) as u32;
            ((px(lw), px(lh)), 1)
        } else {
            let s = scale_120.div_ceil(120).max(1);
            ((lw * s, lh * s), s as i32)
        };
        // A plain colour is one pixel, stretched by the viewport.
        if viewport.is_some() && image.is_none() {
            buffer_px = (1, 1);
        }
        let key = Drawn {
            buffer: buffer_px,
            logical: (lw, lh),
            scale: buffer_scale,
        };
        if drawn == Some(key) {
            if commit {
                surface.commit();
            }
            return Ok(());
        }

        let canvas = render::render(image, spec.mode, spec.color, buffer_px.0, buffer_px.1);
        let buffer = shm_buffer(&self.shm, qh, &canvas)?;
        match &viewport {
            Some(vp) => vp.set_destination(lw as i32, lh as i32),
            None => surface.set_buffer_scale(buffer_scale),
        }
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        surface.commit();
        if let Some(s) = self.outputs[i].surf.as_mut() {
            s.drawn = Some(key);
        }
        Ok(())
    }
}

impl App {
    /// What `jfbg set` asks for. Every image is read first, so a bad one changes nothing.
    fn apply_set(&mut self, qh: &QueueHandle<Self>, args: Vec<String>) -> Result<(), String> {
        let patches = cli::parse_set(args)?;
        // Every image named is read again, even one already loaded: the file at that path may
        // have been replaced since, and a cache keyed by path alone would keep the old picture.
        // All are read before any is stored, so a bad one changes nothing.
        let mut loaded: HashMap<PathBuf, RgbaImage> = HashMap::new();
        for patch in &patches {
            if let Some(Some(path)) = &patch.image {
                if !loaded.contains_key(path) {
                    let img = load_image(path).map_err(|e| format!("{e:#}"))?;
                    loaded.insert(path.clone(), img);
                }
            }
        }
        self.images.extend(loaded);
        self.specs.apply(&patches);
        let used = self.specs.image_paths();
        self.images.retain(|path, _| used.contains(path));

        let globals: Vec<u32> = self.outputs.iter().map(|o| o.global).collect();
        // The wallpaper a monitor has is removed whole, then a new one is made from the specs:
        // nothing of the old surface, its buffer or its state is kept.
        for global in globals {
            if let Some(out) = self.output_mut(global) {
                out.closed = false;
                if let Some(surf) = out.surf.take() {
                    surf.destroy();
                }
            }
            self.setup(qh, global);
        }
        Ok(())
    }

    fn serve(&mut self, listener: &UnixListener, qh: &QueueHandle<Self>) {
        loop {
            match listener.accept() {
                Ok((stream, _)) => self.handle_client(stream, qh),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => {
                    eprintln!("jfbg: cannot accept a client: {e}");
                    break;
                }
            }
        }
    }

    fn handle_client(&mut self, mut stream: UnixStream, qh: &QueueHandle<Self>) {
        let answer = match ipc::read_request(&mut stream) {
            Ok(args) if args.is_empty() => return,
            Ok(args) => match self.apply_set(qh, args) {
                Ok(()) => "ok\n".to_owned(),
                Err(msg) => format!("error: {msg}\n"),
            },
            Err(e) => format!("error: {e}\n"),
        };
        let _ = stream.write_all(answer.as_bytes());
    }
}

fn shm_buffer(shm: &WlShm, qh: &QueueHandle<App>, canvas: &render::Canvas) -> Result<WlBuffer> {
    let size = canvas.data.len();
    let fd = memfd_create("jfbg", MemfdFlags::CLOEXEC).context("memfd_create")?;
    let mut file = File::from(fd);
    file.set_len(size as u64)
        .context("cannot size the shared memory")?;
    file.write_all(&canvas.data)
        .context("cannot fill the shared memory")?;
    let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
    let buffer = pool.create_buffer(
        0,
        canvas.width as i32,
        canvas.height as i32,
        canvas.width as i32 * 4,
        wl_shm::Format::Xrgb8888,
        qh,
        (),
    );
    pool.destroy();
    Ok(buffer)
}

fn load_image(path: &Path) -> Result<RgbaImage> {
    let shown = path.display();
    let reader = ImageReader::open(path)
        .with_context(|| format!("cannot open {shown}"))?
        .with_guessed_format()
        .with_context(|| format!("cannot read {shown}"))?;
    let mut decoder = reader
        .into_decoder()
        .with_context(|| format!("cannot decode {shown}"))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img =
        DynamicImage::from_decoder(decoder).with_context(|| format!("cannot decode {shown}"))?;
    img.apply_orientation(orientation);
    Ok(img.into_rgba8())
}

impl Dispatch<WlRegistry, GlobalListContents> for App {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == WlOutput::interface().name => {
                state.add_output(registry, qh, name, version);
            }
            wl_registry::Event::GlobalRemove { name } => state.remove_output(name),
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for App {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        global: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_output::Event::Name { name } => {
                if let Some(out) = state.output_mut(*global) {
                    out.name = Some(name);
                }
            }
            wl_output::Event::Scale { factor } => {
                if let Some(out) = state.output_mut(*global) {
                    out.int_scale = factor;
                }
            }
            wl_output::Event::Done => state.output_done(qh, *global),
            _ => {}
        }
    }
}

impl Dispatch<WlSurface, u32> for App {
    fn event(
        state: &mut Self,
        _: &WlSurface,
        event: wl_surface::Event,
        global: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::PreferredBufferScale { factor } = event {
            if let Some(surf) = state.surf_mut(*global) {
                surf.buffer_scale = Some(factor);
            }
            state.redraw(qh, *global, false);
        }
    }
}

impl Dispatch<WpFractionalScaleV1, u32> for App {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        global: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            if let Some(surf) = state.surf_mut(*global) {
                surf.scale_120 = Some(scale);
            }
            state.redraw(qh, *global, false);
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, u32> for App {
    fn event(
        state: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        global: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer.ack_configure(serial);
                if let Some(surf) = state.surf_mut(*global) {
                    surf.size = Some((width, height));
                }
                state.redraw(qh, *global, true);
            }
            zwlr_layer_surface_v1::Event::Closed => state.drop_surface(*global),
            _ => {}
        }
    }
}

impl Dispatch<WlBuffer, ()> for App {
    fn event(
        _: &mut Self,
        buffer: &WlBuffer,
        event: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            buffer.destroy();
        }
    }
}

delegate_noop!(App: WlCompositor);
delegate_noop!(App: ignore WlShm);
delegate_noop!(App: WlShmPool);
delegate_noop!(App: ZwlrLayerShellV1);
delegate_noop!(App: WpViewporter);
delegate_noop!(App: WpViewport);
delegate_noop!(App: WpFractionalScaleManagerV1);

fn set(mut patches: Vec<cli::Patch>) -> Result<()> {
    // The running jfbg has another working directory.
    for patch in &mut patches {
        if let Some(Some(path)) = &mut patch.image {
            *path = std::fs::canonicalize(&*path)
                .with_context(|| format!("cannot find {}", path.display()))?;
        }
    }
    ipc::client_set(&patches)
}

/// Set by `daemonize` in the process it starts, which then does the work in the foreground.
const CHILD_ENV: &str = "JFBG_DAEMON_CHILD";

fn is_daemon_child() -> bool {
    std::env::var_os(CHILD_ENV).is_some()
}

/// Starts jfbg again, detached, and waits for its first line on a pipe that is the child's
/// stdout: `ok` once it is up, `error: ...` when it could not start. Nothing else is ever written
/// there, and stderr goes nowhere, so a child that is up never makes noise in a closed terminal.
fn daemonize() -> Result<()> {
    let exe = std::env::current_exe().context("cannot find jfbg's own path")?;
    let (read, write) = pipe_with(PipeFlags::CLOEXEC).context("cannot make a pipe")?;
    let mut command = process::Command::new(exe);
    command
        .args(std::env::args_os().skip(1))
        .env(CHILD_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::from(write))
        .stderr(Stdio::null())
        .process_group(0);
    let child = command
        .spawn()
        .context("cannot start the background process")?;
    // The pipe's write end must close here too, or a child that dies leaves this waiting.
    drop(command);
    let mut line = String::new();
    BufReader::new(File::from(read))
        .read_line(&mut line)
        .context("cannot read the answer")?;
    match line.trim_end() {
        "ok" => {
            drop(child);
            Ok(())
        }
        "" => bail!("jfbg exited before it was up"),
        other => bail!("{}", other.strip_prefix("error: ").unwrap_or(other)),
    }
}

/// The wallpaper is on its way: tells `daemonize`.
fn ready() {
    if is_daemon_child() {
        println!("ok");
    }
}

fn run() -> Result<()> {
    let patches = match cli::parse(std::env::args().skip(1)) {
        Ok(Command::Run { daemon: true, .. }) if !is_daemon_child() => return daemonize(),
        Ok(Command::Run { patches, .. }) => patches,
        Ok(Command::Set(patches)) => return set(patches),
        Ok(Command::Help) => {
            println!("{}", cli::USAGE);
            return Ok(());
        }
        Ok(Command::Version) => {
            println!("jfbg {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Err(msg) => bail!("{msg}\n\n{}", cli::USAGE),
    };
    let specs = Specs::from_patches(&patches);

    // Every image is read before the first surface exists: a bad path stops jfbg at once, and
    // never leaves a monitor with no wallpaper after jff has started it.
    let mut images = HashMap::new();
    for path in specs.image_paths() {
        let img = load_image(&path)?;
        images.insert(path, img);
    }

    let server = ipc::Server::bind()?;

    let conn = Connection::connect_to_env()
        .context("cannot connect to the Wayland display (is jff running?)")?;
    let (globals, mut queue) =
        registry_queue_init::<App>(&conn).context("cannot read the registry")?;
    let qh = queue.handle();

    let compositor = globals
        .bind::<WlCompositor, _, _>(&qh, 1..=6, ())
        .context("no wl_compositor")?;
    let shm = globals
        .bind::<WlShm, _, _>(&qh, 1..=1, ())
        .context("no wl_shm")?;
    let layer_shell = globals
        .bind::<ZwlrLayerShellV1, _, _>(&qh, 1..=4, ())
        .context("the compositor has no zwlr_layer_shell_v1")?;
    let viewporter = globals.bind::<WpViewporter, _, _>(&qh, 1..=1, ()).ok();
    let fractional_mgr = globals
        .bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, ())
        .ok();

    let mut app = App {
        specs,
        images,
        compositor,
        shm,
        layer_shell,
        viewporter,
        fractional_mgr,
        outputs: Vec::new(),
    };

    // Monitors that were there before the registry was read are not sent as events.
    let present: Vec<(u32, u32)> = globals.contents().with_list(|list| {
        list.iter()
            .filter(|g| g.interface == WlOutput::interface().name)
            .map(|g| (g.name, g.version))
            .collect()
    });
    for (name, version) in present {
        app.add_output(globals.registry(), &qh, name, version);
    }

    ready();
    loop {
        queue
            .dispatch_pending(&mut app)
            .context("lost the Wayland connection")?;
        match conn.flush() {
            Ok(()) => {}
            Err(WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e).context("lost the Wayland connection"),
        }
        // None: events arrived meanwhile, dispatch them first.
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let (wayland, requests) =
            wait(guard.connection_fd(), &server.listener).context("cannot wait for events")?;
        if wayland {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e).context("lost the Wayland connection"),
            }
        } else {
            drop(guard);
        }
        if requests {
            app.serve(&server.listener, &qh);
        }
    }
}

/// Blocks until the Wayland socket or the request socket has something to read.
fn wait(wayland: impl AsFd, requests: impl AsFd) -> io::Result<(bool, bool)> {
    let mut fds = [
        PollFd::new(&wayland, PollFlags::IN),
        PollFd::new(&requests, PollFlags::IN),
    ];
    match poll(&mut fds, None) {
        Ok(_) => Ok((!fds[0].revents().is_empty(), !fds[1].revents().is_empty())),
        Err(Errno::INTR) => Ok((false, false)),
        Err(e) => Err(e.into()),
    }
}

fn main() {
    if let Err(err) = run() {
        if is_daemon_child() {
            println!("error: {}", format!("{err:#}").replace('\n', " "));
        } else {
            eprintln!("jfbg: {err:#}");
        }
        process::exit(1);
    }
}
