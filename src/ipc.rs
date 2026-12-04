//! The socket a running jfbg listens on, for `jfbg set`.
//!
//! A request is the arguments of `set`, joined by NUL bytes, then the client shuts down its
//! writing side. The answer is `ok\n` or `error: MESSAGE\n`, then the connection closes.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};

use crate::cli::Patch;

const LIMIT: u64 = 64 * 1024;
/// How long jfbg waits for a client to send or take its bytes: the picture of every monitor
/// stands still meanwhile.
const TIMEOUT: Duration = Duration::from_secs(2);
/// Decoding a big image comes before the answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);

/// One per Wayland display, so a nested session has a jfbg of its own. `JFBG_SOCKET` overrides.
pub fn socket_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("JFBG_SOCKET") {
        return Ok(PathBuf::from(path));
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".to_owned());
    Ok(PathBuf::from(dir).join(format!("jfbg-{}.sock", display.replace('/', "_"))))
}

pub struct Server {
    pub listener: UnixListener,
    path: PathBuf,
}

impl Server {
    /// Refuses when a jfbg already answers on the socket, takes over a socket nobody listens on.
    pub fn bind() -> Result<Server> {
        let path = socket_path()?;
        match UnixStream::connect(&path) {
            Ok(_) => bail!("jfbg is already running here, change it with `jfbg set`"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => {
                let _ = std::fs::remove_file(&path);
            }
        }
        let listener = UnixListener::bind(&path)
            .with_context(|| format!("cannot listen on {}", path.display()))?;
        listener
            .set_nonblocking(true)
            .context("cannot make the socket non-blocking")?;
        Ok(Server { listener, path })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The arguments of one request. Empty for a client that sent nothing (a probe by `bind`).
pub fn read_request(stream: &mut UnixStream) -> io::Result<Vec<String>> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut bytes = Vec::new();
    Read::take(&mut *stream, LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "request too long",
        ));
    }
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    bytes
        .split(|&b| b == 0)
        .map(|arg| {
            String::from_utf8(arg.to_vec())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "arguments are not UTF-8"))
        })
        .collect()
}

/// `jfbg set`: sends the patches to the running jfbg and waits for its answer.
pub fn client_set(patches: &[Patch]) -> Result<()> {
    let path = socket_path()?;
    let mut stream = UnixStream::connect(&path)
        .with_context(|| format!("cannot reach jfbg at {} (is it running?)", path.display()))?;
    stream.set_read_timeout(Some(ANSWER_TIMEOUT))?;
    let args: Vec<String> = patches.iter().flat_map(Patch::to_args).collect();
    stream
        .write_all(args.join("\0").as_bytes())
        .context("cannot send the request")?;
    stream.shutdown(Shutdown::Write)?;
    let mut answer = String::new();
    stream
        .read_to_string(&mut answer)
        .context("no answer from jfbg")?;
    match answer.trim_end() {
        "ok" => Ok(()),
        "" => bail!("jfbg closed the connection without an answer"),
        other => bail!("{}", other.strip_prefix("error: ").unwrap_or(other)),
    }
}
