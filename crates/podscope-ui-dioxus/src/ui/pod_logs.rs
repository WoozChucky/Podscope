//! Pod log viewer: streams container logs into a bottom-dock tab (see
//! [`crate::ui::dock`]) with a container dropdown (the pod is fixed — a dock
//! tab is per-pod), follow / timestamps / previous toggles, search
//! & filtering with match highlighting, and a Download (Visible / All Logs)
//! action.
//!
//! It is drawn from [`podscope_core::log_view`]. Here the API timestamp prefix
//! (when enabled) gets its own dimmed span, and search matches are highlighted,
//! with an outline on the active one.
//!
//! Rendering is virtualized: only the rows intersecting the scroll viewport are
//! mounted, so multi-thousand-line logs stay responsive.

use std::rc::Rc;

use dioxus::html::events::{MountedEvent, ScrollBehavior, ScrollEvent};
use dioxus::html::geometry::PixelsVector2D;
use dioxus::prelude::*;
use podscope_core::log_view::{
    LogMessage as M, LogRequest, LogView, ALL_CONTAINERS, CONTAINER_HINT,
};
use podscope_core::logs::match_scroll_top;

use crate::k8s::ClusterConn;
use crate::part::use_part;

/// Rendered line height in px — must match `.logs-line` in main.css.
const LINE_HEIGHT: f64 = 19.0;
/// Extra rows rendered above/below the viewport so fast scrolling doesn't
/// expose blank space.
const OVERSCAN: usize = 12;

/// Save `content` to a user-chosen file via the native save dialog. Cancelling
/// the dialog is not an error.
fn save_log(name: String, content: String) {
    spawn(async move {
        if let Some(handle) = rfd::AsyncFileDialog::new()
            .set_file_name(&name)
            .save_file()
            .await
        {
            let _ = std::fs::write(handle.path(), content);
        }
    });
}

fn scroll_to(view: Rc<MountedData>, top: f64) {
    spawn(async move {
        let _ = view
            .scroll(PixelsVector2D::new(0.0, top), ScrollBehavior::Instant)
            .await;
    });
}

#[component]
pub fn PodLogs(
    conn: ClusterConn,
    namespace: String,
    pod: String,
    /// Container to stream first, when the caller knows it (dock tabs open
    /// without one — the pod's first container is used instead).
    initial_container: Option<String>,
) -> Element {
    // The line to scroll to, once it is drawn.
    let mut show_line = use_signal(|| None::<usize>);
    let logs = use_part(
        || LogView::new(conn.client.clone(), &namespace, &pod, initial_container),
        move |_, request| match request {
            LogRequest::ShowLine(line) => show_line.set(Some(line)),
            LogRequest::Save { name, text } => save_log(name, text),
        },
    );

    // Virtual-list scroll state: pixels scrolled from the top and the
    // viewport height in px (updated from onscroll / onmounted).
    let mut scroll_top = use_signal(|| 0.0f64);
    let mut viewport_h = use_signal(|| 600.0f64);
    // Mounted handle of the log container, for programmatic scrolling
    // (match navigation, follow auto-scroll).
    let mut view_data = use_signal(|| None::<Rc<MountedData>>);
    let mut dl_menu = use_signal(|| false);

    // Store the log container's mounted handle so effects can scroll it, and
    // capture the initial viewport height.
    let on_view_mount = move |ev: MountedEvent| {
        let data = ev.data();
        view_data.set(Some(data.clone()));
        // Capture the viewport height once for the virtual list (the
        // onscroll handler keeps it updated afterwards).
        spawn(async move {
            if let Ok(rect) = data.get_client_rect().await {
                let h = rect.size.height;
                if h > 0.0 {
                    viewport_h.set(h);
                }
            }
        });
    };
    let on_scroll = move |ev: ScrollEvent| {
        let d = ev.data();
        scroll_top.set(d.scroll_top());
        let ch = d.client_height() as f64;
        if ch > 0.0 {
            viewport_h.set(ch);
        }
    };

    // Scroll the match towards the top of the viewport.
    use_effect(move || {
        if let Some(line) = show_line() {
            let target = match_scroll_top(line, LINE_HEIGHT, *viewport_h.peek());
            scroll_top.set(target);
            if let Some(view) = view_data.peek().clone() {
                scroll_to(view, target);
            }
        }
    });
    // Keep the view pinned to the newest line while following. This runs again
    // whenever the lines change.
    let followed = use_memo(move || {
        let logs = logs.read();
        logs.follow.then(|| logs.version())
    });
    use_effect(move || {
        if followed().is_none() {
            return;
        }
        let Some(view) = view_data.read().clone() else {
            return;
        };
        spawn(async move {
            if let Ok(size) = view.get_scroll_size().await {
                scroll_to(view, size.height);
            }
        });
    });

    let model = logs.read();
    let total = model.len();
    let first = ((*scroll_top.read() / LINE_HEIGHT) as usize).saturating_sub(OVERSCAN);
    let rows = (*viewport_h.read() / LINE_HEIGHT).ceil() as usize + OVERSCAN * 2;
    let last = (first + rows).min(total);
    let pad_top = (first as f64) * LINE_HEIGHT;
    let pad_bottom = (total.saturating_sub(last) as f64) * LINE_HEIGHT;
    let container = model.container.as_deref().unwrap_or_default();
    let toggle_class = |on: bool| {
        if on {
            "logs-search-toggle on"
        } else {
            "logs-search-toggle"
        }
    };

    rsx! {
        div { class: "logs-panel",
            div { class: "logs-toolbar",
                if !model.containers.is_empty() {
                    select {
                        class: "container-select",
                        title: CONTAINER_HINT,
                        aria_label: "Container",
                        onchange: move |ev: FormEvent| {
                            let name = ev.value();
                            logs.send(M::PickContainer((!name.is_empty()).then_some(name)));
                        },
                        option { value: "", selected: container.is_empty(), {ALL_CONTAINERS} }
                        for c in model.containers.iter() {
                            option { value: "{c}", selected: *c == container, "{c}" }
                        }
                    }
                }
                label { class: "logs-toggle",
                    input {
                        r#type: "checkbox",
                        checked: model.follow,
                        oninput: move |ev: FormEvent| logs.send(M::Follow(ev.checked())),
                    }
                    "Follow"
                }
                label { class: "logs-toggle",
                    input {
                        r#type: "checkbox",
                        checked: model.timestamps,
                        oninput: move |ev: FormEvent| logs.send(M::Timestamps(ev.checked())),
                    }
                    "Timestamps"
                }
                label { class: "logs-toggle",
                    input {
                        r#type: "checkbox",
                        checked: model.previous,
                        oninput: move |ev: FormEvent| logs.send(M::Previous(ev.checked())),
                    }
                    "Previous"
                }
                div { class: "toolbar-spacer" }

                // ---- search box, match navigation, mode toggles ----
                div { class: "logs-search",
                    input {
                        class: "logs-search-input",
                        r#type: "text",
                        placeholder: "Search in logs",
                        spellcheck: false,
                        value: "{model.query}",
                        oninput: move |ev: FormEvent| logs.send(M::Search(ev.value())),
                        onkeydown: move |ev: KeyboardEvent| {
                            if ev.key() == Key::Enter {
                                ev.prevent_default();
                                logs.send(if ev.modifiers().shift() {
                                    M::PreviousMatch
                                } else {
                                    M::NextMatch
                                });
                            } else if ev.key() == Key::Escape {
                                ev.prevent_default();
                                logs.send(M::Search(String::new()));
                            }
                        },
                    }
                    if model.is_searching() {
                        span { class: "logs-search-count", {model.match_text()} }
                        button {
                            class: "logs-search-nav",
                            title: "Previous match (Shift+Enter)",
                            disabled: !model.has_matches(),
                            onclick: move |_| logs.send(M::PreviousMatch),
                            "‹"
                        }
                        button {
                            class: "logs-search-nav",
                            title: "Next match (Enter)",
                            disabled: !model.has_matches(),
                            onclick: move |_| logs.send(M::NextMatch),
                            "›"
                        }
                    }
                    button {
                        class: toggle_class(model.case_sensitive),
                        title: "Match case",
                        onclick: move |_| logs.send(M::ToggleCase),
                        "Aa"
                    }
                    button {
                        class: toggle_class(model.is_regex),
                        title: "Regular expression",
                        onclick: move |_| logs.send(M::ToggleRegex),
                        ".*"
                    }
                    button {
                        class: toggle_class(model.is_filter),
                        title: model.filter_hint(),
                        onclick: move |_| logs.send(M::ToggleFilter),
                        "Filter"
                    }
                }

                if model.is_streaming {
                    span { class: "logs-status",
                        span { class: "status-dot ok" }
                        "streaming"
                    }
                }
                span { class: "logs-count dim", {model.count_text()} }

                // ---- download menu ----
                div { class: "logs-download",
                    button {
                        class: "btn",
                        title: model.download_hint(),
                        disabled: !model.can_download(),
                        onclick: move |ev: MouseEvent| {
                            ev.stop_propagation();
                            dl_menu.set(!dl_menu());
                        },
                        if model.is_downloading { "Downloading…" } else { "Download ▾" }
                    }
                    if dl_menu() {
                        div { class: "ctx-backdrop", onclick: move |_| dl_menu.set(false) }
                        div { class: "ask-menu logs-download-menu",
                            button {
                                class: "ask-menu-item",
                                onclick: move |_| {
                                    dl_menu.set(false);
                                    logs.send(M::DownloadShown);
                                },
                                "Visible Logs"
                            }
                            button {
                                class: "ask-menu-item",
                                onclick: move |_| {
                                    dl_menu.set(false);
                                    logs.send(M::DownloadAll);
                                },
                                "All Logs"
                            }
                        }
                    }
                }
                button {
                    class: "btn",
                    title: "Clear logs",
                    onclick: move |_| logs.send(M::Clear),
                    "Clear"
                }
            }
            if let Some(err) = &model.error {
                div { class: "logs-error",
                    span { "{err}" }
                    button {
                        class: "btn",
                        onclick: move |_| logs.send(M::Retry),
                        "Retry"
                    }
                }
            }
            div {
                class: "logs-view",
                onscroll: on_scroll,
                onmounted: on_view_mount,
                div { class: "logs-spacer", style: "height: {pad_top}px;" }
                for li in first..last {
                    div {
                        key: "ln{li}",
                        class: "logs-line",
                        for p in model.pieces(li) {
                            span {
                                class: if p.ts {
                                    "logs-ts"
                                } else if p.active {
                                    "logs-hl active"
                                } else if p.hl {
                                    "logs-hl"
                                } else {
                                    ""
                                },
                                style: p.style.as_ref().map(|st| st.css(!p.hl)).unwrap_or_default(),
                                "{p.text}"
                            }
                        }
                    }
                }
                div { class: "logs-spacer", style: "height: {pad_bottom}px;" }
            }
        }
    }
}
