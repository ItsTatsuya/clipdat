//! Everything that isn't UI: mpv control, probing, NVENC exports, settings, OS glue.
//! Runs on a tokio runtime; talks to the GPUI app through `Event`s on a channel.

pub mod export;
pub mod layout;
pub mod gpu;
pub mod instance;
pub mod media;
pub mod mpv;
pub mod settings;
pub mod update;
pub mod util;

use std::sync::OnceLock;

use serde_json::Value;

pub enum Event {
    /// An observed mpv property changed.
    Prop(String, Value),
    /// Any other mpv event (file-loaded, end-file, …).
    Mpv(Value),
    /// Export job progress / completion.
    Job(export::JobEvent),
    /// Another instance (or Explorer) asked us to open a file.
    OpenFile(String),
}

pub fn rt() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("clipdat-io")
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}

/// Run a future on the backend runtime and await it from any executor (e.g. GPUI's).
/// Dropping the returned future stops the work (and kills the sidecar it was running).
pub fn run<F, T>(f: F) -> impl std::future::Future<Output = T>
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);
    impl<T> Drop for AbortOnDrop<T> {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let mut task = AbortOnDrop(rt().spawn(f));
    async move { (&mut task.0).await.expect("backend task failed") }
}
