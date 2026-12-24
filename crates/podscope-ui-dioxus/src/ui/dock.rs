//! Bottom dock: tabs for pod logs, pod terminals and resource events, pinned
//! to the bottom of the app. Tabs belong to a cluster context: only those of
//! the context in front are shown, and the panel is hidden when it has none.
//!
//! The panel is presentational: `App` owns the tab list, the active tab and
//! the panel height; the drag-resize state (a fullscreen overlay that keeps
//! receiving `mousemove` while the cursor is anywhere) lives here.

use dioxus::html::events::MountedEvent;
use dioxus::html::InteractionLocation;
use dioxus::prelude::*;

use crate::k8s::ClusterConn;
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx, MenuItem};
use crate::ui::object_details::ObjectEvents;
use crate::ui::pod_logs::PodLogs;
use crate::ui::pod_terminal::TerminalPane;
pub use podscope_core::dock::{DockMenuAction, DockRequest, DockTab, DockTabKind};

/// Smallest / largest dock heights (px) the drag handle may reach.
const DOCK_MIN_H: f64 = 140.0;
const DOCK_MAX_MARGIN: f64 = 80.0;

#[component]
pub fn DockPanel(
    /// Tabs of the context in front (empty → the panel is not rendered).
    tabs: Vec<DockTab>,
    /// The tab whose pane is shown (App resolves the active id, falling back
    /// to the first tab when the stored one is not visible).
    active: Option<DockTab>,
    /// Every tab, also of the contexts in the back, with the connection of its
    /// context. They all stay mounted: a shell ends with its pane.
    panes: Vec<(DockTab, Option<ClusterConn>)>,
    /// The panel is minimized or has no tab to show.
    hidden: bool,
    height: f64,
    on_activate: EventHandler<u64>,
    on_close_tab: EventHandler<u64>,
    /// The chevron-down button: collapse the dock (tabs survive).
    on_minimize: EventHandler<()>,
    /// Kebab menu: close / close all / close all others / close right.
    on_dock_action: EventHandler<DockMenuAction>,
    on_resize: EventHandler<f64>,
) -> Element {
    // Drag-resize state: mousedown on the handle opens a transparent
    // fullscreen overlay so mousemove keeps firing while the cursor is
    // anywhere over the window; its mounted rect gives the window height.
    let dragging = use_signal(|| false);
    let win_h = use_signal(|| 0.0f64);

    let on_handle_down = {
        let mut dragging = dragging;
        move |_: MouseEvent| dragging.set(true)
    };
    let on_overlay_mount = {
        let mut win_h = win_h;
        move |ev: MountedEvent| {
            let data = ev.data();
            spawn(async move {
                if let Ok(rect) = data.get_client_rect().await {
                    win_h.set(rect.size.height);
                }
            });
        }
    };
    let on_overlay_move = {
        let on_resize = on_resize;
        move |ev: MouseEvent| {
            let win = if win_h() > 0.0 { win_h() } else { 900.0 };
            // Keep the drag sane on very short windows (low must not exceed
            // high, or clamp panics).
            let max = (win - DOCK_MAX_MARGIN).max(DOCK_MIN_H);
            let h = (win - ev.client_coordinates().y).clamp(DOCK_MIN_H, max);
            on_resize.call(h);
        }
    };
    let on_overlay_up = {
        let mut dragging = dragging;
        move |_: MouseEvent| dragging.set(false)
    };

    // The dock menu. Items that would do nothing are left out.
    let menu = use_menu_ctx();
    let active_id = active.as_ref().map(|a| a.id);
    let n_tabs = tabs.len();
    let n_before_active = active_id
        .and_then(|aid| tabs.iter().position(|t| t.id == aid))
        .unwrap_or(0);
    let n_after_active = active_id
        .and_then(|aid| tabs.iter().position(|t| t.id == aid))
        .map(|i| n_tabs - i - 1)
        .unwrap_or(0);
    let on_open_menu = {
        let on_dock_action = on_dock_action;
        move |ev: MouseEvent| {
            let mut items = Vec::new();
            if active_id.is_some() {
                items.push(MenuItem::action(
                    "Close tab",
                    Callback::new(move |()| on_dock_action.call(DockMenuAction::Close)),
                ));
            }
            items.push(MenuItem::action(
                "Close all tabs",
                Callback::new(move |()| on_dock_action.call(DockMenuAction::CloseAll)),
            ));
            if n_tabs > 1 {
                items.push(MenuItem::action(
                    "Close other tabs",
                    Callback::new(move |()| on_dock_action.call(DockMenuAction::CloseAllOthers)),
                ));
            }
            if n_before_active > 0 {
                items.push(MenuItem::action(
                    "Close tabs to the left",
                    Callback::new(move |()| on_dock_action.call(DockMenuAction::CloseLeft)),
                ));
            }
            if n_after_active > 0 {
                items.push(MenuItem::action(
                    "Close tabs to the right",
                    Callback::new(move |()| on_dock_action.call(DockMenuAction::CloseRight)),
                ));
            }
            ctx_menu_event(ev, menu, items);
        }
    };

    let active_id = active.as_ref().map(|tab| tab.id);
    rsx! {
        div {
            class: if hidden { "dock hidden" } else { "dock" },
            style: "height: {height}px;",
            div {
                class: "dock-handle",
                title: "Drag to resize the dock",
                onmousedown: on_handle_down,
            }
            div { class: "dock-tabstrip",
                for t in tabs.iter() {
                    {
                        let is_active = active.as_ref().map(|a| a.id == t.id).unwrap_or(false);
                        let id = t.id;
                        let title = t.title_among(&tabs);
                        let on_activate = on_activate;
                        let on_close_tab = on_close_tab;
                        rsx! {
                            div {
                                key: "{id}",
                                class: if is_active { "dock-tab active" } else { "dock-tab" },
                                title: "{title}",
                                onclick: move |_| on_activate.call(id),
                                span { class: "dock-tab-title", "{title}" }
                                button {
                                    class: "dock-tab-close",
                                    title: "Close this tab",
                                    onclick: move |ev: MouseEvent| {
                                        ev.stop_propagation();
                                        on_close_tab.call(id);
                                    },
                                    "✕"
                                }
                            }
                        }
                    }
                }
                div { class: "toolbar-spacer" }
                button {
                    class: "dock-strip-btn",
                    title: "Dock actions",
                    onclick: on_open_menu,
                    "⋯"
                }
                button {
                    class: "dock-strip-btn",
                    title: "Minimize",
                    onclick: move |_| on_minimize.call(()),
                    "▾"
                }
            }
            div { class: "dock-body",
                for (tab, conn) in panes {
                    DockPane {
                        key: "{tab.id}",
                        shown: !hidden && active_id == Some(tab.id),
                        tab,
                        conn,
                    }
                }
            }
        }
        if dragging() {
            div {
                class: "dock-drag-overlay",
                onmounted: on_overlay_mount,
                onmousemove: on_overlay_move,
                onmouseup: on_overlay_up,
                onmouseleave: on_overlay_up,
            }
        }
    }
}

/// The content of one tab. It keeps running while it is not shown.
#[component]
fn DockPane(tab: DockTab, conn: Option<ClusterConn>, shown: bool) -> Element {
    let DockTab {
        kind,
        namespace,
        target,
        kind_label,
        container,
        ..
    } = tab;
    rsx! {
        div { class: if shown { "dock-pane" } else { "dock-pane hidden" },
            if let Some(conn) = conn {
                crate::app::CrashGuard {
                    {match kind {
                        DockTabKind::Logs => rsx! {
                            PodLogs { conn, namespace, pod: target, initial_container: container }
                        },
                        DockTabKind::Terminal => rsx! {
                            TerminalPane {
                                conn,
                                namespace,
                                pod: target,
                                initial_container: container,
                                shown,
                            }
                        },
                        DockTabKind::Events => rsx! {
                            // Matched by kind+name+namespace (the tab outlives
                            // the row, so no UID).
                            ObjectEvents {
                                conn,
                                kind: kind_label,
                                name: target,
                                namespace,
                                uid: "-".to_string(),
                            }
                        },
                    }}
                }
            } else {
                div { class: "dock-placeholder",
                    "Cluster not connected — this tab is unavailable."
                }
            }
        }
    }
}

/// Thin bar shown while the dock is minimized, with a button to restore it.
#[component]
pub fn DockMinimizedBar(on_open: EventHandler<()>) -> Element {
    rsx! {
        div { class: "dock-minbar",
            div { class: "toolbar-spacer" }
            button {
                class: "dock-strip-btn",
                title: "Open",
                onclick: move |_| on_open.call(()),
                "▴"
            }
        }
    }
}
