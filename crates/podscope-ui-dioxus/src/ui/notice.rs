//! What the user has to hear although the page it is about is gone, such as how
//! a change to a cluster went.

use std::time::Duration;

use dioxus::prelude::*;
use futures::StreamExt;
use podscope_core::notice::subscribe;

#[derive(Clone, PartialEq)]
struct Notice {
    id: u64,
    ok: bool,
    text: String,
}

/// Results whose page is gone, oldest first.
static NOTICES: GlobalSignal<Vec<Notice>> = Signal::global(Vec::new);

/// How long good news stays. Bad news stays until it is closed.
const SHOWN: Duration = Duration::from_secs(10);

/// Adds a notice and returns its id.
fn show(ok: bool, text: String) -> u64 {
    let id = NOTICES.peek().last().map_or(0, |last| last.id + 1);
    NOTICES.write().push(Notice { id, ok, text });
    id
}

async fn show_for_a_while(ok: bool, text: String) {
    let id = show(ok, text);
    if ok {
        tokio::time::sleep(SHOWN).await;
        NOTICES.write().retain(|notice| notice.id != id);
    }
}

/// Tells about something that went wrong and has no page of its own.
pub fn problem(text: String) {
    show(false, text);
}

/// Shows the notices of this window.
#[component]
pub fn Notices() -> Element {
    use_future(|| async {
        let mut from_core = subscribe();
        while let Some(notice) = from_core.next().await {
            spawn(show_for_a_while(notice.ok, notice.text));
        }
    });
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
