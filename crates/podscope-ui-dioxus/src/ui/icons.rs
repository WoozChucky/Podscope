//! The icons of buttons: plain strokes on a 24 by 24 grid, drawn for
//! this app.

use dioxus::prelude::*;

pub use podscope_core::object_menu::IconName;

#[component]
pub fn Icon(name: IconName) -> Element {
    rsx! {
        svg {
            width: "16",
            height: "16",
            view_box: "0 0 24 24",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "1.8",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            "aria-hidden": "true",
            for d in name.strokes() {
                path { d: "{d}" }
            }
        }
    }
}

/// The symbol of a page or a command, like [`podscope_core::symbols`].
#[component]
pub fn Symbol(symbol: String) -> Element {
    let Some(strokes) = podscope_core::symbols::strokes(&symbol) else {
        return rsx! { "{symbol}" };
    };
    rsx! {
        svg {
            class: "symbol",
            view_box: "0 0 24 24",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "1.8",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            "aria-hidden": "true",
            for d in strokes {
                path { d: "{d}" }
            }
        }
    }
}
