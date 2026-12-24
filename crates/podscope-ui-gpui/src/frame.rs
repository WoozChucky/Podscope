//! The window around the page. It shows only the Pods of the current context
//! until clusters, page tabs and the dock come from the core.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{IconName, Sizable, TitleBar};
use gpui_kit::*;
use podscope_core::clipboard::copy;
use podscope_core::k8s::{connect, load_contexts, ClusterConn};
use podscope_core::model::handle;
use podscope_core::navigation::{connection_label, namespace_scope_label, window_title};
use podscope_core::object_panel::{PanelMessage, PanelRequest};
use podscope_core::page::Page;
use podscope_core::resource_table::{ResourceTable, TableMessage as M};
use podscope_core::workspace::ConnState;
use podscope_settings::{load_theme, save_theme, Theme};

use crate::part::Part;
use crate::resource_list::ResourceList;
use crate::theme::{self, colors};
use crate::widgets::{button, class_color, column, dot, loading, outcome, row};

/// Says that this front end lacks something that the other one has.
pub fn not_yet(what: &str) -> String {
    format!("{what}: not in the native interface yet")
}

pub struct Frame {
    page: Page,
    context: Option<String>,
    conn: ConnState,
    /// Empty for all namespaces.
    namespaces: Vec<String>,
    list: Option<Entity<ResourceList>>,
    _connecting: Task<()>,
}

impl Frame {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        theme::apply(load_theme(), cx);
        let mut frame = Self {
            page: Page::Pods,
            context: None,
            conn: ConnState::Disconnected,
            namespaces: Vec::new(),
            list: None,
            _connecting: Task::ready(()),
        };
        frame.connect(window, cx);
        frame
    }

    /// Connects to the current context of the kubeconfig.
    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let contexts = load_contexts();
        let current = contexts.current.as_ref();
        let found = contexts.list.iter().find(|c| Some(&c.name) == current);
        self.list = None;
        self.context = found.map(|context| context.name.clone());
        window.set_window_title(&window_title(self.context.clone(), Some(self.page.title())));
        cx.notify();
        let Some(context) = found.cloned() else {
            let problem = contexts.problems.into_iter().next();
            self.conn = problem.map_or(ConnState::Disconnected, |p| ConnState::Failed(p.message));
            return;
        };
        self.conn = ConnState::Connecting;
        let connecting = handle().spawn(async move { connect(&context).await });
        self._connecting = cx.spawn_in(window, async move |this, cx| {
            let result = connecting.await.unwrap_or_else(|e| Err(e.into()));
            // The window can be gone by now.
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(conn) => this.connected(conn, window, cx),
                Err(e) => {
                    this.conn = ConnState::Failed(format!("{e:#}"));
                    cx.notify();
                }
            });
        });
    }

    fn connected(&mut self, conn: ClusterConn, window: &mut Window, cx: &mut Context<Self>) {
        let model = ResourceTable::new(conn.clone(), self.page.clone(), Vec::new(), true);
        let frame = cx.weak_entity();
        let on_request = move |table: &mut Part<ResourceTable>, request, cx: &mut Context<_>| {
            if let Err(text) = run(&frame, table, request, cx) {
                table.send(M::Panel(PanelMessage::Status(Some((false, text)))), cx);
            }
        };
        let table = cx.new(|cx| Part::new(model, on_request, cx));
        self.list = Some(cx.new(|cx| ResourceList::new(conn.clone(), table, window, cx)));
        self.namespaces = Vec::new();
        self.conn = ConnState::Connected { conn };
        cx.notify();
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        let next = match theme::current(cx) {
            Theme::Dark => Theme::Light,
            Theme::Light => Theme::Dark,
        };
        save_theme(next);
        theme::apply(next, cx);
        cx.refresh_windows();
    }

    fn title_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let (icon, tip) = match theme::current(cx) {
            Theme::Dark => (IconName::Sun, "Switch to light theme"),
            Theme::Light => (IconName::Moon, "Switch to dark theme"),
        };
        TitleBar::new()
            .h(px(40.0))
            .bg(rgba(p.bg_main))
            .child(
                row()
                    .gap(px(10.0))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba(p.text_accent))
                            .child("Podscope"),
                    )
                    .children(self.context.clone().map(|context| {
                        div()
                            .text_size(px(12.5))
                            .text_color(rgba(p.text_secondary))
                            .child(context)
                    })),
            )
            .child(
                Button::new("theme")
                    .ghost()
                    .small()
                    .mr(px(8.0))
                    .icon(icon)
                    .accessibility_label(tip)
                    .tooltip(tip)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_theme(cx))),
            )
    }

    fn status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let class = match &self.conn {
            ConnState::Connected { .. } => "ok",
            ConnState::Connecting => "notice",
            ConnState::Failed(_) => "error",
            ConnState::Disconnected => "unknown",
        };
        let version = match &self.conn {
            ConnState::Connected { conn } => conn.version.clone(),
            _ => None,
        };
        let context = self.context.clone().unwrap_or_else(|| "no cluster".into());
        let label = connection_label(&self.conn);
        let label_color = match &self.conn {
            ConnState::Connected { .. } | ConnState::Failed(_) => class_color(class, p),
            _ => None,
        };
        let scope = namespace_scope_label(&self.namespaces);
        let scope: AnyElement = match self.namespaces.is_empty() {
            true => div().child(scope).into_any_element(),
            false => button("namespaces", format!("{scope} ✕"))
                .link()
                .xsmall()
                .on_click(cx.listener(|this, _, _, cx| this.show_all_namespaces(cx)))
                .into_any_element(),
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
            .child(
                row()
                    .gap(px(6.0))
                    .child(dot(class, p))
                    .child(context)
                    .children(version.map(|v| div().text_color(rgba(p.text_dimmed)).child(v))),
            )
            .child(div().flex_1())
            .child(scope)
            .child(
                div()
                    .text_color(label_color.unwrap_or(rgba(p.text_secondary)))
                    .child(label),
            )
            .child(concat!("Podscope ", env!("CARGO_PKG_VERSION")))
    }

    fn show_all_namespaces(&mut self, cx: &mut Context<Self>) {
        self.namespaces.clear();
        if let Some(list) = &self.list {
            list.update(cx, |list, cx| list.send(M::Namespaces(Vec::new()), cx));
        }
        cx.notify();
    }

    /// What is there instead of the page while there is no connection.
    fn placeholder(&self, cx: &Context<Self>) -> AnyElement {
        let text = match &self.conn {
            ConnState::Connecting => {
                return loading("Connecting to cluster…", cx).into_any_element();
            }
            ConnState::Failed(text) => text.clone(),
            _ => "No cluster connected".to_string(),
        };
        let again = button("connect", "Try again").secondary();
        let again = again.on_click(cx.listener(|this, _, window, cx| this.connect(window, cx)));
        column()
            .items_start()
            .gap(px(12.0))
            .px(px(16.0))
            .py(px(12.0))
            .child(outcome("connection", false, text, cx).w_full())
            .child(again)
            .into_any_element()
    }
}

/// Does what the table asks for. An error is for its status.
fn run(
    frame: &WeakEntity<Frame>,
    table: &mut Part<ResourceTable>,
    request: PanelRequest,
    cx: &mut Context<Part<ResourceTable>>,
) -> Result<(), String> {
    match request {
        PanelRequest::Jump(jump) if jump.page == Page::Pods => table.send(M::Arrive(jump.to), cx),
        PanelRequest::Jump(jump) => return Err(not_yet(&jump.page.title())),
        PanelRequest::AskAi(_) => return Err(not_yet("Ask AI")),
        PanelRequest::OpenDock(_) => return Err(not_yet("Dock")),
        PanelRequest::PickNamespaces(names) => {
            table.send(M::Namespaces(names.clone()), cx);
            // The window can be gone by now.
            let _ = frame.update(cx, |frame, cx| {
                frame.namespaces = names;
                cx.notify();
            });
        }
        PanelRequest::Copy(text) => copy(text, false)?,
        PanelRequest::OpenUrl(url) => cx.open_url(&url),
        // The table takes these itself.
        PanelRequest::Refresh => {}
    }
    Ok(())
}

impl Render for Frame {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let page = match &self.list {
            Some(list) => list.clone().into_any_element(),
            None => self.placeholder(cx),
        };
        column()
            .size_full()
            .line_height(relative(1.4))
            .bg(rgba(p.bg_primary))
            .text_color(rgba(p.text_primary))
            .child(self.title_bar(cx))
            .child(div().flex_1().min_h_0().child(page))
            .child(self.status_bar(cx))
    }
}
