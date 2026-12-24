//! Interactive pod terminal: a shell in a pod container, drawn from
//! [`podscope_core::terminal_view`]. Hosted as a bottom-dock tab, with the
//! container selector.

use std::rc::Rc;

use dioxus::html::ModifiersInteraction;
use dioxus::prelude::*;
use podscope_core::terminal_session::{row_spans, SpanView, RENDER_INTERVAL, SCROLL_STEP};
use podscope_core::terminal_view::{
    TerminalMessage as M, TerminalView, CONNECTING_TEXT, HISTORY_TEXT, LOADING_TEXT, RESTART_HINT,
};

use crate::k8s::ClusterConn;
use crate::part::{use_part, Part};
use crate::ui::loading::LoadingIndicator;

/// Terminal pane for a dock tab: container selector + restart + the session
/// grid.
#[component]
pub fn TerminalPane(
    conn: ClusterConn,
    namespace: String,
    pod: String,
    /// Container to exec first, when the caller knows it.
    initial_container: Option<String>,
    /// Whether the pane is in view.
    shown: bool,
) -> Element {
    let terminal = use_part(
        || {
            let client = conn.client.clone();
            TerminalView::new(client, &namespace, &pod, initial_container, RENDER_INTERVAL)
        },
        |_, ()| {},
    );
    let model = terminal.read();

    rsx! {
        div { class: "dock-term",
            div { class: "term-toolbar",
                if model.has_choice() {
                    select {
                        class: "container-select",
                        title: "Container",
                        onchange: move |ev: FormEvent| terminal.send(M::PickContainer(ev.value())),
                        for c in model.containers.iter() {
                            option { value: "{c}", selected: *c == model.container, "{c}" }
                        }
                    }
                }
                span { class: "term-cmd dim", "/bin/sh" }
                div { class: "toolbar-spacer" }
                button {
                    class: "btn",
                    title: RESTART_HINT,
                    onclick: move |_| terminal.send(M::Restart),
                    "Restart"
                }
            }
            // The grid is a fixed 28-row surface; in the (shorter) dock it
            // scrolls inside the pane instead of the page.
            div { class: "dock-term-body",
                // dioxus only honours vnode keys when diffing fragment/list
                // children, so the session is rendered through a single-item
                // keyed loop. Another session mounts a new grid, which takes
                // the keyboard.
                if !model.is_loaded {
                    LoadingIndicator { message: LOADING_TEXT.to_string() }
                } else {
                    for session in [model.session()] {
                        TermSession { key: "{session}", terminal, shown }
                    }
                }
            }
        }
    }
}

/// The screen of one session.
#[component]
fn TermSession(terminal: Part<TerminalView>, shown: bool) -> Element {
    let on_key = move |ev: KeyboardEvent| {
        let bytes = terminal.read().key(ev.code(), &ev.key(), ev.modifiers());
        // Without any, the key is left to the app, which gets the event next.
        if let Some(bytes) = bytes {
            ev.prevent_default();
            terminal.send(M::Input(bytes));
        }
    };

    // Wheel scrolls the virtual scrollback (the grid itself never scrolls).
    let on_wheel = move |ev: WheelEvent| {
        let dy = ev.delta().strip_units().y;
        if dy == 0.0 {
            return;
        }
        ev.prevent_default();
        let rows = if dy > 0.0 { -SCROLL_STEP } else { SCROLL_STEP };
        terminal.send(M::Scroll(rows));
    };

    // Take the keyboard whenever the grid comes into view.
    let mut grid = use_signal(|| None::<Rc<MountedData>>);
    use_effect(use_reactive!(|shown| {
        if let Some(grid) = grid().filter(|_| shown) {
            spawn(async move {
                let _ = grid.set_focus(true).await;
            });
        }
    }));

    let model = terminal.read();
    let view = model.view();

    rsx! {
        if model.is_connecting() {
            LoadingIndicator { message: CONNECTING_TEXT.to_string() }
        }
        div {
            class: "term-grid",
            tabindex: 0,
            onkeydown: on_key,
            onwheel: on_wheel,
            onmounted: move |ev: MountedEvent| grid.set(Some(ev.data())),
            for (i, row) in view.rows.iter().enumerate() {
                div {
                    class: "term-row",
                    for sp in row_spans(row, view.cursor.filter(|c| c.0 == i).map(|c| c.1)) {
                        span { style: "{span_style(&sp)}", "{sp.text}" }
                    }
                }
            }
        }
        if view.offset > 0 {
            div { class: "term-scrolled", {HISTORY_TEXT} }
        }
        if let Some(msg) = &model.ended {
            div { class: "term-ended", "{msg}" }
        }
    }
}

/// CSS for one span's resolved colors/flags.
fn span_style(sp: &SpanView) -> String {
    let mut s = format!(
        "color:#{:02x}{:02x}{:02x};background:#{:02x}{:02x}{:02x}",
        sp.fg.r, sp.fg.g, sp.fg.b, sp.bg.r, sp.bg.g, sp.bg.b
    );
    if sp.flags & 1 != 0 {
        s.push_str(";font-weight:600");
    }
    if sp.flags & 2 != 0 {
        s.push_str(";text-decoration:underline");
    }
    s
}
