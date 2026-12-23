//! Changes to a cluster that outlive the page they were started on.
//!
//! Dioxus drops the tasks of a page when the user goes to another one. What
//! has been started then still has to finish, and the user has to hear how it
//! went.

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use dioxus::prelude::*;

#[derive(Clone, PartialEq)]
struct Notice {
    id: u64,
    ok: bool,
    text: String,
}

/// Results whose page is gone, oldest first.
static NOTICES: GlobalSignal<Vec<Notice>> = Signal::global(Vec::new);

/// How many changes have not finished yet.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// Whether a change to a cluster would be cut off if Podscope ended now.
pub fn is_running() -> bool {
    RUNNING.load(Ordering::Relaxed) > 0
}

/// Counts a change as running for as long as it exists.
struct Running;

impl Running {
    fn new() -> Self {
        RUNNING.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::Relaxed);
    }
}

/// How long good news stays. Bad news stays until it is closed.
const SHOWN: Duration = Duration::from_secs(10);

/// What to tell about a result: `done` or the error.
pub fn outcome<T>(result: &anyhow::Result<T>, done: impl FnOnce(&T) -> String) -> (bool, String) {
    match result {
        Ok(value) => (true, done(value)),
        Err(e) => (false, format!("{e:#}")),
    }
}

/// Runs `work` to its end, whatever becomes of the page that started it.
///
/// `then` gets the result if that page is still there, which is the case as
/// long as its signal `page` exists. Otherwise `text` says what to show in the
/// window, if anything.
pub fn run_to_end<T: Send + 'static, A: 'static>(
    cluster: &str,
    page: Signal<A>,
    work: impl Future<Output = anyhow::Result<T>> + Send + 'static,
    text: impl FnOnce(&anyhow::Result<T>) -> Option<(bool, String)> + 'static,
    then: impl FnOnce(anyhow::Result<T>) + 'static,
) {
    let running = Running::new();
    let work = tokio::spawn(async move {
        let _running = running;
        work.await
    });
    let cluster = cluster.to_string();
    dioxus::core::spawn_forever(async move {
        let result = work.await.unwrap_or_else(|e| Err(anyhow::anyhow!(e)));
        if page.try_peek().is_ok() {
            then(result);
            return;
        }
        let Some((ok, text)) = text(&result) else {
            return;
        };
        let id = show(ok, format!("{cluster}: {text}"));
        if ok {
            tokio::time::sleep(SHOWN).await;
            NOTICES.write().retain(|notice| notice.id != id);
        }
    });
}

/// Adds a notice and returns its id.
fn show(ok: bool, text: String) -> u64 {
    let id = NOTICES.peek().last().map_or(0, |last| last.id + 1);
    NOTICES.write().push(Notice { id, ok, text });
    id
}

/// Tells about something that went wrong and has no page of its own.
pub fn problem(text: String) {
    show(false, text);
}

/// Shows the notices of this window.
#[component]
pub fn Notices() -> Element {
    let notices = NOTICES.read().clone();
    if notices.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "notices", role: "status",
            for Notice { id, ok, text } in notices {
                div {
                    key: "{id}",
                    class: if ok { "page-status ok" } else { "page-status err" },
                    span { "{text}" }
                    button {
                        class: "btn-link",
                        "aria-label": "Dismiss",
                        title: "Dismiss",
                        onclick: move |_| NOTICES.write().retain(|notice| notice.id != id),
                        "✕"
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_runs_until_it_is_dropped() {
        assert!(!is_running());
        let first = Running::new();
        let second = Running::new();
        drop(first);
        assert!(is_running());
        drop(second);
        assert!(!is_running());
    }
}
