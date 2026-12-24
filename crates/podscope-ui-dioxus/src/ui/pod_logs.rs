//! Pod log viewer: streams container logs into a bottom-dock tab (see
//! [`crate::ui::dock`]) with a container dropdown (the pod is fixed — a dock
//! tab is per-pod), follow / timestamps / previous toggles, search
//! & filtering with match highlighting, and a Download (Visible / All Logs)
//! action.
//!
//! The component is self-contained: it fetches the pod's container list
//! itself and streams either the picked container or all containers concurrently.
//!
//! Search, line layout and the log streams are in [`podscope_core::logs`].
//! Here the API timestamp prefix (when enabled) gets its own dimmed span, and
//! search matches are highlighted, with an outline on the active one.
//!
//! Rendering is virtualized: lines live in a ring buffer and
//! only the rows intersecting the scroll viewport are mounted, so
//! multi-thousand-line logs stay responsive.

use std::rc::Rc;

use dioxus::html::events::{MountedEvent, ScrollBehavior, ScrollEvent};
use dioxus::html::geometry::PixelsVector2D;
use dioxus::prelude::*;
use futures::StreamExt;
use k8s_openapi::api::core::v1::Pod;
use kube::api::Api;
use podscope_core::logs::{self, Match, SearchState};

use crate::ansi;
use crate::k8s::ClusterConn;

/// Rendered line height in px — must match `.logs-line` in main.css.
const LINE_HEIGHT: f64 = 19.0;
/// Extra rows rendered above/below the viewport so fast scrolling doesn't
/// expose blank space.
const OVERSCAN: usize = 12;

// ---------------------------------------------------------------- actions

/// Save `content` to a user-chosen `<pod>.log` file via the native save
/// dialog. Cancelling the dialog is not an error.
fn save_log(content: String, pod_name: &str) {
    let fname = logs::log_file_name(pod_name);
    spawn(async move {
        if let Some(handle) = rfd::AsyncFileDialog::new()
            .set_file_name(&fname)
            .save_file()
            .await
        {
            let _ = std::fs::write(handle.path(), content);
        }
    });
}

/// Download → All Logs: refetch the pod's logs and save them.
#[allow(clippy::too_many_arguments)]
fn download_all_logs(
    client: kube::Client,
    ns: String,
    pod: String,
    containers: Vec<String>,
    all_containers: bool,
    timestamps: bool,
    previous: bool,
    mut busy: Signal<bool>,
) {
    busy.set(true);
    spawn(async move {
        let text = logs::fetch_all_logs(
            client,
            &ns,
            &pod,
            &containers,
            all_containers,
            timestamps,
            previous,
        )
        .await;
        busy.set(false);
        save_log(text, &pod);
    });
}

/// Jump to match `idx` (wrapping), un-check Follow so the stream doesn't
/// yank the view back to the bottom, and scroll the match line towards the
/// top of the viewport.
fn goto_match(
    search: Memo<SearchState>,
    mut active: Signal<usize>,
    mut follow: Signal<bool>,
    mut scroll_top: Signal<f64>,
    viewport_h: Signal<f64>,
    view_data: Signal<Option<Rc<MountedData>>>,
    idx: usize,
) {
    let n = search.read().matches.len();
    if n == 0 {
        return;
    }
    let idx = logs::wrap_match(idx, n);
    active.set(idx);
    follow.set(false);
    let line_idx = search.read().matches[idx].line_idx;
    let target = logs::match_scroll_top(line_idx, LINE_HEIGHT, *viewport_h.read());
    scroll_top.set(target);
    if let Some(data) = view_data.read().clone() {
        spawn(async move {
            let _ = data
                .scroll(PixelsVector2D::new(0.0, target), ScrollBehavior::Instant)
                .await;
        });
    }
}

/// Clear the log buffers and restart the stream with the current options.
/// A plain fn (not a closure) so every handler can call it without fighting
/// closure-capture mutability rules.
fn restart_stream(
    mut lf: UseFuture,
    mut lines: Signal<Vec<String>>,
    mut plain: Signal<Vec<String>>,
    mut error: Signal<Option<String>>,
) {
    lines.set(Vec::new());
    plain.set(Vec::new());
    error.set(None);
    lf.restart();
}

/// Append one line to both buffers (raw for rendering — the ANSI codes
/// carry the colors — and stripped for searching), enforcing the line cap
/// on each.
fn push_line(mut lines: Signal<Vec<String>>, mut plain: Signal<Vec<String>>, line: String) {
    let stripped = ansi::strip(&line);
    logs::push_line(&mut lines.write(), line);
    logs::push_line(&mut plain.write(), stripped);
}

// ---------------------------------------------------------------- component

#[component]
pub fn PodLogs(
    conn: ClusterConn,
    namespace: String,
    pod: String,
    /// Container to stream first, when the caller knows it (dock tabs open
    /// without one — the pod's first container is used instead).
    initial_container: Option<String>,
) -> Element {
    // Plain (non-signal) copies for the stream closure: kube's Client is
    // cheap to clone, and the closure clones these again per invocation.
    let client = conn.client.clone();

    // The pod is fixed for the lifetime of the view (a dock tab is per-pod;
    // the toolbar's dropdown picks which container to stream).
    let mut containers = use_signal(Vec::<String>::new);
    let mut container = use_signal(|| initial_container.clone());
    let mut follow = use_signal(|| true);
    let mut timestamps = use_signal(|| false);
    let mut previous = use_signal(|| false);
    // Raw lines (ANSI codes intact — the renderer turns them into colors)
    // and a stripped mirror used for searching, so a query can never match
    // inside a color code. Both buffers stay in lockstep.
    let mut lines = use_signal(Vec::<String>::new);
    let mut plain = use_signal(Vec::<String>::new);
    let mut error = use_signal(|| None::<String>);
    let mut streaming = use_signal(|| false);

    // Virtual-list scroll state: pixels scrolled from the top and the
    // viewport height in px (updated from onscroll / onmounted).
    let mut scroll_top = use_signal(|| 0.0f64);
    let mut viewport_h = use_signal(|| 600.0f64);

    // ---- search / filter ----
    let mut query = use_signal(String::new);
    let mut case_sensitive = use_signal(|| false);
    let mut regex_mode = use_signal(|| false);
    let mut filter_mode = use_signal(|| false);
    // Active match index into SearchState::matches, clamped at render.
    let mut active = use_signal(|| 0usize);
    // A memo, not a signal set by an effect: line numbers and offsets are only
    // valid for the exact lines they were computed from, and an effect runs
    // after the render that already shows other lines.
    let search = use_memo(move || {
        logs::compute_search_state(
            &query.read(),
            case_sensitive(),
            regex_mode(),
            filter_mode(),
            &plain.read(),
        )
    });

    // Mounted handle of the log container, for programmatic scrolling
    // (match navigation, follow auto-scroll). Declared before the search
    // effect because jumping to the first match needs it.
    let mut view_data = use_signal(|| None::<Rc<MountedData>>);

    // Non-reactive memory of the last query/toggle key, so the effect can
    // tell "the user typed something" (reset the active match and scroll
    // to the first one) apart from "the stream appended a line" (keep the
    // active match where it is). A plain Rc<RefCell> — reading or writing
    // it never schedules the effect, so it can't feed itself.
    let last_key = Rc::new(std::cell::RefCell::new((
        String::new(),
        false, // case_sensitive
        false, // regex_mode
        false, // filter_mode
    )));

    // Move to the first match when the search changes, but not when the
    // stream appends a line.
    use_effect(move || {
        let q = query();
        let key = (q.clone(), case_sensitive(), regex_mode(), filter_mode());
        let changed = *last_key.borrow() != key;
        if changed {
            *last_key.borrow_mut() = key;
            let first = search.read().matches.first().map(|m| m.line_idx);
            // A new query (or toggle) restarts match navigation at the
            // first match and scrolls it into view, so the active
            // highlight is never left off-screen by a stale index.
            active.set(0);
            if !q.is_empty() {
                follow.set(false);
                if let Some(line_idx) = first {
                    let target = logs::match_scroll_top(line_idx, LINE_HEIGHT, *viewport_h.peek());
                    scroll_top.set(target);
                    if let Some(data) = view_data.peek().clone() {
                        spawn(async move {
                            let _ = data
                                .scroll(PixelsVector2D::new(0.0, target), ScrollBehavior::Instant)
                                .await;
                        });
                    }
                }
            }
        }
    });

    // Clones for the download handlers below: the stream future consumes
    // the originals, and each handler closure must be `Fn` (clone per call).
    let pod_vis = pod.clone();
    let client_dl = client.clone();
    let ns_dl = namespace.clone();
    let pod_dl = pod.clone();

    // One stream task; option changes call `restart_stream` explicitly
    // (Dioxus 0.7 `use_future` does not re-run when signals change). The
    // outer closure clones its non-Copy captures on every invocation so it
    // stays `Fn`, which `use_future` requires (it calls it on each restart).
    let log_future = use_future(move || {
        let client = client.clone();
        let namespace = namespace.clone();
        let pod = pod.clone();
        let initial_container = initial_container.clone();
        async move {
            // Resolve which container to stream before opening it: fetch the
            // pod's container list once (restarts re-use the known list),
            // then stream the requested container or the pod's first one.
            if containers.read().is_empty() {
                match logs::fetch_log_containers(&client, &namespace, &pod).await {
                    Ok(cs) => {
                        let pick = logs::pick_container(initial_container.as_ref(), &cs);
                        containers.set(cs);
                        container.set(pick);
                    }
                    Err(e) => {
                        streaming.set(false);
                        error.set(Some(e));
                        return;
                    }
                }
            }
            let selected = container.read().clone();
            let all_containers = selected.is_none();
            let selected_containers = logs::selected_containers(selected, &containers.read());
            if selected_containers.is_empty() {
                streaming.set(false);
                error.set(Some(logs::NO_CONTAINERS.to_string()));
                return;
            }
            let timestamps_on = *timestamps.read();
            let lp = logs::stream_params(*follow.read(), timestamps_on, *previous.read());
            streaming.set(true);
            let api = Api::<Pod>::namespaced(client, &namespace);
            let mut streams = logs::open_log_streams(api, &pod, &selected_containers, &lp);
            let mut errors = Vec::new();
            while let Some((source, result)) = streams.next().await {
                match result {
                    Ok(line) => {
                        let line = logs::shown_line(&source, line, all_containers, timestamps_on);
                        push_line(lines, plain, line);
                    }
                    Err(e) => {
                        error.set(Some(logs::add_stream_error(&mut errors, &source, &e)));
                    }
                }
            }
            streaming.set(false);
        }
    });

    // All handlers capture only Copy handles (signals + the future handle)
    // and are `FnMut`, which the event system accepts.
    let on_container = move |ev: FormEvent| {
        let value = ev.value();
        container.set(if value.is_empty() { None } else { Some(value) });
        restart_stream(log_future, lines, plain, error);
    };
    let on_follow = move |ev: FormEvent| {
        follow.set(ev.checked());
        restart_stream(log_future, lines, plain, error);
    };
    let on_timestamps = move |ev: FormEvent| {
        timestamps.set(ev.checked());
        restart_stream(log_future, lines, plain, error);
    };
    let on_previous = move |ev: FormEvent| {
        previous.set(ev.checked());
        restart_stream(log_future, lines, plain, error);
    };
    let on_clear = move |_: MouseEvent| {
        // Keep the stream running; just drop what is displayed.
        lines.set(Vec::new());
        plain.set(Vec::new());
        error.set(None);
    };
    let on_retry = move |_: MouseEvent| {
        restart_stream(log_future, lines, plain, error);
    };

    // ---- download ----
    let mut dl_menu = use_signal(|| false);
    let dl_busy = use_signal(|| false);

    let on_download_visible = move |_: MouseEvent| {
        // The plain-text buffer (no escape codes) — what the viewer shows.
        let content = search.read().visible_text(&plain.read());
        dl_menu.set(false);
        save_log(content, &pod_vis);
    };
    let on_download_all = move |_: MouseEvent| {
        dl_menu.set(false);
        let selected = container.read().clone();
        let all_containers = selected.is_none();
        let selected_containers = logs::selected_containers(selected, &containers.read());
        download_all_logs(
            client_dl.clone(),
            ns_dl.clone(),
            pod_dl.clone(),
            selected_containers,
            all_containers,
            *timestamps.read(),
            *previous.read(),
            dl_busy,
        );
    };

    // Store the log container's mounted handle so effects and match
    // navigation can scroll it, and capture the initial viewport height.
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
    // Keep the view pinned to the newest line while following. The effect
    // tracks `lines`, so it re-runs whenever a line lands, and scrolls the
    // log container itself to the bottom via its mounted-element handle.
    use_effect(move || {
        // Read the count so the effect re-runs on every appended line.
        let _line_count = lines.read().len();
        if !*follow.read() {
            return;
        }
        let Some(data) = view_data.read().clone() else {
            return;
        };
        spawn(async move {
            if let Ok(size) = data.get_scroll_size().await {
                let _ = data
                    .scroll(
                        PixelsVector2D::new(0.0, size.height),
                        ScrollBehavior::Instant,
                    )
                    .await;
            }
        });
    });

    let on_scroll = move |ev: ScrollEvent| {
        let d = ev.data();
        scroll_top.set(d.scroll_top());
        let ch = d.client_height() as f64;
        if ch > 0.0 {
            viewport_h.set(ch);
        }
    };

    // ---- render-time geometry ----
    let searching = !query().is_empty();
    let st = search.read();
    let matches = st.matches.clone();
    let n_matches = matches.len();
    let active_idx = st.active_index(active());
    let count_text = st.count_text(active_idx);
    // The active match's offsets — layout_line marks its pieces.
    let active_match = if n_matches == 0 {
        None
    } else {
        Some((matches[active_idx].start, matches[active_idx].end))
    };
    let active_line = if n_matches == 0 {
        None
    } else {
        Some(matches[active_idx].line_idx)
    };

    let lines_ref = lines.read();
    // The view: buffer indices to render (identity in search mode, the
    // filtered subset in filter mode). Match line_idx values index this.
    let view = st.view(lines_ref.len());
    let total = view.len();
    let view_h = *viewport_h.read();
    let first = ((*scroll_top.read() / LINE_HEIGHT) as usize).saturating_sub(OVERSCAN);
    let rows = (view_h / LINE_HEIGHT).ceil() as usize + OVERSCAN * 2;
    let last = (first + rows).min(total);
    let pad_top = (first as f64) * LINE_HEIGHT;
    let pad_bottom = (total.saturating_sub(last) as f64) * LINE_HEIGHT;

    // The window of lines to mount, with their matches attached. The text
    // is the RAW line (ANSI codes intact — layout_line turns them into
    // colors); the plain buffer only feeds search.
    let mut per_line: std::collections::BTreeMap<usize, Vec<Match>> = Default::default();
    for m in matches.iter() {
        if m.line_idx >= first && m.line_idx < last {
            per_line.entry(m.line_idx).or_default().push(m.clone());
        }
    }
    let window: Vec<(usize, String)> = (first..last)
        .map(|li| (li, lines_ref[view[li]].clone()))
        .collect();
    drop(lines_ref);
    drop(st);

    let container_value = container.read().clone().unwrap_or_default();
    let follow_value = *follow.read();
    let timestamps_value = *timestamps.read();
    let previous_value = *previous.read();
    let streaming_value = *streaming.read();
    let error_text = error.read().clone();
    let busy = *dl_busy.read();
    let menu_open = *dl_menu.read();
    let cs_value = *case_sensitive.read();
    let rx_value = *regex_mode.read();
    let flt_value = *filter_mode.read();
    // Container dropdown (picks the container to stream):
    // the pod's containers, fetched with the first stream. Until the fetch
    // lands the dropdown is hidden — there is nothing to pick yet.
    let container_list = containers.read().clone();

    rsx! {
        div { class: "logs-panel",
            div { class: "logs-toolbar",
                if !container_list.is_empty() {
                    select {
                        class: "container-select",
                        title: "Container (all-container logs are combined in arrival order)",
                        aria_label: "Container",
                        onchange: on_container,
                        option { value: "", selected: container_value.is_empty(), "All containers" }
                        for c in container_list {
                            option { value: "{c}", selected: c == container_value, "{c}" }
                        }
                    }
                }
                label { class: "logs-toggle",
                    input {
                        r#type: "checkbox",
                        checked: follow_value,
                        oninput: on_follow,
                    }
                    "Follow"
                }
                label { class: "logs-toggle",
                    input {
                        r#type: "checkbox",
                        checked: timestamps_value,
                        oninput: on_timestamps,
                    }
                    "Timestamps"
                }
                label { class: "logs-toggle",
                    input {
                        r#type: "checkbox",
                        checked: previous_value,
                        oninput: on_previous,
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
                        value: "{query}",
                        oninput: move |ev: FormEvent| query.set(ev.value()),
                        onkeydown: move |ev: KeyboardEvent| {
                            if ev.key() == Key::Enter {
                                ev.prevent_default();
                                if ev.modifiers().shift() {
                                    goto_match(search, active, follow, scroll_top, viewport_h, view_data, active_idx.wrapping_sub(1));
                                } else {
                                    goto_match(search, active, follow, scroll_top, viewport_h, view_data, active_idx + 1);
                                }
                            } else if ev.key() == Key::Escape {
                                ev.prevent_default();
                                query.set(String::new());
                            }
                        },
                    }
                    if searching {
                        span { class: "logs-search-count", "{count_text}" }
                        button {
                            class: "logs-search-nav",
                            title: "Previous match (Shift+Enter)",
                            disabled: n_matches == 0,
                            onclick: move |_| goto_match(search, active, follow, scroll_top, viewport_h, view_data, active_idx.wrapping_sub(1)),
                            "‹"
                        }
                        button {
                            class: "logs-search-nav",
                            title: "Next match (Enter)",
                            disabled: n_matches == 0,
                            onclick: move |_| goto_match(search, active, follow, scroll_top, viewport_h, view_data, active_idx + 1),
                            "›"
                        }
                    }
                    button {
                        class: if cs_value { "logs-search-toggle on" } else { "logs-search-toggle" },
                        title: "Match case",
                        onclick: move |_| case_sensitive.set(!case_sensitive()),
                        "Aa"
                    }
                    button {
                        class: if rx_value { "logs-search-toggle on" } else { "logs-search-toggle" },
                        title: "Regular expression",
                        onclick: move |_| regex_mode.set(!regex_mode()),
                        ".*"
                    }
                    button {
                        class: if flt_value { "logs-search-toggle on" } else { "logs-search-toggle" },
                        title: if flt_value { "Filtering: showing only matching lines" } else { "Filter to matching lines" },
                        onclick: move |_| filter_mode.set(!filter_mode()),
                        "Filter"
                    }
                }

                if streaming_value {
                    span { class: "logs-status",
                        span { class: "status-dot ok" }
                        "streaming"
                    }
                }
                span { class: "logs-count dim", "{total} lines" }

                // ---- download menu ----
                div { class: "logs-download",
                    button {
                        class: "btn",
                        title: if busy { "Downloading logs…" } else { "Download logs" },
                        disabled: total == 0 || busy,
                        onclick: move |ev: MouseEvent| {
                            ev.stop_propagation();
                            dl_menu.set(!dl_menu());
                        },
                        if busy { "Downloading…" } else { "Download ▾" }
                    }
                    if menu_open {
                        div { class: "ctx-backdrop", onclick: move |_| dl_menu.set(false) }
                        div { class: "ask-menu logs-download-menu",
                            button {
                                class: "ask-menu-item",
                                onclick: on_download_visible,
                                "Visible Logs"
                            }
                            button {
                                class: "ask-menu-item",
                                onclick: on_download_all,
                                "All Logs"
                            }
                        }
                    }
                }
                button {
                    class: "btn",
                    title: "Clear logs",
                    onclick: on_clear,
                    "Clear"
                }
            }
            if let Some(err) = error_text {
                div { class: "logs-error",
                    span { "{err}" }
                    button {
                        class: "btn",
                        onclick: on_retry,
                        "Retry"
                    }
                }
            }
            div {
                class: "logs-view",
                onscroll: on_scroll,
                onmounted: on_view_mount,
                div { class: "logs-spacer", style: "height: {pad_top}px;" }
                for (li, text) in window {
                    {
                        let ms = per_line.get(&li).cloned().unwrap_or_default();
                        let active = if active_line == Some(li) { active_match } else { None };
                        let pieces = logs::layout_line(&text, timestamps_value, &ms, active);
                        rsx! {
                            div {
                                key: "ln{li}",
                                class: "logs-line",
                                for p in pieces {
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
                    }
                }
                div { class: "logs-spacer", style: "height: {pad_bottom}px;" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The viewer indexes the lines with the filter's result, so both have to
    // be from the same moment.
    #[test]
    fn filter_result_follows_the_lines_at_once() {
        let mut dom = VirtualDom::new(|| {
            let mut plain = use_signal(|| ["one", "two", "one"].map(String::from).to_vec());
            let search = use_memo(move || {
                logs::compute_search_state("one", false, false, true, &plain.read())
            });
            use_hook(|| {
                assert_eq!(search.read().filtered, Some(vec![0, 2]));
                plain.set(Vec::new());
                assert_eq!(search.read().filtered, Some(vec![]));
            });
            rsx! {}
        });
        dom.rebuild_in_place();
    }
}
