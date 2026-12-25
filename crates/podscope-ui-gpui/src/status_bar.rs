//! The status bar: the connection, background processes, namespaces and the
//! version.

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Sizable};
use gpui_kit::*;
use podscope_core::clusters::ClusterCommand;
use podscope_core::main_window::WindowMessage as W;
use podscope_core::navigation::{
    connection_label, namespace_scope_label, toggle_namespace, ProcessRow,
};
use podscope_core::processes::{self, ProcessKind, ProcessMessage, Processes};
use podscope_core::read_only::{self, ALLOW_LABEL, LOCK_LABEL};
use podscope_core::symbols::{LOCK, OPEN_LOCK};
use podscope_core::update_view::{UpdateMessage, ABOUT_TIP};
use podscope_core::workspace::{ConnState, Tab};

use crate::about::Update;
use crate::frame::Main;
use crate::part::Part;
use crate::theme::colors;
use crate::widgets::{button, class_color, column, cover, dot, icon, over_all, row, sends};

pub struct StatusBar {
    main: Main,
    updates: Update,
    processes: Entity<Part<Processes>>,
    _subscriptions: [Subscription; 3],
}

impl StatusBar {
    pub fn new(main: Main, updates: Update, cx: &mut Context<Self>) -> Self {
        let processes = cx.new(|cx| Part::new(Processes::default(), |_, (), _| {}, cx));
        Self {
            _subscriptions: [
                cx.observe(&main, |_, _, cx| cx.notify()),
                cx.observe(&updates, |_, _, cx| cx.notify()),
                cx.observe(&processes, |_, _, cx| cx.notify()),
            ],
            main,
            updates,
            processes,
        }
    }

    #[cfg(test)]
    pub fn parts(&self) -> (Update, Entity<Part<Processes>>) {
        (self.updates.clone(), self.processes.clone())
    }

    fn sends(&self, message: impl Fn() -> ProcessMessage + 'static) -> impl Fn(&mut App) {
        let processes = self.processes.clone();
        move |cx| processes.update(cx, |processes, cx| processes.send(message(), cx))
    }

    /// The namespaces to show, to choose from.
    fn namespaces(&self, tab: &Tab) -> impl IntoElement {
        let label = namespace_scope_label(&tab.ns_filter);
        let (all, chosen) = (tab.namespaces.clone(), tab.ns_filter.clone());
        let main = self.main.clone();
        button("namespaces", format!("{label} ▾"))
            .ghost()
            .xsmall()
            .accessibility_label(format!("Namespaces: {label}"))
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                let pick = |menu: PopupMenu, label: &str, is_on, names: Vec<_>| {
                    let main = main.clone();
                    let item = PopupMenuItem::new(label.to_string()).checked(is_on);
                    menu.item(item.on_click(move |_, _, cx| {
                        let names = names.clone();
                        main.update(cx, |main, cx| main.send(W::PickNamespaces(names), cx));
                    }))
                };
                let menu = menu.scrollable(true).max_h(px(420.0)).min_w(px(200.0));
                let menu = pick(menu, "All namespaces", chosen.is_empty(), Vec::new()).separator();
                all.iter().fold(menu, |menu, name| {
                    let next = toggle_namespace(&chosen, name, all.len());
                    pick(menu, name, chosen.contains(name), next)
                })
            })
    }

    /// Which cluster this is, and its version.
    fn cluster(&self, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let model = self.main.read(cx).model();
        let tab = model.tab();
        let version = tab.and_then(|tab| tab.connection()?.version.clone());
        let name = tab.map_or("no cluster".into(), |tab| model.cluster_name(&tab.context));
        row()
            .gap(px(6.0))
            .child(dot(class_of(conn_of(tab)), p))
            .child(name)
            .children(version.map(|v| div().text_color(rgba(p.text_dimmed)).child(v)))
            .children(tab.and_then(|tab| self.lock(&tab.context, cx)))
    }

    /// Whether the cluster can be changed, and the button to change that.
    fn lock(&self, context: &str, cx: &App) -> Option<impl IntoElement> {
        let is_read_only = self.main.read(cx).model().lock(context)?.is_read_only();
        let (strokes, tip) = match is_read_only {
            true => (LOCK, ALLOW_LABEL),
            false => (OPEN_LOCK, LOCK_LABEL),
        };
        let context = context.to_string();
        let ask = move || W::Cluster(context.clone(), ClusterCommand::Lock);
        let color = match is_read_only {
            true => colors(cx).warning,
            false => colors(cx).text_dimmed,
        };
        let label = is_read_only.then(|| div().text_size(px(12.0)).child(read_only::LABEL));
        let sign = row()
            .gap(px(4.0))
            .text_color(rgba(color))
            .child(icon(strokes).size(px(13.0)))
            .children(label);
        Some(
            Button::new("lock")
                .ghost()
                .xsmall()
                .accessibility_label(tip.trim_end_matches('…'))
                .tooltip(tip)
                .child(sign)
                .on_click(sends(&self.main, ask)),
        )
    }

    fn processes_button(&self, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let model = self.processes.read(cx).model();
        let count = Some(model.count()).filter(|count| *count > 0).map(|count| {
            div()
                .min_w(px(16.0))
                .px(px(4.0))
                .rounded(px(8.0))
                .bg(rgba(p.accent))
                .text_color(rgba(p.on_accent))
                .text_center()
                .text_size(px(10.0))
                .line_height(px(16.0))
                .child(count.to_string())
        });
        let is_open = model.is_open;
        let toggle = self.sends(move || ProcessMessage::Open(!is_open));
        button("processes", processes::LABEL)
            .ghost()
            .xsmall()
            .tooltip(processes::TIP)
            .children(count)
            .on_click(move |_, _, cx| toggle(cx))
    }

    fn process(&self, kind: ProcessKind, process: ProcessRow, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let id = SharedString::from(format!("{kind:?}-{}", process.id));
        let number = process.id;
        let stop = self.sends(move || ProcessMessage::Stop(kind, number));
        row()
            .id(id)
            .test_support()
            .role(Role::ListItem)
            .aria_label(process.summary.clone())
            .gap(px(12.0))
            .px(px(12.0))
            .py(px(8.0))
            .border_b_1()
            .border_color(rgba(p.row_border))
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.0))
                    .text_size(px(12.0))
                    .child(div().truncate().child(process.summary))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(rgba(p.text_dimmed))
                            .child(process.target),
                    ),
            )
            .child(
                button("stop", "Stop")
                    .danger()
                    .outline()
                    .xsmall()
                    .tooltip(kind.stop_tip())
                    .on_click(move |_, _, cx| stop(cx)),
            )
    }

    /// What runs in the background, to stop it.
    fn panel(&self, window: &Window, cx: &App) -> Option<impl IntoElement> {
        let p = colors(cx);
        let model = self.processes.read(cx).model();
        if !model.is_open {
            return None;
        }
        let mut content = Vec::new();
        for (kind, rows) in model.sections() {
            let title = div()
                .px(px(12.0))
                .pt(px(9.0))
                .pb(px(4.0))
                .text_size(px(10.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgba(p.text_dimmed))
                .child(kind.title().to_uppercase());
            content.push(title.into_any_element());
            let rows = rows.into_iter();
            content.extend(rows.map(|row| self.process(kind, row, cx).into_any_element()));
        }
        if content.is_empty() {
            let empty = div()
                .px(px(12.0))
                .py(px(18.0))
                .text_size(px(12.0))
                .text_center()
                .text_color(rgba(p.text_dimmed))
                .child(processes::EMPTY);
            content.push(empty.into_any_element());
        }
        let panel = column()
            .id("process-panel")
            .test_support()
            .role(Role::Group)
            .aria_label(processes::TITLE)
            .occlude()
            .absolute()
            .right(px(12.0))
            .bottom(px(30.0))
            .w(px(420.0))
            .max_h(px(440.0).min(window.viewport_size().height - px(60.0)))
            .overflow_y_scroll()
            .bg(rgba(p.bg_primary))
            .border_1()
            .border_color(rgba(p.border_faint))
            .rounded(cx.theme().radius)
            .shadow_lg()
            .text_color(rgba(p.text_primary))
            // A press here does not close it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px(px(12.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(rgba(p.border))
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgba(p.text_accent))
                    .child(processes::TITLE),
            )
            .children(content);
        let close = self.sends(|| ProcessMessage::Open(false));
        Some(over_all(
            cover("process-cover", 0x00000000, close, window).child(panel),
        ))
    }

    fn version_button(&self, cx: &App) -> impl IntoElement {
        let updates = self.updates.clone();
        button("version", self.updates.read(cx).model().status_label())
            .ghost()
            .xsmall()
            .tooltip(ABOUT_TIP)
            .on_click(move |_, _, cx| {
                updates.update(cx, |updates, cx| {
                    updates.send(UpdateMessage::About(true), cx);
                });
            })
    }
}

fn conn_of(tab: Option<&Tab>) -> &ConnState {
    tab.map_or(&ConnState::Disconnected, |tab| &tab.conn)
}

/// The class of the dot for a connection.
fn class_of(conn: &ConnState) -> &'static str {
    match conn {
        ConnState::Connected { .. } => "ok",
        ConnState::Connecting => "notice",
        ConnState::Failed(_) => "error",
        ConnState::Disconnected => "unknown",
    }
}

impl Render for StatusBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let tab = self.main.read(cx).model().tab();
        let conn = conn_of(tab);
        let label_color = match conn {
            ConnState::Connected { .. } | ConnState::Failed(_) => class_color(class_of(conn), p),
            ConnState::Connecting | ConnState::Disconnected => None,
        };
        row()
            .id("status-bar")
            .role(Role::Status)
            .flex_none()
            .h(px(24.0))
            .gap(px(14.0))
            .px(px(12.0))
            .bg(rgba(p.bg_main))
            .border_t_1()
            .border_color(rgba(p.border))
            .text_size(px(12.0))
            .text_color(rgba(p.text_secondary))
            .child(self.cluster(cx))
            .child(div().flex_1())
            .child(self.processes_button(cx))
            .children(tab.map(|tab| self.namespaces(tab)))
            .child(
                div()
                    .text_color(label_color.unwrap_or(rgba(p.text_secondary)))
                    .child(connection_label(conn)),
            )
            .child(self.version_button(cx))
            .children(self.panel(window, cx))
    }
}
