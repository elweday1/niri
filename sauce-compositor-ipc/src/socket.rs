//! Helper for blocking communication over the `sauce-compositor` Unix socket.

use std::env;
use std::io::{self, BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use crate::{Event, Reply, Request};

/// Name of the environment variable containing the `sauce-compositor` IPC socket path.
pub const SOCKET_PATH_ENV: &str = "SAUCE_COMPOSITOR_SOCKET";

/// Default unified socket filename inside `$XDG_RUNTIME_DIR`.
pub const DEFAULT_SOCKET_NAME: &str = "sauce-compositor.sock";

/// Returns the default unified IPC socket path (`$XDG_RUNTIME_DIR/sauce-compositor.sock`).
pub fn default_socket_path() -> PathBuf {
    if let Some(runtime_dir) = env::var_os("XDG_RUNTIME_DIR") {
        if !runtime_dir.is_empty() {
            return PathBuf::from(runtime_dir).join(DEFAULT_SOCKET_NAME);
        }
    }
    PathBuf::from("/tmp").join(DEFAULT_SOCKET_NAME)
}

/// Helper for blocking communication over the `sauce-compositor` IPC socket.
pub struct Socket {
    stream: BufReader<UnixStream>,
}

impl Socket {
    /// Connects to the `sauce-compositor` IPC socket.
    ///
    /// Uses `$SAUCE_COMPOSITOR_SOCKET` if set, otherwise `$XDG_RUNTIME_DIR/sauce-compositor.sock`.
    pub fn connect() -> io::Result<Self> {
        let socket_path = env::var_os(SOCKET_PATH_ENV)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(default_socket_path);
        Self::connect_to(socket_path)
    }

    /// Connects to the `sauce-compositor` IPC socket at the given path.
    pub fn connect_to(path: impl AsRef<Path>) -> io::Result<Self> {
        let stream = UnixStream::connect(path.as_ref())?;
        let stream = BufReader::new(stream);
        Ok(Self { stream })
    }

    /// Sends a request to the compositor and returns the response.
    pub fn send(&mut self, request: Request) -> io::Result<Reply> {
        let mut buf = serde_json::to_string(&request).unwrap();
        buf.push('\n');
        self.stream.get_mut().write_all(buf.as_bytes())?;

        buf.clear();
        self.stream.read_line(&mut buf)?;

        let reply = serde_json::from_str(&buf)?;
        Ok(reply)
    }

    /// Starts reading event stream [`Event`]s from the socket.
    ///
    /// Use this only after requesting [`Request::EventStream`].
    pub fn read_events(self) -> impl FnMut() -> io::Result<Event> {
        let Self { mut stream } = self;
        let _ = stream.get_mut().shutdown(Shutdown::Write);

        let mut buf = String::new();
        move || {
            buf.clear();
            stream.read_line(&mut buf)?;
            let event = serde_json::from_str(&buf)?;
            Ok(event)
        }
    }
}
