//! The window: clusters, navigator and page tabs around the page.

use futures::StreamExt;
use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{IconName, Sizable, TitleBar, WindowExt};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::clipboard::copy;
use podscope_core::integration_table::{IntegrationMessage, IntegrationTable, Source};
use podscope_core::k8s::ClusterConn;
use podscope_core::main_window::{MainWindow, WindowMessage as W, WindowRequest};
use podscope_core::model::Model;
use podscope_core::navigation::{
    connection_hint, connection_label, namespace_scope_label, toggle_namespace, window_title,
    TabView,
};
use podscope_core::notice;
use podscope_core::object_menu::{Jump, JumpTo};
use podscope_core::object_panel::{PanelMessage, PanelRequest};
use podscope_core::page::Page;
use podscope_core::port_forward_view::ForwardsMessage;
use podscope_core::resource_table::{ResourceTable, TableMessage as M};
use podscope_core::restart::restart_into;
use podscope_core::workspace::{ConnState, Tab, ViewCloseAction};
use podscope_integrations::eso::EsoView;
use podscope_integrations::flux::FluxView;
use podscope_settings::Theme;

use crate::dashboards::{self, DashboardPage};
use crate::dock::DockPanel;
use crate::integration_list::IntegrationList;
use crate::metrics_page::MetricsPage;
use crate::overview::{Leave, OverviewPage};
use crate::part::Part;
use crate::port_forwards::{self, ForwardsPage};
use crate::resource_list::ResourceList;
use crate::sidebar::Sidebar;
use crate::theme::{self, colors};
use crate::widgets::{button, class_color, column, dot, focus_line, hint, loading, outcome, row};

/// What the window shows and what can be done in it.
pub type Main = Entity<Part<MainWindow>>;

/// Says that this front end lacks something that the other one has.
pub fn not_yet(what: &str) -> String {
    format!("{what}: not in the native interface yet")
}

/// The page that is open. Another cluster, connection or page is another one,
/// so that nothing of the last one stays.
struct Open {
    tab: u64,
    conn: ClusterConn,
    page: Page,
    namespaces: Vec<String>,
    view: PageView,
}

/// What draws a page.
enum PageView {
    Table(Entity<ResourceList>),
    Overview(Entity<OverviewPage>),
    Metrics(Entity<MetricsPage>),
    Integration(Entity<IntegrationList>),
    Dashboard(Entity<DashboardPage>),
    PortForwards(Entity<ForwardsPage>),
    /// Only the web interface has it so far.
    Missing,
}

pub struct Frame {
    main: Main,
    sidebar: Entity<Sidebar>,
    dock: Entity<DockPanel>,
    open: Option<Open>,
    /// What the next page shows first.
    arrive: Option<JumpTo>,
    /// Why Podscope did not restart.
    problem: Option<String>,
    _main: Subscription,
    _notices: Task<()>,
}

impl Frame {
    pub fn new(model: MainWindow, window: &mut Window, cx: &mut Context<Self>) -> Self {
        theme::apply(model.theme, cx);
        let on_request = |_: &mut Part<MainWindow>, request, cx: &mut Context<_>| match request {
            WindowRequest::OpenUrl(url) => cx.open_url(url),
            // Nothing here asks for one yet.
            WindowRequest::OpenWindow(_) => {}
        };
        let main = cx.new(|cx| Part::new(model, on_request, cx));
        let sidebar = cx.new(|cx| Sidebar::new(main.clone(), cx));
        let dock = cx.new(|cx| DockPanel::new(main.clone(), window, cx));
        let mut notices = notice::subscribe();
        let _notices = cx.spawn_in(window, async move |this, cx| {
            while let Some(notice) = notices.next().await {
                let shown = this.update_in(cx, |_, window, cx| {
                    let note = match notice.ok {
                        true => Notification::success(notice.text),
                        // Bad news stays until it is closed.
                        false => Notification::error(notice.text).autohide(false),
                    };
                    window.push_notification(note, cx);
                });
                if shown.is_err() {
                    return;
                }
            }
        });
        Self {
            _main: cx.observe_in(&main, window, Self::main_changed),
            main,
            sidebar,
            dock,
            open: None,
            arrive: None,
            problem: None,
            _notices,
        }
    }

    #[cfg(test)]
    pub fn table(&self, cx: &App) -> Option<crate::object_menu::Table> {
        let PageView::Table(list) = &self.open.as_ref()?.view else {
            return None;
        };
        Some(list.read(cx).table())
    }

    #[cfg(test)]
    pub fn dock(&self) -> Entity<DockPanel> {
        self.dock.clone()
    }

    #[cfg(test)]
    pub fn main(&self) -> Main {
        self.main.clone()
    }

    /// Opens the page that is to be seen now.
    fn main_changed(&mut self, main: Main, window: &mut Window, cx: &mut Context<Self>) {
        let model = main.read(cx).model();
        let context = model.tab().map(|tab| model.cluster_name(&tab.context));
        window.set_window_title(&window_title(context, model.page().map(Page::title)));
        if model.theme != theme::current(cx) {
            let theme = model.theme;
            theme::apply(theme, cx);
            cx.refresh_windows();
        }
        let model = main.read(cx).model();
        let shown = model.tab().and_then(|tab| {
            let page = tab.open_page()?.clone();
            Some((
                tab.id,
                tab.connection()?.clone(),
                page,
                tab.ns_filter.clone(),
            ))
        });
        let Some((tab, conn, page, namespaces)) = shown else {
            self.open = None;
            cx.notify();
            return;
        };
        let same = self
            .open
            .as_mut()
            .filter(|open| open.tab == tab && open.conn == conn && open.page == page);
        match same {
            Some(open) => {
                if open.namespaces != namespaces {
                    open.namespaces = namespaces.clone();
                    match &open.view {
                        PageView::Table(list) => {
                            list.update(cx, |list, cx| list.send(M::Namespaces(namespaces), cx));
                        }
                        PageView::Metrics(page) => {
                            page.update(cx, |page, cx| page.show_namespaces(namespaces, cx));
                        }
                        PageView::Integration(list) => {
                            let message = IntegrationMessage::Namespaces(namespaces);
                            list.update(cx, |list, cx| list.send(message, cx));
                        }
                        PageView::PortForwards(page) => {
                            let message = ForwardsMessage::Namespaces(namespaces);
                            page.update(cx, |page, cx| page.send(message, cx));
                        }
                        // These show the whole cluster.
                        PageView::Overview(_) | PageView::Dashboard(_) | PageView::Missing => {}
                    }
                }
            }
            None => {
                self.problem = None;
                let view = self.open_page(&conn, &page, &namespaces, window, cx);
                self.open = Some(Open {
                    tab,
                    conn,
                    page,
                    namespaces,
                    view,
                });
            }
        }
        // Also when the page to show something on is open already.
        if let Some(to) = self.arrive.take() {
            match self.open.as_ref().map(|open| &open.view) {
                Some(PageView::Table(list)) => {
                    list.update(cx, |list, cx| list.send(M::Arrive(to), cx));
                }
                Some(PageView::Integration(list)) => {
                    let message = IntegrationMessage::Arrive(to);
                    list.update(cx, |list, cx| list.send(message, cx));
                }
                // Nothing on these can be arrived at.
                Some(
                    PageView::Overview(_)
                    | PageView::Metrics(_)
                    | PageView::Dashboard(_)
                    | PageView::PortForwards(_)
                    | PageView::Missing,
                )
                | None => {}
            }
        }
        cx.notify();
    }

    fn open_page(
        &self,
        conn: &ClusterConn,
        page: &Page,
        namespaces: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PageView {
        let (conn, namespaces) = (conn.clone(), namespaces.to_vec());
        match page {
            Page::Overview => self.open_overview(&conn, window, cx),
            Page::Metrics => PageView::Metrics(cx.new(|cx| MetricsPage::new(conn, namespaces, cx))),
            Page::PortForwards => {
                let forwards = port_forwards::open(conn, namespaces, cx);
                PageView::PortForwards(cx.new(|cx| ForwardsPage::new(forwards, window, cx)))
            }
            Page::Flux(FluxView::Dashboard) => self.open_dashboard(dashboards::flux(conn, cx), cx),
            Page::ExternalSecrets(EsoView::Dashboard) => {
                self.open_dashboard(dashboards::external_secrets(conn, cx), cx)
            }
            Page::Flux(view) => {
                self.open_integration(conn, Source::Flux(*view), namespaces, window, cx)
            }
            Page::ExternalSecrets(view) => {
                let source = Source::ExternalSecrets(*view);
                self.open_integration(conn, source, namespaces, window, cx)
            }
            Page::Pods
            | Page::Deployments
            | Page::StatefulSets
            | Page::DaemonSets
            | Page::ReplicaSets
            | Page::Jobs
            | Page::CronJobs
            | Page::HPAs
            | Page::ConfigMaps
            | Page::Secrets
            | Page::Services
            | Page::Ingresses
            | Page::PersistentVolumes
            | Page::PersistentVolumeClaims
            | Page::Nodes
            | Page::Events
            | Page::Generic(_) => {
                PageView::Table(self.open_table(conn, page.clone(), namespaces, window, cx))
            }
            Page::CostMonitoring | Page::HelmReleases => PageView::Missing,
        }
    }

    fn open_dashboard(&self, model: dashboards::Model, cx: &mut Context<Self>) -> PageView {
        let main = self.main.clone();
        PageView::Dashboard(cx.new(|cx| DashboardPage::new(main, model, cx)))
    }

    fn open_integration(
        &self,
        conn: ClusterConn,
        source: Source,
        namespaces: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PageView {
        let model = IntegrationTable::new(conn.clone(), source, namespaces, true);
        let on_request = does(cx.weak_entity(), IntegrationMessage::Panel);
        let table = cx.new(|cx| Part::new(model, on_request, cx));
        PageView::Integration(cx.new(|cx| IntegrationList::new(conn, table, window, cx)))
    }

    fn open_overview(
        &self,
        conn: &ClusterConn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PageView {
        let tab = self.main.read(cx).model().tab();
        let context = tab.map(|tab| tab.context.clone()).unwrap_or_default();
        let page = cx.new(|cx| OverviewPage::new(conn.clone(), context, window, cx));
        let leave = |this: &mut Self, _, to: &Leave, cx: &mut Context<Self>| match to {
            Leave::Page(page) => this.send(W::ShowPage(page.clone()), cx),
            Leave::Object(jump) => this.jump(jump.clone(), cx),
        };
        cx.subscribe(&page, leave).detach();
        PageView::Overview(page)
    }

    fn open_table(
        &self,
        conn: ClusterConn,
        page: Page,
        namespaces: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ResourceList> {
        let model = ResourceTable::new(conn.clone(), page, namespaces, true);
        let on_request = does(cx.weak_entity(), M::Panel);
        let table = cx.new(|cx| Part::new(model, on_request, cx));
        cx.new(|cx| ResourceList::new(conn, table, window, cx))
    }

    fn jump(&mut self, jump: Jump, cx: &mut Context<Self>) {
        self.arrive = Some(jump.to);
        self.send(W::ShowPage(jump.page), cx);
    }

    fn send(&self, message: W, cx: &mut Context<Self>) {
        self.main.update(cx, |main, cx| main.send(message, cx));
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

    /// Closes Podscope and opens it with the web interface on this page.
    fn use_web(&mut self, page: Page, cx: &mut Context<Self>) {
        match restart_into("web", &page) {
            Ok(()) => cx.quit(),
            Err(text) => self.problem = Some(text),
        }
        cx.notify();
    }

    /// The menu of a tab, for the tabs around it.
    fn close_menu<T: IntoElement + ParentElement + Styled + InteractiveElement + 'static>(
        &self,
        tab: T,
        place: usize,
        count: usize,
        message: impl Fn(ViewCloseAction) -> W + Clone + 'static,
    ) -> impl IntoElement {
        let main = self.main.clone();
        tab.context_menu(move |menu, _, _| {
            let items = [
                ("Close All Tabs", ViewCloseAction::All, true),
                ("Close Other Tabs", ViewCloseAction::Others, count > 1),
                ("Close Tabs to the Left", ViewCloseAction::Left, place > 0),
                (
                    "Close Tabs to the Right",
                    ViewCloseAction::Right,
                    place + 1 < count,
                ),
            ];
            let items = items.into_iter().filter(|(_, _, is_there)| *is_there);
            items.fold(menu, |menu, (label, action, _)| {
                let (main, message) = (main.clone(), message.clone());
                menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    main.update(cx, |main, cx| main.send(message(action), cx));
                }))
            })
        })
    }

    fn close_button(&self, tip: &'static str, message: impl Fn() -> W + 'static) -> Button {
        Button::new("close")
            .ghost()
            .with_size(px(18.0))
            .label("✕")
            .text_size(px(10.0))
            .accessibility_label(tip)
            .tooltip(tip)
            .on_click(self.sends(message))
    }

    fn cluster_tab(
        &self,
        place: usize,
        count: usize,
        tab: TabView,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = colors(cx);
        let id = tab.id;
        let color = tab.color.and_then(|c| Rgba::try_from(c.as_str()).ok());
        let (text, bg, border) = match tab.active {
            true => (p.text_primary, p.active_bg, p.border),
            false => (p.text_dimmed, p.bg_primary, p.border_faint),
        };
        let strip = row()
            .id(SharedString::from(format!("cluster-tab-{id}")))
            .test_support()
            .role(Role::Tab)
            .aria_label(tab.display.clone())
            .aria_selected(tab.active)
            .tab_index(0)
            .flex_none()
            .h(px(26.0))
            .gap(px(6.0))
            .pl(px(8.0))
            .pr(px(4.0))
            .border_1()
            .border_color(rgba(border))
            .rounded(px(3.0))
            .bg(rgba(bg))
            .text_color(rgba(text))
            .text_size(px(12.0))
            .cursor_pointer()
            .hover(|style| style.text_color(rgba(p.text_primary)))
            .focus_visible(|style| style.shadow(focus_line(p)))
            .tooltip(hint(tab.context))
            // Otherwise the title bar moves the window.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(self.sends(move || W::SelectCluster(id)))
            .child(
                div()
                    .child("⬢")
                    .when_some(color, |this, color| this.text_color(color)),
            )
            .child(div().max_w(px(240.0)).truncate().child(tab.display))
            .child(self.close_button("Close cluster tab", move || W::CloseCluster(id)));
        self.close_menu(strip, place, count, move |action| {
            W::CloseClusters(id, action)
        })
    }

    fn title_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let tabs = self.main.read(cx).model().tab_views();
        let count = tabs.len();
        let tabs = tabs.into_iter().enumerate();
        let tabs = tabs.map(|(place, tab)| self.cluster_tab(place, count, tab, cx));
        let tabs: Vec<_> = tabs.map(IntoElement::into_any_element).collect();
        let (icon, tip) = match theme::current(cx) {
            Theme::Dark => (IconName::Sun, "Switch to light theme"),
            Theme::Light => (IconName::Moon, "Switch to dark theme"),
        };
        TitleBar::new()
            .h(px(40.0))
            .bg(rgba(p.bg_main))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba(p.text_accent))
                            .child("Podscope"),
                    )
                    .child(
                        row()
                            .id("cluster-tabs")
                            .role(Role::TabList)
                            .aria_label("Clusters")
                            .overflow_x_scroll()
                            .gap(px(6.0))
                            .children(tabs),
                    ),
            )
            .child(
                Button::new("theme")
                    .ghost()
                    .small()
                    .mr(px(8.0))
                    .icon(icon)
                    .accessibility_label(tip)
                    .tooltip(tip)
                    .on_click(self.sends(|| W::ToggleTheme)),
            )
    }

    /// The tabs of the open pages.
    fn page_tabs(&self, tab: &Tab, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let open = tab.open_page();
        let count = tab.view_tabs.len();
        let tabs = tab.view_tabs.iter().enumerate().map(|(place, page)| {
            let title = page.title();
            let is_active = open == Some(page);
            let (shown, closed, anchor) = (page.clone(), page.clone(), page.clone());
            let strip = row()
                .id(SharedString::from(format!("page-tab-{page:?}")))
                .test_support()
                .role(Role::Tab)
                .aria_label(title.clone())
                .aria_selected(is_active)
                .tab_index(0)
                .flex_none()
                .h(px(28.0))
                .min_w(px(80.0))
                .max_w(px(220.0))
                .gap(px(8.0))
                .pl(px(8.0))
                .pr(px(4.0))
                .rounded_t(px(3.0))
                .text_size(px(12.0))
                .text_color(rgba(p.text_secondary))
                .cursor_pointer()
                .when(is_active, |this| {
                    this.bg(rgba(p.bg_primary)).text_color(rgba(p.text_accent))
                })
                .hover(|style| style.bg(rgba(p.hover)).text_color(rgba(p.text_primary)))
                .focus_visible(|style| style.shadow(focus_line(p)))
                .on_click(self.sends(move || W::ShowViewTab(true, shown.clone())))
                .child(div().flex_1().truncate().child(title))
                .child(self.close_button("Close view tab", move || {
                    W::CloseViewTab(true, closed.clone())
                }));
            let menu = move |action| W::CloseViewTabs(true, anchor.clone(), action);
            self.close_menu(strip, place, count, menu)
                .into_any_element()
        });
        let tabs: Vec<_> = tabs.collect();
        row()
            .id("page-tabs")
            .role(Role::TabList)
            .aria_label("Pages")
            .flex_none()
            .flex_wrap()
            .gap(px(2.0))
            .px(px(6.0))
            .pt(px(3.0))
            .bg(rgba(p.bg_tabs))
            .border_b_1()
            .border_color(rgba(p.border))
            .children(tabs)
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
                let pick = |menu: component::menu::PopupMenu, label: &str, is_on, names: Vec<_>| {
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

    fn status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let model = self.main.read(cx).model();
        let tab = model.tab();
        let disconnected = ConnState::Disconnected;
        let conn = tab.map_or(&disconnected, |tab| &tab.conn);
        let class = match conn {
            ConnState::Connected { .. } => "ok",
            ConnState::Connecting => "notice",
            ConnState::Failed(_) => "error",
            ConnState::Disconnected => "unknown",
        };
        let version = match conn {
            ConnState::Connected { conn } => conn.version.clone(),
            _ => None,
        };
        let name = tab.map_or("no cluster".into(), |tab| model.cluster_name(&tab.context));
        let label_color = match conn {
            ConnState::Connected { .. } | ConnState::Failed(_) => class_color(class, p),
            _ => None,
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
                    .child(name)
                    .children(version.map(|v| div().text_color(rgba(p.text_dimmed)).child(v))),
            )
            .child(div().flex_1())
            .children(tab.map(|tab| self.namespaces(tab)))
            .child(
                div()
                    .text_color(label_color.unwrap_or(rgba(p.text_secondary)))
                    .child(connection_label(conn)),
            )
            .child(concat!("Podscope ", env!("CARGO_PKG_VERSION")))
    }

    /// What is there instead of a page while there is no connection.
    fn no_connection(&self, tab: Option<&Tab>, cx: &Context<Self>) -> AnyElement {
        let Some(tab) = tab else {
            return note("No cluster open", "Choose one on the left.", cx).into_any_element();
        };
        let ConnState::Failed(text) = &tab.conn else {
            return loading(connection_hint(&tab.conn), cx).into_any_element();
        };
        let context = tab.context.clone();
        let again = button("connect", "Try again").secondary();
        column()
            .items_start()
            .gap(px(12.0))
            .px(px(16.0))
            .py(px(12.0))
            .child(outcome("connection", false, text.clone(), cx).w_full())
            .child(again.on_click(self.sends(move || W::OpenCluster(context.clone()))))
            .into_any_element()
    }

    /// A page that only the web interface has.
    fn missing(&self, page: &Page, cx: &Context<Self>) -> AnyElement {
        let page = page.clone();
        note(
            page.title(),
            "This page is not in the native interface yet.",
            cx,
        )
        .child(
            button("use-web", "Restart into the web interface")
                .secondary()
                .on_click(cx.listener(move |this, _, _, cx| this.use_web(page.clone(), cx))),
        )
        .children(
            self.problem
                .clone()
                .map(|text| outcome("restart", false, text, cx)),
        )
        .into_any_element()
    }

    fn content(&self, cx: &Context<Self>) -> AnyElement {
        let tab = self.main.read(cx).model().tab();
        match (&self.open, tab) {
            (Some(open), _) => match &open.view {
                PageView::Table(list) => list.clone().into_any_element(),
                PageView::Overview(page) => page.clone().into_any_element(),
                PageView::Metrics(page) => page.clone().into_any_element(),
                PageView::Integration(list) => list.clone().into_any_element(),
                PageView::Dashboard(page) => page.clone().into_any_element(),
                PageView::PortForwards(page) => page.clone().into_any_element(),
                PageView::Missing => self.missing(&open.page, cx),
            },
            (None, Some(tab)) if tab.connection().is_some() => {
                note("No page open", "Choose one on the left.", cx).into_any_element()
            }
            (None, tab) => self.no_connection(tab, cx),
        }
    }
}

/// A short text in the middle of the page.
fn note(title: impl Into<SharedString>, text: &'static str, cx: &App) -> Div {
    let p = colors(cx);
    column()
        .items_center()
        .gap(px(12.0))
        .p(px(40.0))
        .text_color(rgba(p.text_dimmed))
        .child(
            div()
                .text_size(px(16.0))
                .text_color(rgba(p.text_accent))
                .child(title.into()),
        )
        .child(text)
}

/// Tells the window something, which can be in the middle of telling the table
/// something.
fn later(
    frame: &WeakEntity<Frame>,
    cx: &mut App,
    work: impl FnOnce(&mut Frame, &mut Context<Frame>) + 'static,
) {
    let frame = frame.clone();
    // The window can be gone by then.
    cx.defer(move |cx| drop(frame.update(cx, work)));
}

/// Does what the tables ask for, and tells them what went wrong.
fn does<T: Model<Request = PanelRequest>>(
    frame: WeakEntity<Frame>,
    message: fn(PanelMessage) -> T::Message,
) -> impl Fn(&mut Part<T>, PanelRequest, &mut Context<Part<T>>) {
    move |table, request, cx| {
        if let Err(text) = run(&frame, request, cx) {
            table.send(message(PanelMessage::Status(Some((false, text)))), cx);
        }
    }
}

/// Does what the table asks for. An error is for its status.
fn run(frame: &WeakEntity<Frame>, request: PanelRequest, cx: &mut App) -> Result<(), String> {
    match request {
        PanelRequest::Jump(jump) => {
            later(frame, cx, move |frame, cx| frame.jump(jump, cx));
        }
        PanelRequest::PickNamespaces(names) => later(frame, cx, move |frame, cx| {
            frame.send(W::PickNamespaces(names), cx);
        }),
        PanelRequest::AskAi(_) => return Err(not_yet("Ask AI")),
        PanelRequest::OpenDock(request) => later(frame, cx, |frame, cx| {
            frame.send(W::OpenDock(request), cx);
        }),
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
        let tab = self.main.read(cx).model().tab();
        let tabs = tab.filter(|tab| tab.connection().is_some() && !tab.view_tabs.is_empty());
        let tabs = tabs.map(|tab| self.page_tabs(tab, cx).into_any_element());
        column()
            .size_full()
            .line_height(relative(1.4))
            .bg(rgba(p.bg_primary))
            .text_color(rgba(p.text_primary))
            .child(self.title_bar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar.clone())
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .children(tabs)
                            .child(div().flex_1().min_h_0().child(self.content(cx)))
                            .child(self.dock.clone()),
                    ),
            )
            .child(self.status_bar(cx))
    }
}
