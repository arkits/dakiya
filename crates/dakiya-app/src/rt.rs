//! The tokio runtime that owns all network and database work.
//!
//! gpui has its own executors. Its tasks await tokio join handles, which work
//! on any executor.

use std::future::Future;
use std::sync::OnceLock;

use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .thread_name("dakiya-io")
            .enable_all()
            .build()
            .expect("starting the tokio runtime")
    })
}

pub fn spawn<T: Send + 'static>(f: impl Future<Output = T> + Send + 'static) -> JoinHandle<T> {
    runtime().spawn(f)
}

/// Stops the work when the UI task awaiting it is dropped, e.g. because
/// another message was selected in the meantime.
struct AbortOnDrop<T>(JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn join<T>(h: JoinHandle<T>) -> T {
    let mut h = AbortOnDrop(h);
    match (&mut h.0).await {
        Ok(v) => v,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

/// Run async work on tokio and await it from the UI.
pub async fn io<T: Send + 'static>(f: impl Future<Output = T> + Send + 'static) -> T {
    join(runtime().spawn(f)).await
}

/// Run blocking work off the UI thread.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    join(runtime().spawn_blocking(f)).await
}
