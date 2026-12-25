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
use podscope_core::dock::{fitting_height, NOT_CONNECTED};
pub use podscope_core::dock::{DockMenuAction, DockRequest, DockTab, DockTabKind};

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
    /// Kebab menu, for the tab in front.
    actions: Vec<(DockMenuAction, &'static str)>,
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
            on_resize.call(fitting_height(win - ev.client_coordinates().y, win));
        }
    };
    let on_overlay_up = {
        let mut dragging = dragging;
        move |_: MouseEvent| dragging.set(false)
    };

    let menu = use_menu_ctx();
    let on_open_menu = move |ev: MouseEvent| {
        let items = actions.iter().map(|&(action, label)| {
            MenuItem::action(label, Callback::new(move |()| on_dock_action.call(action)))
        });
        ctx_menu_event(ev, menu, items.collect());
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
                                uid: String::new(),
                            }
                        },
                    }}
                }
            } else {
                div { class: "dock-placeholder",
                    {NOT_CONNECTED}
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

#[cfg(test)]
mod tests {
    use podscope_core::test_support::conn;

    use super::*;

    #[test]
    fn every_kind_of_tab_can_be_drawn() {
        let mut dom = VirtualDom::new(|| {
            let kinds = [
                DockTabKind::Logs,
                DockTabKind::Terminal,
                DockTabKind::Events,
            ];
            let tabs = kinds.map(|kind| DockTab {
                id: kind as u64,
                context: "dev".into(),
                kind,
                namespace: "shop".into(),
                target: "web-1".into(),
                kind_label: "Pod".into(),
                pods: None,
                container: None,
                debug: None,
            });
            rsx! {
                for tab in tabs {
                    DockPane { key: "{tab.id}", tab, conn: conn(), shown: true }
                }
            }
        });
        dom.rebuild_in_place();
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
    }
}
