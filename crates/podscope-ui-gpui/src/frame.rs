//! The window: clusters, navigator and page tabs around the page.

use futures::StreamExt;
use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Sizable, WindowExt};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::clipboard::copy;
use podscope_core::clusters::PICK_FILES;
use podscope_core::helm_releases::HelmMessage;
use podscope_core::integration_table::{IntegrationMessage, IntegrationTable, Source};
use podscope_core::k8s::ClusterConn;
use podscope_core::main_window::{Feature, MainWindow, WindowMessage as W, WindowRequest};
use podscope_core::model::Model;
use podscope_core::navigation::{connection_hint, window_title};
use podscope_core::notice;
use podscope_core::object_menu::{Jump, JumpTo};
use podscope_core::object_panel::{PanelMessage, PanelRequest};
use podscope_core::page::Page;
use podscope_core::port_forward_view::ForwardsMessage;
use podscope_core::resource_table::{ResourceTable, TableMessage as M};
use podscope_core::update_view::{Updates, BUSY};
use podscope_core::workspace::{ConnState, Tab, ViewCloseAction};
use podscope_integrations::eso::EsoView;
use podscope_integrations::flux::FluxView;

use crate::dashboards::{self, DashboardPage};
use crate::dock::DockPanel;
use crate::helm_releases::{self, HelmPage};
use crate::integration_list::IntegrationList;
use crate::metrics_page::MetricsPage;
use crate::missing::USE_WEB;
use crate::overlays::Overlays;
use crate::overview::{Leave, OverviewPage};
use crate::part::Part;
use crate::port_forwards::{self, ForwardsPage};
use crate::resource_list::ResourceList;
use crate::sidebar::Sidebar;
use crate::status_bar::StatusBar;
use crate::theme::{self, colors};
use crate::title_bar::TopBar;
use crate::widgets::{button, column, focus_line, loading, outcome, row, sends};
use crate::{about, missing};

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
    Helm(Entity<HelmPage>),
    /// Only the web interface has it so far.
    Missing,
}

pub struct Frame {
    main: Main,
    title_bar: Entity<TopBar>,
    sidebar: Entity<Sidebar>,
    dock: Entity<DockPanel>,
    status_bar: Entity<StatusBar>,
    overlays: Entity<Overlays>,
    open: Option<Open>,
    /// What the next page shows first.
    arrive: Option<JumpTo>,
    /// Why Podscope did not restart.
    problem: Option<String>,
    _main: Subscription,
    _notices: Task<()>,
}

impl Frame {
    pub fn new(
        mut model: MainWindow,
        updates: Updates,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        theme::apply(model.theme, cx);
        model.missing = missing::FEATURES;
        let own = window.window_handle();
        let on_request = move |_: &mut Part<MainWindow>, request, cx: &mut Context<_>| {
            match request {
                WindowRequest::OpenUrl(url) => cx.open_url(url),
                WindowRequest::PickKubeconfigs => pick_kubeconfigs(cx),
                WindowRequest::NotYet(feature) => {
                    let main = cx.entity();
                    let tell = move |cx: &mut App| {
                        let tell = |_, window: &mut Window, cx: &mut App| {
                            missing::tell(feature, &main, window, cx);
                        };
                        // The window can be gone by then.
                        let _ = own.update(cx, tell);
                    };
                    cx.defer(tell);
                }
                // The core says that these are missing.
                WindowRequest::OpenWindow(_) => {}
            }
        };
        let main = cx.new(|cx| Part::new(model, on_request, cx));
        let updates = about::updates(updates, cx);
        window.on_window_should_close(cx, may_close);
        let title_bar = cx.new(|cx| TopBar::new(main.clone(), cx));
        let sidebar = cx.new(|cx| Sidebar::new(main.clone(), cx));
        let dock = cx.new(|cx| DockPanel::new(main.clone(), window, cx));
        let status_bar = cx.new(|cx| StatusBar::new(main.clone(), updates.clone(), cx));
        let overlays = cx.new(|cx| Overlays::new(main.clone(), updates, window, cx));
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
            title_bar,
            sidebar,
            dock,
            status_bar,
            overlays,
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

    /// The updates and the background processes.
    #[cfg(test)]
    pub fn parts(
        &self,
        cx: &App,
    ) -> (
        about::Update,
        Entity<Part<podscope_core::processes::Processes>>,
    ) {
        self.status_bar.read(cx).parts()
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
                        PageView::Helm(page) => {
                            let message = HelmMessage::Namespaces(namespaces);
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
                    | PageView::Helm(_)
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
            Page::HelmReleases => self.open_helm(conn, namespaces, window, cx),
            Page::CostMonitoring => PageView::Missing,
        }
    }

    fn open_helm(
        &self,
        conn: ClusterConn,
        namespaces: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PageView {
        let frame = cx.weak_entity();
        let jump = move |jump, cx: &mut App| later(&frame, cx, |frame, cx| frame.jump(jump, cx));
        let releases = helm_releases::open(conn, namespaces, jump, cx);
        PageView::Helm(cx.new(|cx| HelmPage::new(releases, window, cx)))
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

    /// Closes Podscope and opens it with the web interface on this page.
    fn use_web(&mut self, page: Page, cx: &mut Context<Self>) {
        match missing::start_web(&page) {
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
                .on_click(sends(&self.main, move || {
                    W::ShowViewTab(true, shown.clone())
                }))
                .child(div().flex_1().truncate().child(title))
                .child(close_button(&self.main, "Close view tab", move || {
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
            .child(again.on_click(sends(&self.main, move || W::OpenCluster(context.clone()))))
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
            button("use-web", USE_WEB)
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
                PageView::Helm(page) => page.clone().into_any_element(),
                PageView::Missing => self.missing(&open.page, cx),
            },
            (None, Some(tab)) if tab.connection().is_some() => {
                note("No page open", "Choose one on the left.", cx).into_any_element()
            }
            (None, tab) => self.no_connection(tab, cx),
        }
    }
}

/// The small button that closes a tab.
pub fn close_button(main: &Main, tip: &'static str, message: impl Fn() -> W + 'static) -> Button {
    Button::new("close")
        .ghost()
        .with_size(px(18.0))
        .label("✕")
        .text_size(px(10.0))
        .accessibility_label(tip)
        .tooltip(tip)
        .on_click(sends(main, message))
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

/// Lets the user choose kubeconfigs to add.
fn pick_kubeconfigs(cx: &mut Context<Part<MainWindow>>) {
    let options = PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some(PICK_FILES.into()),
    };
    let picked = cx.prompt_for_paths(options);
    cx.spawn(async move |main, cx| {
        if let Ok(Ok(Some(files))) = picked.await {
            // The window can be gone by then.
            let _ = main.update(cx, |main, cx| main.send(W::AddFiles(files), cx));
        }
    })
    .detach();
}

/// Closing the window ends Podscope, and with it a change to a cluster that is
/// not done yet.
pub fn may_close(window: &mut Window, cx: &mut App) -> bool {
    let is_running = notice::is_running();
    if is_running {
        window.push_notification(Notification::warning(BUSY), cx);
    }
    !is_running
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
        PanelRequest::AskAi(_) => return Err(not_yet(Feature::AskAi.name())),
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
            .relative()
            .size_full()
            .line_height(relative(1.4))
            .bg(rgba(p.bg_primary))
            .text_color(rgba(p.text_primary))
            .child(self.title_bar.clone())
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
            .child(self.status_bar.clone())
            .child(self.overlays.clone())
    }
}
