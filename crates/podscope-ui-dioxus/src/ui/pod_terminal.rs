//! Interactive pod terminal: execs `/bin/sh` in a pod container and renders
//! the Rust-side VT100 grid from [`crate::terminal`]. Hosted as a bottom-dock
//! tab; the pane fetches the
//! pod's container list itself and carries the container selector.
//!
//! The exec streams feed a shared [`TermState`] (behind a mutex); keystrokes
//! are encoded with `terminal::key_bytes` and queued through a channel so they
//! reach the pod's stdin in order.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dioxus::html::ModifiersInteraction;
use dioxus::prelude::*;
use futures::StreamExt;
use kube::api::AttachedProcess;
use podscope_core::logs::pick_container;
use podscope_core::terminal_session::{
    exit_message, fetch_containers, open_shell, row_spans, SpanView, TermState, RENDER_INTERVAL,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::k8s::ClusterConn;
use crate::terminal;
use crate::ui::loading::LoadingIndicator;

/// Terminal pane for a dock tab: container selector + restart + the session
/// grid. Self-contained — it fetches the pod's container list itself.
///
/// Changing the container or pressing Restart bumps a counter; the `key` on
/// [`TermSession`] changes with it, which remounts the session (dropping the
/// old `AttachedProcess` aborts its websocket task).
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
    let client = conn.client.clone();

    let mut containers = use_signal(Vec::<String>::new);
    let mut container = use_signal(String::new);
    let mut restart = use_signal(|| 0u32);
    // True once the container list fetch settled (success or failure), so
    // the session starts exactly once — with the resolved container, not
    // first with the pod default and then again with the pick.
    let mut loaded = use_signal(|| false);

    let client_fc = client.clone();
    let ns_fc = namespace.clone();
    let pod_fc = pod.clone();
    let initial = initial_container.clone();
    use_future(move || {
        let client = client_fc.clone();
        let ns_fc = ns_fc.clone();
        let pod_fc = pod_fc.clone();
        let initial = initial.clone();
        async move {
            // On failure the session still starts, against the pod's default
            // container (empty selection in the exec params).
            if let Ok(cs) = fetch_containers(&client, &ns_fc, &pod_fc).await {
                let pick = pick_container(initial.as_ref(), &cs).unwrap_or_default();
                container.set(pick);
                containers.set(cs);
            }
            loaded.set(true);
        }
    });

    let containers_value = containers.read().clone();
    let container_value = container.read().clone();
    let restart_value = restart();
    let loaded_value = loaded();

    let on_container = move |ev: FormEvent| {
        container.set(ev.value());
        restart.set(restart() + 1);
    };
    let on_restart = move |_| restart.set(restart() + 1);

    rsx! {
        div { class: "dock-term",
            div { class: "term-toolbar",
                if containers_value.len() > 1 {
                    select {
                        class: "container-select",
                        title: "Container",
                        onchange: on_container,
                        for c in containers_value {
                            option { value: "{c}", selected: c == container_value, "{c}" }
                        }
                    }
                }
                span { class: "term-cmd dim", "/bin/sh" }
                div { class: "toolbar-spacer" }
                button {
                    class: "btn",
                    title: "Restart the shell session",
                    onclick: on_restart,
                    "Restart"
                }
            }
            // The grid is a fixed 28-row surface; in the (shorter) dock it
            // scrolls inside the pane instead of the page.
            div { class: "dock-term-body",
                // dioxus only honours vnode keys when diffing fragment/list
                // children — a lone component node is reused regardless of
                // its key — so the session is rendered through a single-item
                // keyed loop. Bumping the key (Restart / container change)
                // then forces a full remount: the old scope is destroyed,
                // dropping the AttachedProcess and aborting its websocket
                // task.
                if !loaded_value {
                    LoadingIndicator { message: "Loading containers…".to_string() }
                } else {
                    for session_key in [format!("{container_value}/{restart_value}")] {
                        TermSession {
                            key: "{session_key}",
                            conn: conn.clone(),
                            namespace: namespace.clone(),
                            name: pod.clone(),
                            container: container_value.clone(),
                            shown,
                        }
                    }
                }
            }
        }
    }
}

/// One exec session. Owns the emulator state and the keyboard plumbing.
#[component]
fn TermSession(
    conn: ClusterConn,
    namespace: String,
    name: String,
    container: String,
    shown: bool,
) -> Element {
    let client = conn.client.clone();

    // Emulator state shared between the reader tasks and the render function.
    let state = use_signal(|| Arc::new(Mutex::new(TermState::default())));
    // Sender half of the stdin queue; the session future owns the receiver
    // and writes to the stream in order.
    let mut stdin_tx = use_signal(|| None::<futures::channel::mpsc::UnboundedSender<Vec<u8>>>);
    // Keeps the AttachedProcess alive: dropping it aborts the websocket task.
    let mut proc_holder = use_signal(|| None::<AttachedProcess>);
    // Bumped by the reader tasks (throttled) to trigger re-renders.
    let mut tick = use_signal(|| 0u32);
    // None = running; Some(message) = ended or failed to connect.
    let mut ended = use_signal(|| None::<String>);
    // Virtual scroll: scrollback rows above the viewport (0 = following live).
    let mut scroll_off = use_signal(|| 0usize);

    use_future(move || {
        let client = client.clone();
        let namespace = namespace.clone();
        let name = name.clone();
        let container = container.clone();
        async move {
            let mut proc = match open_shell(client, &namespace, &name, container).await {
                Ok(p) => p,
                Err(e) => {
                    ended.set(Some(e));
                    return;
                }
            };

            // stdin goes through a queue so keystrokes are written in order.
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<Vec<u8>>();
            stdin_tx.set(Some(tx));
            let stdin_writer = proc.stdin();

            let stdout_reader = proc.stdout();
            let stderr_reader = proc.stderr();

            // Exit status watcher.
            if let Some(status_fut) = proc.take_status() {
                spawn(async move {
                    let msg = exit_message(status_fut.await.as_ref());
                    ended.set(Some(msg));
                    tick.set(tick() + 1);
                });
            }

            // Keep the process object alive until this component unmounts.
            proc_holder.set(Some(proc));

            // Reader tasks: feed bytes through the VT parser. With tty: true
            // the server merges stderr into stdout, so `proc.stderr()` is
            // None and only stdout is read.
            let st = state.read().clone();
            // True while a deferred tick is scheduled, so throttled bursts
            // don't spawn one task per chunk.
            let render_pending = Arc::new(AtomicBool::new(false));
            for reader in [stdout_reader, stderr_reader].into_iter().flatten() {
                let st = st.clone();
                let pending = render_pending.clone();
                spawn(async move {
                    let mut reader = reader;
                    let mut buf = vec![0u8; 8192];
                    let mut first = true;
                    let mut last = Instant::now();
                    loop {
                        match reader.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                st.lock().unwrap().feed(&buf[..n]);
                                // Always render the first chunk (the shell
                                // prompt) and anything after a quiet gap;
                                // throttled bursts schedule one deferred tick
                                // so trailing output still reaches the screen
                                // even when the stream then goes idle.
                                let elapsed = last.elapsed();
                                if first || elapsed >= RENDER_INTERVAL {
                                    first = false;
                                    last = Instant::now();
                                    tick.set(tick() + 1);
                                } else if !pending.swap(true, Ordering::SeqCst) {
                                    let delay = RENDER_INTERVAL - elapsed;
                                    let pending2 = pending.clone();
                                    spawn(async move {
                                        tokio::time::sleep(delay).await;
                                        pending2.store(false, Ordering::SeqCst);
                                        tick.set(tick() + 1);
                                    });
                                }
                            }
                        }
                    }
                    // Final render so trailing output and the exit banner show.
                    tick.set(tick() + 1);
                });
            }

            // stdin writer: this future *is* the writer, so it dies with the
            // session on unmount (a detached task would outlive the modal).
            if let Some(mut writer) = stdin_writer {
                while let Some(bytes) = rx.next().await {
                    if writer.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
            } else {
                while rx.next().await.is_some() {}
            }
        }
    });

    // Keyboard → terminal bytes.
    let on_key = move |ev: KeyboardEvent| {
        if ended().is_some() {
            return;
        }
        let mods = ev.modifiers();
        // Left to the app, which gets the event next.
        if crate::ui::palette::built_in_shortcut(ev.code(), mods).is_some() {
            return;
        }
        let Some(bytes) = terminal::key_bytes(
            &ev.key(),
            mods.contains(Modifiers::CONTROL),
            mods.contains(Modifiers::ALT),
            mods.contains(Modifiers::SHIFT),
        ) else {
            return;
        };
        ev.prevent_default();
        if let Some(tx) = stdin_tx.read().clone() {
            let _ = tx.unbounded_send(bytes);
        }
    };

    // Wheel scrolls the virtual scrollback (the grid itself never scrolls).
    let on_wheel = move |ev: WheelEvent| {
        let dy = ev.delta().strip_units().y;
        if dy == 0.0 {
            return;
        }
        ev.prevent_default();
        let off = state
            .read()
            .lock()
            .unwrap()
            .scrolled(scroll_off(), dy > 0.0);
        scroll_off.set(off);
    };

    // Take the keyboard whenever the grid comes into view.
    let mut grid = use_signal(|| None::<std::rc::Rc<MountedData>>);
    use_effect(use_reactive!(|shown| {
        if let Some(grid) = grid().filter(|_| shown) {
            spawn(async move {
                let _ = grid.set_focus(true).await;
            });
        }
    }));

    let _tick = tick();
    let ended_value = ended.read().clone();
    let connecting = stdin_tx.read().is_none() && ended_value.is_none();
    let scroll_value = scroll_off();

    // Snapshot the grid into owned rows so the mutex isn't held during rsx.
    let view = state
        .read()
        .lock()
        .unwrap()
        .view(scroll_value, ended_value.is_some());
    if view.back_to_live {
        scroll_off.set(0);
    }

    rsx! {
        if connecting {
            LoadingIndicator { message: "Connecting terminal…".to_string() }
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
            div { class: "term-scrolled", "Viewing history — scroll down to follow output" }
        }
        if let Some(msg) = ended_value {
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
