//! Shared accessible loading indicator for asynchronous page content.

use dioxus::prelude::*;
use podscope_core::charts::Note;

#[component]
pub fn LoadingIndicator(message: String) -> Element {
    rsx! {
        div { class: "loading-indicator", role: "status", aria_live: "polite",
            div { class: "spinner", aria_hidden: "true" }
            span { "{message}" }
        }
    }
}

/// Says why numbers are missing. Quietly, if the cluster just has no such
/// source: that is no error.
#[component]
pub fn NoNumbers(note: Note) -> Element {
    let class = if note.is_error {
        "drawer-tab-error"
    } else {
        "dim node-resource-hint"
    };
    rsx! {
        div { class, "{note.text}" }
    }
}
