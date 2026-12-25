//! The window: clusters, navigator and page tabs around the page.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Sizable, WindowExt};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::clipboard::copy;
use podscope_core::clusters::PICK_FILES;
use podscope_core::copy_files;
use podscope_core::helm_releases::HelmMessage;
use podscope_core::integration_table::{IntegrationMessage, IntegrationTable, Source};
use podscope_core::k8s::ClusterConn;
use podscope_core::main_window::{MainWindow, WindowMessage as W, WindowRequest};
use podscope_core::model::Model;
use podscope_core::navigation::{connection_hint, NO_CLUSTER, NO_PAGE};
use podscope_core::notice;
use podscope_core::object_menu::{Jump, JumpTo, Place, PodDialog};
use podscope_core::object_panel::{PanelMessage, PanelRequest};
use podscope_core::page::Page;
use podscope_core::port_forward_view::ForwardsMessage;
use podscope_core::resource_table::{ResourceTable, TableMessage as M};
use podscope_core::update_view::{UpdateMessage, Updates};
use podscope_core::workspace::{ConnState, Tab};
use podscope_integrations::eso::EsoView;
use podscope_integrations::flux::FluxView;

use crate::ask_ai::AskPanel;
use crate::cost_page::CostPage;
use crate::dashboards::{self, DashboardPage};
use crate::dialogs::FocusBefore;
use crate::dock::DockPanel;
use crate::helm_releases::{self, HelmPage};
use crate::integration_list::IntegrationList;
use crate::metrics_page::MetricsPage;
use crate::overlays::Overlays;
use crate::overview::{Leave, OverviewPage};
use crate::part::Part;
use crate::port_forwards::{self, ForwardsPage};
use crate::resource_list::ResourceList;
use crate::sidebar::Sidebar;
use crate::status_bar::StatusBar;
use crate::theme::{self, colors};
use crate::title_bar::TopBar;
use crate::widgets::{button, column, loading, note_press, outcome, sends};
use crate::{about, pod_dialogs, separate, split};

/// What the window shows and what can be done in it.
pub type Main = Entity<Part<MainWindow>>;

/// What a side of the window is to show.
struct Wanted {
    tab: u64,
    conn: ClusterConn,
    page: Page,
    namespaces: Vec<String>,
}

impl Wanted {
    fn new(tab: &Tab, is_right: bool) -> Option<Self> {
        Some(Self {
            tab: tab.id,
            conn: tab.connection()?.clone(),
            page: tab.page_on(is_right)?.clone(),
            namespaces: tab.ns_filter.clone(),
        })
    }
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

impl Open {
    fn is(&self, wanted: &Wanted) -> bool {
        self.tab == wanted.tab && self.conn == wanted.conn && self.page == wanted.page
    }

    fn show_namespaces(&mut self, namespaces: Vec<String>, cx: &mut App) {
        if self.namespaces == namespaces {
            return;
        }
        self.namespaces = namespaces.clone();
        match &self.view {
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
            PageView::Helm(page) => {
                let message = HelmMessage::Namespaces(namespaces);
                page.update(cx, |page, cx| page.send(message, cx));
            }
            PageView::Overview(_) | PageView::Cost(_) | PageView::Dashboard(_) => {}
        }
    }
}

/// What draws a page.
enum PageView {
    Table(Entity<ResourceList>),
    Overview(Entity<OverviewPage>),
    Metrics(Entity<MetricsPage>),
    Cost(Entity<CostPage>),
    Integration(Entity<IntegrationList>),
    Dashboard(Entity<DashboardPage>),
    PortForwards(Entity<ForwardsPage>),
    Helm(Entity<HelmPage>),
}

/// What only the main window has around its pages.
struct Around {
    title_bar: Entity<TopBar>,
    sidebar: Entity<Sidebar>,
    dock: Entity<DockPanel>,
    /// Since it was opened for the first time.
    ask_ai: Option<Entity<AskPanel>>,
    status_bar: Entity<StatusBar>,
    overlays: Entity<Overlays>,
    updates: about::Update,
}

pub struct Frame {
    main: Main,
    /// A window with pages of the main one does without.
    around: Option<Around>,
    /// The main window, if this is not the one.
    owner: Option<separate::Owner>,
    /// The pages on the left and on the right. Without a split there is only
    /// the right one.
    open: [Option<Open>; 2],
    /// What the next page shows first.
    arrive: Option<JumpTo>,
    /// The dialog about a Pod that is open.
    dialog: Option<AnyView>,
    before_dialog: FocusBefore,
    own: AnyWindowHandle,
    _main: Subscription,
    _notices: Task<()>,
}

impl Frame {
    pub fn new(
        model: MainWindow,
        updates: Updates,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        theme::apply(model.theme, cx);
        let mut frame = Self::with_pages(model, window, cx);
        let main = &frame.main;
        let updates = about::updates(updates, main, cx);
        window.on_window_should_close(cx, may_close);
        let this = cx.weak_entity();
        frame.around = Some(Around {
            title_bar: cx.new(|cx| TopBar::new(main.clone(), cx)),
            sidebar: cx.new(|cx| Sidebar::new(main.clone(), cx)),
            dock: cx.new(|cx| DockPanel::new(main.clone(), this, window, cx)),
            ask_ai: None,
            status_bar: cx.new(|cx| StatusBar::new(main.clone(), updates.clone(), cx)),
            overlays: cx.new(|cx| Overlays::new(main.clone(), updates.clone(), window, cx)),
            updates,
        });
        frame
    }

    /// A window with only the pages of `model`, which come from `owner`.
    pub fn separate(
        model: MainWindow,
        owner: &Main,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut frame = Self::with_pages(model, window, cx);
        let follow = |this: &mut Self, owner: Main, cx: &mut Context<Self>| {
            let prefs = &owner.read(cx).model().prefs;
            if *prefs != this.main.read(cx).model().prefs {
                let prefs = prefs.clone();
                this.send(W::Prefs(prefs), cx);
            }
        };
        cx.observe(owner, follow).detach();
        cx.observe_release(owner, |_, _, cx| cx.notify()).detach();
        frame.owner = Some(owner.downgrade());
        window.on_window_should_close(cx, may_close);
        frame.main_changed(frame.main.clone(), window, cx);
        frame
    }

    fn with_pages(model: MainWindow, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let own = window.window_handle();
        let frame = cx.weak_entity();
        let on_request = move |_: &mut Part<MainWindow>, request, cx: &mut Context<_>| {
            match request {
                WindowRequest::OpenUrl(url) => cx.open_url(url),
                WindowRequest::PickKubeconfigs => pick_kubeconfigs(cx),
                WindowRequest::LocksChanged => cx.refresh_windows(),
                WindowRequest::ChooseInterface(interface) => {
                    Frame::later(&frame, cx, move |frame, cx| {
                        let Some(around) = &frame.around else {
                            return;
                        };
                        around.updates.update(cx, |updates, cx| {
                            updates.send(UpdateMessage::ChooseInterface(interface), cx);
                            updates.send(UpdateMessage::About(true), cx);
                        });
                    });
                }
                WindowRequest::OpenWindow(apart) => {
                    let main = cx.entity();
                    cx.defer(move |cx| {
                        let open = |_, window: &mut Window, cx: &mut App| {
                            separate::open(&main, *apart, window, cx);
                        };
                        // The window can be gone by then.
                        let _ = own.update(cx, open);
                    });
                }
            }
        };
        let main = cx.new(|cx| Part::new(model, on_request, cx));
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
            around: None,
            owner: None,
            open: [None, None],
            arrive: None,
            dialog: None,
            before_dialog: FocusBefore::default(),
            own,
            _notices,
        }
    }

    #[cfg(test)]
    pub fn table(&self, cx: &App) -> Option<crate::object_menu::Table> {
        self.table_on(true, cx)
    }

    #[cfg(test)]
    pub fn table_on(&self, is_right: bool, cx: &App) -> Option<crate::object_menu::Table> {
        let open = self.open[usize::from(is_right)].as_ref()?;
        let PageView::Table(list) = &open.view else {
            return None;
        };
        Some(list.read(cx).table())
    }

    #[cfg(test)]
    pub fn dock(&self) -> Entity<DockPanel> {
        self.around.as_ref().unwrap().dock.clone()
    }

    #[cfg(test)]
    pub fn dialog(&self) -> Option<AnyView> {
        self.dialog.clone()
    }

    #[cfg(test)]
    pub fn ask_ai(&self) -> Option<Entity<AskPanel>> {
        self.around.as_ref()?.ask_ai.clone()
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
        self.around.as_ref().unwrap().status_bar.read(cx).parts()
    }

    /// Opens the pages that are to be seen now.
    fn main_changed(&mut self, main: Main, window: &mut Window, cx: &mut Context<Self>) {
        // Without pages it still can have to tell how a change or a copy went.
        if main.read(cx).model().is_done() && !ends_copy(cx) && may_close(window, cx) {
            window.remove_window();
            return;
        }
        let model = main.read(cx).model();
        let was_opened = model.ask.was_opened;
        window.set_window_title(&model.title());
        // The theme is that of all windows.
        if self.is_main() && model.theme != theme::current(cx) {
            let theme = model.theme;
            theme::apply(theme, cx);
            cx.refresh_windows();
        }
        if let Some(around) = &mut self.around {
            if around.ask_ai.is_none() && was_opened {
                let main = main.clone();
                let panel = cx.new(|cx| AskPanel::new(main, window, cx));
                // The page makes room for it.
                cx.observe(&panel, |_, _, cx| cx.notify()).detach();
                around.ask_ai = Some(panel);
            }
        }
        let tab = main.read(cx).model().tab();
        let active = usize::from(tab.is_none_or(Tab::is_right_active));
        let wanted = [false, true].map(|is_right| Wanted::new(tab?, is_right));
        let kept = self.keep(&wanted);
        for (side, (kept, wanted)) in kept.into_iter().zip(wanted).enumerate() {
            let Some(wanted) = wanted else {
                continue;
            };
            let open = match kept {
                Some(mut open) => {
                    open.show_namespaces(wanted.namespaces, cx);
                    open
                }
                None => {
                    let Wanted {
                        tab,
                        conn,
                        page,
                        namespaces,
                    } = wanted;
                    let view = self.open_page(&conn, &page, &namespaces, window, cx);
                    Open {
                        tab,
                        conn,
                        page,
                        namespaces,
                        view,
                    }
                }
            };
            self.open[side] = Some(open);
        }
        // Also when the page to show something on is open already.
        if let Some(to) = self.arrive.take() {
            match self.open[active].as_ref().map(|open| &open.view) {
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
                    | PageView::Cost(_)
                    | PageView::Dashboard(_)
                    | PageView::PortForwards(_)
                    | PageView::Helm(_),
                )
                | None => {}
            }
        }
        cx.notify();
    }

    fn is_main(&self) -> bool {
        self.around.is_some()
    }

    /// Takes the pages that stay open out of the window, with their state. One
    /// can have moved to the other side.
    fn keep(&mut self, wanted: &[Option<Wanted>; 2]) -> [Option<Open>; 2] {
        let mut last = std::mem::take(&mut self.open);
        let mut take = |from: usize, side: usize| {
            let wanted = wanted[side].as_ref()?;
            last[from].take_if(|open| open.is(wanted))
        };
        let [left, right] = [take(0, 0), take(1, 1)];
        [left.or_else(|| take(1, 0)), right.or_else(|| take(0, 1))]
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
            Page::CostMonitoring => PageView::Cost(cx.new(|cx| CostPage::new(conn, window, cx))),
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
        let jump =
            move |jump, cx: &mut App| Frame::later(&frame, cx, |frame, cx| frame.jump(jump, cx));
        let releases = helm_releases::open(conn, namespaces, jump, cx);
        PageView::Helm(cx.new(|cx| HelmPage::new(releases, window, cx)))
    }

    fn open_dashboard(&self, model: dashboards::Model, cx: &mut Context<Self>) -> PageView {
        let main = self.main.clone();
        let frame = cx.weak_entity();
        let jump =
            move |jump, cx: &mut App| Frame::later(&frame, cx, |frame, cx| frame.jump(jump, cx));
        PageView::Dashboard(cx.new(|cx| DashboardPage::new(main, jump, model, cx)))
    }

    fn open_integration(
        &self,
        conn: ClusterConn,
        source: Source,
        namespaces: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PageView {
        let model = IntegrationTable::new(
            conn.clone(),
            source,
            namespaces,
            Place::native(self.is_main()),
        );
        let on_request = does(cx.weak_entity(), conn.clone(), IntegrationMessage::Panel);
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
        let model = ResourceTable::new(
            conn.clone(),
            page,
            namespaces,
            Place::native(self.is_main()),
        );
        let on_request = does(cx.weak_entity(), conn.clone(), M::Panel);
        let table = cx.new(|cx| Part::new(model, on_request, cx));
        cx.new(|cx| ResourceList::new(conn, table, window, cx))
    }

    fn jump(&mut self, jump: Jump, cx: &mut Context<Self>) {
        self.arrive = Some(jump.to);
        self.send(W::ShowPage(jump.page), cx);
    }

    /// Opens a dialog about a Pod of this cluster.
    pub fn open_dialog(
        frame: &WeakEntity<Self>,
        conn: ClusterConn,
        dialog: PodDialog,
        cx: &mut App,
    ) {
        let own = frame.clone();
        Self::later_in_window(frame, cx, move |this, window, cx| {
            this.before_dialog.follow(true, window, cx);
            this.dialog = Some(pod_dialogs::open(conn, dialog, own, window, cx));
            cx.notify();
        });
    }

    pub fn close_dialog(frame: &WeakEntity<Self>, cx: &mut App) {
        Self::later_in_window(frame, cx, |this, window, cx| {
            this.dialog = None;
            this.before_dialog.follow(false, window, cx);
            cx.notify();
        });
    }

    /// Like [`Frame::later`], for work that needs the window.
    fn later_in_window(
        frame: &WeakEntity<Self>,
        cx: &mut App,
        work: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let frame = frame.clone();
        cx.defer(move |cx| {
            // The window can be gone by then.
            let Some(this) = frame.upgrade() else {
                return;
            };
            let own = this.read(cx).own;
            let _ = own.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| work(this, window, cx));
            });
        });
    }

    /// Tells the window something, which can be in the middle of telling a part
    /// of it something.
    pub fn later(
        frame: &WeakEntity<Self>,
        cx: &mut App,
        work: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let frame = frame.clone();
        // The window can be gone by then.
        cx.defer(move |cx| drop(frame.update(cx, work)));
    }

    pub fn send(&self, message: W, cx: &mut Context<Self>) {
        self.main.update(cx, |main, cx| main.send(message, cx));
    }

    /// What is there instead of a page while there is no connection.
    fn no_connection(&self, tab: Option<&Tab>, cx: &Context<Self>) -> AnyElement {
        let Some(tab) = tab else {
            return note(NO_CLUSTER.0, NO_CLUSTER.1, cx).into_any_element();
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

    /// The page on one side.
    fn content(&self, is_right: bool, cx: &Context<Self>) -> AnyElement {
        let tab = self.main.read(cx).model().tab();
        match (&self.open[usize::from(is_right)], tab) {
            (Some(open), _) => match &open.view {
                PageView::Table(list) => list.clone().into_any_element(),
                PageView::Overview(page) => page.clone().into_any_element(),
                PageView::Metrics(page) => page.clone().into_any_element(),
                PageView::Cost(page) => page.clone().into_any_element(),
                PageView::Integration(list) => list.clone().into_any_element(),
                PageView::Dashboard(page) => page.clone().into_any_element(),
                PageView::PortForwards(page) => page.clone().into_any_element(),
                PageView::Helm(page) => page.clone().into_any_element(),
            },
            (None, Some(tab)) if tab.connection().is_some() => {
                note(NO_PAGE.0, NO_PAGE.1, cx).into_any_element()
            }
            (None, tab) => self.no_connection(tab, cx),
        }
    }

    /// The tabs and the page of one side.
    fn side(&self, is_right: bool, cx: &Context<Self>) -> Stateful<Div> {
        let tab = self.main.read(cx).model().tab();
        let tab = tab.filter(|tab| tab.connection().is_some());
        let tab = tab.filter(|tab| !tab.tabs_on(is_right).is_empty());
        let tabs = tab.map(|tab| split::page_tabs(&self.main, tab, is_right, cx));
        let tabs = tabs.map(IntoElement::into_any_element);
        split::side(is_right, tabs, self.content(is_right, cx))
    }

    /// The pages, on one side or on both.
    fn pages(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let tab = self.main.read(cx).model().tab();
        let is_split = |tab: &&Tab| tab.split_page.is_some() && tab.connection().is_some();
        match tab.filter(is_split).cloned() {
            Some(tab) => {
                let sides = [self.side(false, cx), self.side(true, cx)];
                split::both(&self.main, &tab, sides, window, cx).into_any_element()
            }
            None => self.side(true, cx).size_full().into_any_element(),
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

/// Podscope ends with its last window, and with it a change to a cluster that is
/// not done yet. The window stays to tell how that went. It also stays once for a
/// copy to this PC, which the user may have forgotten.
pub fn may_close(window: &mut Window, cx: &mut App) -> bool {
    /// How long the user has to close it again.
    const AGAIN: Duration = Duration::from_secs(15);
    static WARNED: Mutex<Option<Instant>> = Mutex::new(None);

    let is_last = cx.windows().len() <= 1;
    let mut warned = WARNED.lock().unwrap();
    let why = if is_last && notice::is_running() {
        notice::BUSY
    } else if ends_copy(cx) && warned.is_none_or(|at| at.elapsed() > AGAIN) {
        *warned = Some(Instant::now());
        copy_files::ENDS_COPY
    } else {
        return true;
    };
    window.push_notification(Notification::warning(why), cx);
    false
}

/// Whether the end of this window would end a copy to this PC.
fn ends_copy(cx: &App) -> bool {
    cx.windows().len() <= 1 && copy_files::is_copying_here()
}

/// Does what the tables ask for, and tells them what went wrong.
fn does<T: Model<Request = PanelRequest>>(
    frame: WeakEntity<Frame>,
    conn: ClusterConn,
    message: fn(PanelMessage) -> T::Message,
) -> impl Fn(&mut Part<T>, PanelRequest, &mut Context<Part<T>>) {
    move |table, request, cx| {
        if let Err(text) = run(&frame, &conn, request, cx) {
            table.send(message(PanelMessage::Status(Some((false, text)))), cx);
        }
    }
}

/// Does what the table asks for. An error is for its status.
fn run(
    frame: &WeakEntity<Frame>,
    conn: &ClusterConn,
    request: PanelRequest,
    cx: &mut App,
) -> Result<(), String> {
    match request {
        PanelRequest::Jump(jump) => {
            Frame::later(frame, cx, move |frame, cx| frame.jump(jump, cx));
        }
        PanelRequest::PickNamespaces(names) => Frame::later(frame, cx, move |frame, cx| {
            frame.send(W::PickNamespaces(names), cx);
        }),
        PanelRequest::AskAi(seed) => Frame::later(frame, cx, move |frame, cx| {
            frame.send(W::AskAbout(seed), cx);
        }),
        PanelRequest::OpenDock(request) => Frame::later(frame, cx, |frame, cx| {
            frame.send(W::OpenDock(request), cx);
        }),
        PanelRequest::Copy(text) => copy(text, false)?,
        PanelRequest::OpenUrl(url) => cx.open_url(&url),
        PanelRequest::OpenDialog(dialog) => Frame::open_dialog(frame, conn.clone(), dialog, cx),
        // The table takes these itself.
        PanelRequest::Refresh => {}
    }
    Ok(())
}

impl Render for Frame {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let pages = self.pages(window, cx);
        let ask_ai = self
            .around
            .as_ref()
            .and_then(|around| around.ask_ai.as_ref());
        let beside = ask_ai.and_then(|panel| panel.read(cx).beside(window, cx));
        let window = column()
            .relative()
            .size_full()
            .capture_any_mouse_down(|_, _, _| note_press())
            .line_height(relative(1.4))
            .bg(rgba(p.bg_primary))
            .text_color(rgba(p.text_primary));
        let pages = div().flex_1().min_h_0().child(pages);
        let dialog = self.dialog.clone();
        let Some(around) = &self.around else {
            let header = self.owner.as_ref();
            let header = header.map(|owner| separate::header(&self.main, owner, cx));
            return window.children(header).child(pages).children(dialog);
        };
        window
            .child(around.title_bar.clone())
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(around.sidebar.clone())
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .when_some(beside, |this, width| this.pr(width))
                            .child(pages)
                            .child(around.dock.clone()),
                    )
                    // Lies above the page if there is no room beside it.
                    .children(around.ask_ai.clone()),
            )
            .child(around.status_bar.clone())
            .children(dialog)
            .child(around.overlays.clone())
    }
}
