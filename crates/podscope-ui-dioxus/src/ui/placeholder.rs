//! Generic "not implemented yet" page.

use dioxus::prelude::*;

#[component]
pub fn PlaceholderPage(title: String, hint: String) -> Element {
    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "{title}" }
            }
            div { class: "page-body",
                div { class: "page-placeholder",
                    div { class: "placeholder-icon", "◌" }
                    div { "{title}" }
                    if !hint.is_empty() {
                        div { style: "margin-top: 8px; font-size: 12.5px;", "{hint}" }
                    }
                }
            }
        }
    }
}
