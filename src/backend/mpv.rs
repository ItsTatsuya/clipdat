//! mpv runs as a sidecar process that renders straight into our window (`--wid`)
//! and is driven over its JSON IPC named pipe. GPUI composites its
//! transparent UI above that child window (topmost DirectComposition target).
//!
//! Nothing here waits for mpv: it starts next to the interface, and commands queue up until its
//! pipe is there. That way a video opened from Explorer is on screen about when the window is.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use super::{export::Listen, settings::Settings, Event};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::windows::named_pipe::{ClientOptions, NamedPipeClient},
    process::{Child, Command},
    sync::{mpsc, oneshot, Mutex},
};

/// Properties mirrored to the UI as `mpv-prop` events.
const OBSERVED: &[&str] = &[
    "time-pos",
    "duration",
    "pause",
    "volume",
    "mute",
    "video-out-params",
    // With keep-open, mpv pauses on the last frame and says so here: time for the next video.
    "eof-reached",
];

/// time-pos changes with every frame of the video, up to 144 times a second and more.
const TIME_EVERY: Duration = Duration::from_millis(15);

type Reply = oneshot::Sender<Result<Value, String>>;

#[allow(dead_code)]
pub struct Mpv {
    tx: mpsc::UnboundedSender<String>,
    next_id: AtomicU64,
    pending: Arc<Mutex<HashMap<u64, Reply>>>,
    child: Arc<Mutex<Option<Child>>>,
}

/// mpv creates the pipe shortly after start.
async fn connect(pipe: &str, child: &Mutex<Option<Child>>) -> Result<NamedPipeClient> {
    let started = Instant::now();
    loop {
        match ClientOptions::new().open(pipe) {
            Ok(c) => return Ok(c),
            Err(_) if started.elapsed() < Duration::from_secs(10) => {
                // Fail fast if mpv already quit (e.g. an unsupported option).
                if let Some(Ok(Some(status))) = child.lock().await.as_mut().map(Child::try_wait) {
                    bail!("mpv exited at startup ({status})");
                }
                tokio::time::sleep(Duration::from_millis(5)).await
            }
            Err(e) => bail!("mpv IPC pipe never appeared: {e}"),
        }
    }
}

impl Mpv {
    /// Starts mpv, drawing into the window `wid`.
    pub fn start(tx_ui: smol::channel::Sender<Event>, wid: isize, settings: &Settings) -> Result<Arc<Mpv>> {
        let pipe = format!(r"\\.\pipe\clipdat-mpv-{}", std::process::id());
        let exe = super::util::sidecar("mpv")?;

        let mut cmd = Command::new(&exe);
        cmd.args([
            format!("--wid={wid}"),
            format!("--input-ipc-server={pipe}"),
            "--no-config".into(),
            "--idle=yes".into(),
            "--force-window=yes".into(),
            "--keep-open=yes".into(),
            "--osd-level=0".into(),
            "--osd-bar=no".into(),
            "--input-default-bindings=no".into(),
            "--input-vo-keyboard=no".into(),
            "--input-cursor=no".into(),
            "--cursor-autohide=no".into(),
            "--window-dragging=no".into(),
            format!("--hwdec={}", settings.hwdec),
            format!("--volume={}", settings.volume),
            format!("--loop-file={}", if settings.repeat { "inf" } else { "no" }),
            // Compiling shaders is most of the wait for the first picture. Once per PC is enough.
            format!("--gpu-shader-cache-dir={}", super::settings::cache_dir().join("shaders").display()),
            "--vo=gpu-next".into(),
            "--gpu-api=d3d11".into(),
            "--hr-seek=yes".into(),
            // Local files don't need a big cache; keep memory low.
            "--demuxer-max-bytes=48MiB".into(),
            "--demuxer-max-back-bytes=16MiB".into(),
            "--audio-display=no".into(),
            "--volume-max=150".into(),
            "--background-color=#000000".into(),
            "--terminal=no".into(),
        ]);
        cmd.kill_on_drop(true).creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let _rt = super::rt().enter();
        let child = cmd.spawn().with_context(|| format!("spawning {}", exe.display()))?;
        super::util::bind_to_job(&child);

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let mpv = Arc::new(Mpv {
            tx,
            next_id: AtomicU64::new(1),
            pending: Arc::new(Mutex::new(HashMap::new())),
            child: Arc::new(Mutex::new(Some(child))),
        });

        // Reader: replies resolve pending requests, events go to the UI.
        // time-pos fires every frame (144+/s); coalesce it to ~60 Hz.
        let pending = mpv.pending.clone();
        {
            let ui = tx_ui.clone();
            let child = mpv.child.clone();
            tokio::spawn(async move {
                let client = match connect(&pipe, &child).await {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = ui.try_send(Event::Mpv(json!({"event": "mpv-failed", "error": e.to_string()})));
                        return;
                    }
                };
                let (rd, mut wr) = tokio::io::split(client);
                tokio::spawn(async move {
                    while let Some(mut line) = rx.recv().await {
                        line.push('\n');
                        if wr.write_all(line.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                });
                let mut lines = BufReader::new(rd).lines();
                let mut last_emit = Instant::now() - Duration::from_secs(1);
                let mut held: Option<Value> = None;
                loop {
                    let line = tokio::select! {
                        line = lines.next_line() => line,
                        // Nothing came after it (e.g. the last seek while paused).
                        _ = tokio::time::sleep_until((last_emit + TIME_EVERY).into()), if held.is_some() => {
                            last_emit = Instant::now();
                            let _ = ui.try_send(Event::Prop("time-pos".into(), held.take().unwrap_or_default()));
                            continue;
                        }
                    };
                    let Ok(Some(line)) = line else { break };
                    let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                    if let Some(id) = msg.get("request_id").and_then(Value::as_u64) {
                        if let Some(tx) = pending.lock().await.remove(&id) {
                            let ok = msg.get("error").and_then(Value::as_str) == Some("success");
                            let _ = tx.send(if ok {
                                Ok(msg.get("data").cloned().unwrap_or(Value::Null))
                            } else {
                                Err(msg["error"].as_str().unwrap_or("error").to_string())
                            });
                        }
                        continue;
                    }
                    match msg.get("event").and_then(Value::as_str) {
                        Some("property-change") => {
                            let name = msg["name"].as_str().unwrap_or_default();
                            if name == "time-pos" {
                                if last_emit.elapsed() >= TIME_EVERY {
                                    last_emit = Instant::now();
                                    held = None;
                                    let _ = ui.try_send(Event::Prop(name.to_string(), msg["data"].clone()));
                                } else {
                                    held = Some(msg["data"].clone());
                                }
                            } else {
                                let _ = ui.try_send(Event::Prop(name.to_string(), msg["data"].clone()));
                            }
                        }
                        Some(_) => {
                            let _ = ui.try_send(Event::Mpv(msg.clone()));
                        }
                        None => {}
                    }
                }
                let _ = ui.try_send(Event::Mpv(json!({"event": "mpv-exited"})));
            });
        }
        for (i, name) in OBSERVED.iter().enumerate() {
            mpv.send_raw(json!({"command": ["observe_property", i + 1, name]}));
        }

        Ok(mpv)
    }

    /// Plays `path` from `start` with the sound of `listen`. They are options of this one file:
    /// decided before it opens, there's no jump once it plays, and the next file starts clean.
    ///
    /// With `looping` it stays on the first moment of that, see `stop_looping`.
    pub fn load(&self, path: &str, start: Option<f64>, listen: &Listen, paused: bool, looping: bool) {
        let (aid, graph) = match listen {
            Listen::Auto => ("auto".to_string(), ""),
            Listen::Off => ("no".into(), ""),
            Listen::Track(id) => (id.to_string(), ""),
            Listen::Graph(g) => ("auto".into(), g.as_str()),
        };
        let (a, b) = match looping {
            true => (format!("{:.3}", start.unwrap_or(0.0)), format!("{:.3}", start.unwrap_or(0.0) + 0.2)),
            false => ("no".into(), "no".into()),
        };
        let start = start.map_or("none".to_string(), |t| format!("{t:.3}"));
        self.command_nowait(vec![json!("set_property"), json!("pause"), json!(paused)]);
        let options = json!({"start": start, "aid": aid, "lavfi-complex": graph, "ab-loop-a": a, "ab-loop-b": b});
        self.command_nowait(vec![json!("loadfile"), json!(path), json!("replace"), json!(-1), options]);
    }

    /// How closely `time-pos` is followed: with every frame, or only once a second and then as text
    /// ("00:01:23"), for when nobody sees it.
    pub fn follow_time(&self, closely: bool) {
        self.command_nowait(vec![json!("unobserve_property"), json!(1)]);
        self.command_nowait(vec![json!(if closely { "observe_property" } else { "observe_property_string" }), json!(1), json!("time-pos")]);
    }

    pub fn stop_looping(&self) {
        for p in ["ab-loop-a", "ab-loop-b"] {
            self.command_nowait(vec![json!("set_property"), json!(p), json!("no")]);
        }
    }

    fn send_raw(&self, v: Value) {
        let _ = self.tx.send(v.to_string());
    }

    /// Send a command and wait for mpv's reply.
    #[allow(dead_code)]
    pub async fn command(&self, args: Vec<Value>) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1_000;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        self.send_raw(json!({"command": args, "request_id": id}));
        match tokio::time::timeout(Duration::from_secs(10), rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(anyhow!("mpv: {e}")),
            _ => {
                self.pending.lock().await.remove(&id);
                Err(anyhow!("mpv did not reply"))
            }
        }
    }

    /// Fire-and-forget (used for scrubbing, where only the latest seek matters).
    pub fn command_nowait(&self, args: Vec<Value>) {
        self.send_raw(json!({"command": args}));
    }

    #[allow(dead_code)]
    pub async fn kill(&self) {
        if let Some(mut c) = self.child.lock().await.take() {
            let _ = c.kill().await;
        }
    }
}
