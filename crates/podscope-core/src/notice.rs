//! What the user has to hear although the part it is about is gone.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use futures::channel::mpsc::{unbounded, UnboundedReceiver, UnboundedSender};

#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub ok: bool,
    pub text: String,
}

/// What to tell about a result: `done` or the error.
pub fn outcome<T>(result: &anyhow::Result<T>, done: impl FnOnce(&T) -> String) -> (bool, String) {
    match result {
        Ok(value) => (true, done(value)),
        Err(e) => (false, format!("{e:#}")),
    }
}

/// The windows that show notices.
static WINDOWS: Mutex<Vec<UnboundedSender<Notice>>> = Mutex::new(Vec::new());

/// How many changes to a cluster have not finished yet.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// Why Podscope does not end while a cluster is being changed.
pub const BUSY: &str = "A change to a cluster is still running. Try again when it is done.";

/// Whether a change to a cluster would be cut off if Podscope ended now.
pub fn is_running() -> bool {
    RUNNING.load(Ordering::Relaxed) > 0
}

/// Counts a change as running for as long as it exists.
pub struct Running(());

impl Running {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        RUNNING.fetch_add(1, Ordering::Relaxed);
        Self(())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Shows a notice in every window that listens.
pub fn show(ok: bool, text: String) {
    let notice = Notice { ok, text };
    let mut windows = WINDOWS.lock().unwrap();
    windows.retain(|window| window.unbounded_send(notice.clone()).is_ok());
}

/// The notices from now on.
pub fn subscribe() -> UnboundedReceiver<Notice> {
    let (sender, receiver) = unbounded();
    WINDOWS.lock().unwrap().push(sender);
    receiver
}
