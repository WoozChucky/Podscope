//! Interactive pod terminal: execs `/bin/sh` in a pod container and renders
//! the Rust-side VT100 grid from [`crate::terminal`]. Hosted as a bottom-dock
//! tab; the pane fetches the
//! pod's container list itself and carries the container selector.
//!
//! The exec streams feed a shared `Screen` (behind a mutex) through a
//! `vte::Parser`; keystrokes are encoded with `terminal::key_bytes` and
//! queued through a channel so they reach the pod's stdin in order.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dioxus::html::ModifiersInteraction;
use dioxus::prelude::*;
use futures::{SinkExt, StreamExt};
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, AttachParams, AttachedProcess, TerminalSize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::k8s::ClusterConn;
use crate::terminal::{self, Cell, Screen};
use crate::ui::loading::LoadingIndicator;
use crate::ui::pod_logs::fetch_containers;

/// Grid size announced to the container's TTY (also the render size).
const COLS: usize = 110;
const ROWS: usize = 28;
/// Minimum gap between UI re-renders triggered by terminal output.
const RENDER_INTERVAL: Duration = Duration::from_millis(100);
/// Lines scrolled per wheel notch.
const SCROLL_STEP: usize = 3;

/// Emulator state shared between the reader tasks and the render function.
struct TermState {
    parser: vte::Parser,
    screen: Screen,
}

/// One styled run of characters within a row.
struct SpanView {
    text: String,
    fg: crate::terminal::Color,
    bg: crate::terminal::Color,
    flags: u8,
}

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
                let pick = initial
                    .as_ref()
                    .filter(|c| cs.contains(c))
                    .cloned()
                    .or_else(|| cs.first().cloned())
                    .unwrap_or_default();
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
    let state = use_signal(|| {
        Arc::new(Mutex::new(TermState {
            parser: vte::Parser::new(),
            screen: Screen::new(COLS, ROWS),
        }))
    });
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
            let ap = AttachParams {
                container: if container.is_empty() {
                    None
                } else {
                    Some(container)
                },
                stdin: true,
                stdout: true,
                // The API rejects tty+stderr together; with a TTY the server
                // merges stderr into stdout anyway.
                stderr: false,
                tty: true,
                ..Default::default()
            };
            let api = Api::<Pod>::namespaced(client, &namespace);
            let mut proc = match api.exec(&name, ["/bin/sh"], &ap).await {
                Ok(p) => p,
                Err(e) => {
                    ended.set(Some(format!("{e:#}")));
                    return;
                }
            };

            // Tell the container's TTY the grid size so line wrapping matches
            // what we render.
            if let Some(mut size_tx) = proc.terminal_size() {
                let _ = size_tx
                    .send(TerminalSize {
                        width: COLS as u16,
                        height: ROWS as u16,
                    })
                    .await;
            }

            // stdin goes through a queue so keystrokes are written in order.
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<Vec<u8>>();
            stdin_tx.set(Some(tx));
            let stdin_writer = proc.stdin();

            let stdout_reader = proc.stdout();
            let stderr_reader = proc.stderr();

            // Exit status watcher.
            if let Some(status_fut) = proc.take_status() {
                spawn(async move {
                    let msg = match status_fut.await {
                        Some(status) => match status.code {
                            Some(0) => "Process exited (0)".to_string(),
                            Some(code) => format!("Process exited with code {code}"),
                            None => "Process ended".to_string(),
                        },
                        None => "Connection closed".to_string(),
                    };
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
                                {
                                    let TermState { parser, screen } = &mut *st.lock().unwrap();
                                    parser.advance(screen, &buf[..n]);
                                }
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
        let sb = state.read().lock().unwrap().screen.scrollback_len();
        if dy > 0.0 {
            scroll_off.set(scroll_off().saturating_sub(SCROLL_STEP).min(sb));
        } else {
            scroll_off.set((scroll_off() + SCROLL_STEP).min(sb));
        }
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
    let (rows, cursor_row, cursor_col, cursor_on, effective_off) = {
        let st = state.read().clone();
        let mut g = st.lock().unwrap();
        // Alternate-screen enter/leave (vim &co): snap back to the live view.
        let mut off = scroll_value.min(g.screen.scrollback_len());
        if g.screen.screen_switched || g.screen.take_return_to_main {
            g.screen.screen_switched = false;
            g.screen.take_return_to_main = false;
            scroll_off.set(0);
            off = 0;
        }
        let screen = &g.screen;
        let sb = screen.scrollback_len();
        let mut rows: Vec<Vec<Cell>> = Vec::with_capacity(ROWS);
        if off == 0 {
            rows.extend(screen.visible_rows().iter().map(|r| r.to_vec()));
        } else {
            rows.extend(
                screen
                    .scrollback_rows()
                    .iter()
                    .skip(sb - off)
                    .take(ROWS)
                    .cloned(),
            );
            if rows.len() < ROWS {
                rows.extend(
                    screen
                        .visible_rows()
                        .iter()
                        .take(ROWS - rows.len())
                        .map(|r| r.to_vec()),
                );
            }
        }
        let cursor_on = off == 0 && screen.cursor_visible && ended_value.is_none();
        (rows, screen.cursor_row, screen.cursor_col, cursor_on, off)
    };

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
            for (i, row) in rows.iter().enumerate() {
                div {
                    class: "term-row",
                    for sp in row_spans(row, if cursor_on && i == cursor_row { Some(cursor_col) } else { None }) {
                        span { style: "{span_style(&sp)}", "{sp.text}" }
                    }
                }
            }
        }
        if effective_off > 0 {
            div { class: "term-scrolled", "Viewing history — scroll down to follow output" }
        }
        if let Some(msg) = ended_value {
            div { class: "term-ended", "{msg}" }
        }
    }
}

/// Split a row into styled runs, grouping consecutive cells that share the
/// same appearance. `cursor` marks the cell to draw as a block cursor.
fn row_spans(cells: &[Cell], cursor: Option<usize>) -> Vec<SpanView> {
    let mut spans: Vec<SpanView> = Vec::new();
    for (i, cell) in cells.iter().enumerate() {
        let (mut fg, mut bg, mut flags) = (cell.fg, cell.bg, cell.flags);
        if Some(i) == cursor {
            // Block cursor: swap the cell's colors and force bold.
            std::mem::swap(&mut fg, &mut bg);
            flags |= 1;
        }
        match spans.last_mut() {
            Some(last) if last.fg == fg && last.bg == bg && last.flags == flags => {
                last.text.push(cell.ch);
            }
            _ => spans.push(SpanView {
                text: cell.ch.to_string(),
                fg,
                bg,
                flags,
            }),
        }
    }
    spans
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
