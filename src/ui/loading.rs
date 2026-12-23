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
