//! Single instance: the first Clipdat owns a named pipe; later launches hand it their file and exit.

use std::{
    io::Write,
    time::{Duration, Instant},
};

use tokio::io::AsyncReadExt;
use tokio::net::windows::named_pipe::ServerOptions;

use super::Event;

// Dev builds use their own pipe, so they run next to an installed Clipdat instead of
// handing their file to it.
const PIPE: &str = if cfg!(debug_assertions) { r"\\.\pipe\clipdat-instance-dev" } else { r"\\.\pipe\clipdat-instance" };

/// Returns true if another instance took the file (this process should exit).
pub fn forward_to_running(file: Option<&str>) -> bool {
    const ERROR_PIPE_BUSY: i32 = 231;
    let started = Instant::now();
    loop {
        match std::fs::OpenOptions::new().write(true).open(PIPE) {
            Ok(mut f) => {
                let _ = f.write_all(file.unwrap_or("").as_bytes());
                return true;
            }
            // It's running, but taking another file right now (several opened at once).
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && started.elapsed() < Duration::from_secs(2) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return false,
        }
    }
}

pub fn serve(ui: smol::channel::Sender<Event>) {
    super::rt().spawn(async move {
        let Ok(mut server) = ServerOptions::new().first_pipe_instance(true).create(PIPE) else { return };
        loop {
            if server.connect().await.is_err() {
                break;
            }
            // Listen again before reading, so the pipe never disappears between two launches.
            let Ok(next) = ServerOptions::new().create(PIPE) else { break };
            let client = std::mem::replace(&mut server, next);
            let ui = ui.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let _ = tokio::time::timeout(Duration::from_secs(5), client.take(64 * 1024).read_to_end(&mut buf)).await;
                let path = String::from_utf8_lossy(&buf).trim().to_string();
                let _ = ui.send(Event::OpenFile(path)).await;
            });
        }
    });
}
