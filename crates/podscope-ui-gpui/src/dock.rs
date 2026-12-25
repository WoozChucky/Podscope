//! The tabs below the page: logs, shells and events of the cluster in front.

use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem, ShowContextMenu};
use gpui_kit::component::Sizable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::dock::{fitting_height, DockTab, DockTabKind, NOT_CONNECTED};
use podscope_core::k8s::ClusterConn;
use podscope_core::main_window::WindowMessage as W;
use podscope_core::object_details::ObjectEvents;
use podscope_core::rows::RowView;

use crate::frame::{Frame, Main};
use crate::object_details::event_list;
use crate::part::Part;
use crate::pod_logs::PodLogs;
use crate::pod_terminal::PodTerminal;
use crate::theme::colors;
use crate::widgets::{column, focus_line, hint, row};
use crate::{pod_logs, pod_terminal};

/// Keeps keys that mean something in the whole window for the logs and shells,
/// and lets the Menu key open menus, for which the kit only has Shift+F10.
pub fn bind_keys(cx: &mut App) {
    let logs = Some(pod_logs::CONTEXT);
    let terminal = Some(pod_terminal::CONTEXT);
    cx.bind_keys([
        KeyBinding::new("menu", ShowContextMenu, None),
        KeyBinding::new("ctrl-c", NoAction, logs),
        KeyBinding::new("ctrl-c", NoAction, terminal),
        KeyBinding::new("tab", NoAction, terminal),
        KeyBinding::new("shift-tab", NoAction, terminal),
    ]);
}

/// What a tab shows. It goes on while another one is in front.
enum Pane {
    Logs(Entity<PodLogs>),
    Terminal(Entity<PodTerminal>),
    Events {
        events: Entity<Part<ObjectEvents>>,
        _drawn: Subscription,
    },
}

impl Pane {
    fn new(
        tab: &DockTab,
        conn: ClusterConn,
        frame: WeakEntity<Frame>,
        window: &mut Window,
        cx: &mut Context<DockPanel>,
    ) -> Self {
        match tab.kind {
            DockTabKind::Logs => {
                Self::Logs(cx.new(|cx| PodLogs::new(conn, tab.clone(), window, cx)))
            }
            DockTabKind::Terminal => {
                Self::Terminal(cx.new(|cx| PodTerminal::new(conn, tab.clone(), frame, window, cx)))
            }
            DockTabKind::Events => {
                // The tab outlives the row of the object, so it goes by the name.
                let row = RowView {
                    namespace: tab.namespace.clone(),
                    name: tab.target.clone(),
                    cells: Vec::new(),
                    object: serde_json::Value::Null,
                    ts: 0,
                };
                let events = ObjectEvents::new(conn.client, &tab.kind_label, &row);
                let events = cx.new(|cx| Part::new(events, |_, (), _| {}, cx));
                let _drawn = cx.observe(&events, |_, _, cx| cx.notify());
                Self::Events { events, _drawn }
            }
        }
    }
}

pub struct DockPanel {
    main: Main,
    frame: WeakEntity<Frame>,
    /// By the number of their tab.
    panes: Vec<(u64, Pane)>,
    /// The tab that is to be seen.
    shown: Option<u64>,
    /// Where the mouse was when it took the edge, and the height then.
    drag: Option<(Pixels, f64)>,
    _main: Subscription,
}

impl DockPanel {
    pub fn new(
        main: Main,
        frame: WeakEntity<Frame>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut panel = Self {
            frame,
            _main: cx.observe_in(&main, window, |this, _, window, cx| {
                this.main_changed(window, cx);
            }),
            main,
            panes: Vec::new(),
            shown: None,
            drag: None,
        };
        panel.main_changed(window, cx);
        panel
    }

    #[cfg(test)]
    pub fn terminal(&self, id: u64) -> Option<Entity<PodTerminal>> {
        self.panes.iter().find_map(|(tab, pane)| match pane {
            Pane::Terminal(terminal) if *tab == id => Some(terminal.clone()),
            _ => None,
        })
    }

    #[cfg(test)]
    pub fn logs(&self, id: u64) -> Option<Entity<PodLogs>> {
        self.panes.iter().find_map(|(tab, pane)| match pane {
            Pane::Logs(logs) if *tab == id => Some(logs.clone()),
            _ => None,
        })
    }

    fn main_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.main.read(cx).model();
        let tabs = model.dock_panes();
        let front = context(model.tab().map(|tab| tab.context.as_str()));
        let shown = model.dock.active(front).map(|tab| tab.id);
        let shown = shown.filter(|_| !model.dock.is_minimized);

        // The work of a tab ends when it is closed or its cluster goes away.
        self.panes.retain(|(id, _)| {
            let mut tabs = tabs.iter();
            tabs.any(|(tab, conn)| tab.id == *id && conn.is_some())
        });
        for (tab, conn) in tabs {
            let is_there = self.panes.iter().any(|(id, _)| *id == tab.id);
            if let Some(conn) = conn.filter(|_| !is_there) {
                let pane = Pane::new(&tab, conn, self.frame.clone(), window, cx);
                self.panes.push((tab.id, pane));
            }
        }
        if shown != self.shown {
            self.shown = shown;
            for (id, pane) in &self.panes {
                if let Pane::Terminal(terminal) = pane {
                    let is_shown = shown == Some(*id);
                    terminal.update(cx, |terminal, cx| terminal.show(is_shown, window, cx));
                }
            }
        }
        cx.notify();
    }

    fn sends(
        &self,
        message: impl Fn() -> W + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let main = self.main.clone();
        move |_, _, cx| {
            // A button in a tab is not a click on the tab.
            cx.stop_propagation();
            main.update(cx, |main, cx| main.send(message(), cx));
        }
    }

    fn resize(&self, height: f64, window: &Window, cx: &mut Context<Self>) {
        let height = fitting_height(height, window.viewport_size().height.to_f64());
        self.main
            .update(cx, |main, cx| main.send(W::DockHeight(height), cx));
    }

    fn resize_handle(&self, height: f64, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let tip = "Drag to resize the dock";
        div()
            .id("resize-dock")
            .test_support()
            .role(Role::Splitter)
            .aria_label(tip)
            .aria_orientation(accesskit::Orientation::Horizontal)
            .aria_numeric_value(height)
            .tooltip(hint(tip))
            .flex_none()
            .h(px(4.0))
            .cursor_row_resize()
            .tab_index(0)
            .hover(|style| style.bg(rgba(p.accent)))
            .focus_visible(|style| style.bg(rgba(p.accent)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.drag = Some((event.position.y, height));
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let by = match event.keystroke.key.as_str() {
                    "up" => 16.0,
                    "down" => -16.0,
                    _ => return,
                };
                cx.stop_propagation();
                this.resize(height + by, window, cx);
            }))
    }

    fn follow_drag(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let (start, height) = self.drag?;
        let (moved, done) = (cx.entity(), cx.entity());
        Some(follow_mouse(
            CursorStyle::ResizeUpDown,
            move |position, window, cx| {
                let height = height + (start - position.y).to_f64();
                moved.update(cx, |this, cx| this.resize(height, window, cx));
            },
            move |_, cx| {
                done.update(cx, |this, cx| {
                    this.drag = None;
                    cx.notify();
                });
            },
        ))
    }

    fn tab(&self, tab: &DockTab, title: String, is_active: bool, cx: &Context<Self>) -> AnyElement {
        let p = colors(cx);
        let id = tab.id;
        let close = "Close this tab";
        row()
            .id(SharedString::from(format!("dock-tab-{id}")))
            .test_support()
            .role(Role::Tab)
            .aria_label(title.clone())
            .aria_selected(is_active)
            .tab_index(0)
            .flex_none()
            .h(px(24.0))
            .gap(px(6.0))
            .pl(px(8.0))
            .pr(px(4.0))
            .border_1()
            .border_color(rgba(p.border_faint))
            .rounded(px(3.0))
            .text_size(px(12.0))
            .text_color(rgba(p.text_dimmed))
            .cursor_pointer()
            .hover(|style| style.bg(rgba(p.hover)).text_color(rgba(p.text_primary)))
            .when(is_active, |this| {
                this.bg(rgba(p.active_bg))
                    .border_color(rgba(p.border))
                    .text_color(rgba(p.text_primary))
            })
            .focus_visible(|style| style.shadow(focus_line(p)))
            .tooltip(hint(title.clone()))
            .on_click(self.sends(move || W::SelectDockTab(id)))
            .child(div().max_w(px(280.0)).truncate().child(title))
            .child(
                Button::new("close")
                    .ghost()
                    .with_size(px(18.0))
                    .label("✕")
                    .text_size(px(10.0))
                    .accessibility_label(close)
                    .tooltip(close)
                    .on_click(self.sends(move || W::CloseDockTab(id))),
            )
            .into_any_element()
    }

    fn tab_strip(&self, tabs: &[DockTab], cx: &Context<Self>) -> impl IntoElement {
        let titled = tabs.iter().map(|tab| {
            let is_active = self.shown == Some(tab.id);
            self.tab(tab, tab.title_among(tabs), is_active, cx)
        });
        let titled: Vec<_> = titled.collect();
        let main = self.main.clone();
        let menu = strip_button("dock-menu", "⋯", "Dock actions").dropdown_menu_with_anchor(
            Anchor::BottomRight,
            move |menu, _, cx| {
                let model = main.read(cx).model();
                let front = context(model.tab().map(|tab| tab.context.as_str()));
                let items = model.dock.menu(front).into_iter();
                items.fold(menu, |menu, (action, label)| {
                    let main = main.clone();
                    menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        main.update(cx, |main, cx| main.send(W::DockMenu(action), cx));
                    }))
                })
            },
        );
        row()
            .flex_none()
            .gap(px(4.0))
            .px(px(8.0))
            .py(px(4.0))
            .child(
                row()
                    .id("dock-tabs")
                    .role(Role::TabList)
                    .aria_label("Dock")
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .gap(px(4.0))
                    .children(titled),
            )
            .child(menu)
            .child(
                strip_button("dock-minimize", "▾", "Minimize")
                    .on_click(self.sends(|| W::MinimizeDock(true))),
            )
    }

    fn pane(&self, id: u64, cx: &Context<Self>) -> AnyElement {
        let p = colors(cx);
        let pane = self.panes.iter().find(|(tab, _)| *tab == id);
        match pane.map(|(_, pane)| pane) {
            Some(Pane::Logs(logs)) => logs.clone().into_any_element(),
            Some(Pane::Terminal(terminal)) => terminal.clone().into_any_element(),
            Some(Pane::Events { events, .. }) => div()
                .id("dock-events")
                .size_full()
                .overflow_y_scroll()
                .child(event_list(events.read(cx).model(), cx))
                .into_any_element(),
            None => row()
                .size_full()
                .justify_center()
                .text_size(px(12.0))
                .text_color(rgba(p.text_dimmed))
                .child(NOT_CONNECTED)
                .into_any_element(),
        }
    }
}

/// The name of the cluster in front. No tab belongs to one without a name.
fn context(name: Option<&str>) -> &str {
    name.unwrap_or_default()
}

fn strip_button(id: &'static str, label: &'static str, tip: &'static str) -> Button {
    let button = Button::new(id).ghost().xsmall().label(label);
    button.accessibility_label(tip).tooltip(tip)
}

/// Tells where the mouse is, also outside of the element that is dragged, until
/// its button is let go of.
pub fn follow_mouse(
    cursor: CursorStyle,
    moved: impl Fn(Point<Pixels>, &mut Window, &mut App) + 'static,
    done: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let done = Rc::new(done);
    let paint = move |_, _, window: &mut Window, _: &mut App| {
        window.set_window_cursor_style(cursor);
        let released = done.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            // The button can have been let go of outside of the window.
            match event.pressed_button {
                Some(MouseButton::Left) => moved(event.position, window, cx),
                _ => released(window, cx),
            }
        });
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                done(window, cx);
            }
        });
    };
    canvas(|_, _, _| (), paint).absolute().size_0()
}

impl Render for DockPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let model = self.main.read(cx).model();
        let front = context(model.tab().map(|tab| tab.context.as_str()));
        let tabs = model.dock.visible(front);
        let edge = column()
            .flex_none()
            .bg(rgba(p.bg_primary))
            .border_t_1()
            .border_color(rgba(p.border));
        if tabs.is_empty() {
            return div();
        }
        let Some(shown) = self.shown else {
            let open = strip_button("dock-open", "▴", "Open");
            return edge.child(
                row()
                    .justify_end()
                    .px(px(8.0))
                    .py(px(2.0))
                    .child(open.on_click(self.sends(|| W::MinimizeDock(false)))),
            );
        };
        let height = fitting_height(model.dock.height, window.viewport_size().height.to_f64());
        edge.h(px(height as f32))
            .child(self.resize_handle(height, cx))
            .child(self.tab_strip(&tabs, cx))
            .child(
                div()
                    .id(("dock-pane", shown as usize))
                    .role(Role::TabPanel)
                    .flex_1()
                    .min_h_0()
                    .px(px(12.0))
                    .pt(px(6.0))
                    .pb(px(8.0))
                    .child(self.pane(shown, cx)),
            )
            .children(self.follow_drag(cx))
    }
}
