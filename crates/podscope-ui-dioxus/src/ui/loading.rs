//! Shared accessible loading indicator for asynchronous page content.

use dioxus::prelude::*;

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
pub fn NoNumbers(error: String, text: String) -> Element {
    let class = if podscope_observability::is_absent(&error) {
        "dim node-resource-hint"
    } else {
        "drawer-tab-error"
    };
    rsx! {
        div { class, "{text}" }
    }
}
