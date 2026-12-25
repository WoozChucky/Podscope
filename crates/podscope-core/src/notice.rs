//! What the user has to hear although the part it is about is gone.

use std::sync::Mutex;
use std::time::{Duration, Instant};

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

/// The names of the clusters with changes that have not finished yet, once for
/// each change.
static RUNNING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Why Podscope does not end while a cluster is being changed.
pub const BUSY: &str = "A change to a cluster is still running. Try again when it is done.";

/// Whether a change to a cluster would be cut off if Podscope ended now.
pub fn is_running() -> bool {
    !RUNNING.lock().unwrap().is_empty()
}

/// Whether one of these clusters is being changed.
pub fn is_changing(clusters: &[String]) -> bool {
    let running = RUNNING.lock().unwrap();
    running.iter().any(|cluster| clusters.contains(cluster))
}

/// How long Podscope stays for a change after its last window is gone.
const STAYS: Duration = Duration::from_secs(5 * 60);

/// Waits for the changes that still run. For the end of Podscope, which would
/// cut them off. The last window asks before that, but not everything that ends
/// Podscope goes through it.
pub fn finish_changes() {
    wait_for_changes(STAYS);
}

/// Returns whether all changes are done.
fn wait_for_changes(at_most: Duration) -> bool {
    let start = Instant::now();
    while is_running() {
        if start.elapsed() >= at_most {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// Counts a change to a cluster as running for as long as it exists.
pub struct Running(String);

impl Running {
    /// `cluster` is the name of its context.
    pub fn new(cluster: &str) -> Self {
        RUNNING.lock().unwrap().push(cluster.to_string());
        Self(cluster.to_string())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut running = RUNNING.lock().unwrap();
        if let Some(at) = running.iter().position(|cluster| *cluster == self.0) {
            running.swap_remove(at);
        }
    }
}

/// Shows a notice in every window that listens.
pub fn show(ok: bool, text: String) {
    let notice = Notice { ok, text };
    let mut windows = WINDOWS.lock().unwrap();
    windows.retain(|window| window.unbounded_send(notice.clone()).is_ok());
}

/// How many windows show notices.
pub fn windows() -> usize {
    let mut windows = WINDOWS.lock().unwrap();
    windows.retain(|window| !window.is_closed());
    windows.len()
}

/// The notices from now on.
pub fn subscribe() -> UnboundedReceiver<Notice> {
    let (sender, receiver) = unbounded();
    WINDOWS.lock().unwrap().push(sender);
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_waits_for_a_change_but_not_forever() {
        let running = Running::new("busy");
        assert!(is_changing(&["other".into(), "busy".into()]));
        assert!(!is_changing(&["other".into()]));
        assert!(!wait_for_changes(Duration::from_millis(50)));
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(running);
        });
        // Other tests can be changing something too.
        assert!(wait_for_changes(Duration::from_secs(20)));
    }
}
