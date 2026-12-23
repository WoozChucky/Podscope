//! Root component: owns application state (kubeconfig, cluster tabs, active
//! tab) and composes the shell. Each open cluster is a tab with its own
//! connection, namespace scope and current page.

use dioxus::prelude::*;
use std::sync::{Mutex, OnceLock};

use crate::ai;
use crate::discovery::NavEntry;
use crate::eso::EsoView;
use crate::flux::FluxView;
use crate::k8s::{self, ClusterConn, ContextInfo};
use crate::rows;
use crate::settings::{self, BackgroundPrompt, ClusterPref, Theme};
use crate::ui::ai_chat::{AiChatDrawer, BackgroundPromptModal};
use crate::ui::cluster_manager::{
    ClusterSettingsDialog, IconColorDialog, PasteKubeconfigDialog, RemoveClusterDialog,
    RemoveTarget,
};
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx, ContextMenu, MenuItem, MenuState};
use crate::ui::cost_page::CostMonitoringPage;
use crate::ui::dock::{
    DockMenuAction, DockMinimizedBar, DockPanel, DockRequest, DockTab, DockTabKind,
};
use crate::ui::eso_pages::{EsoDashboardPage, EsoListPage};
use crate::ui::flux_pages::{FluxDashboardPage, FluxListPage};
use crate::ui::helm_releases::HelmReleasesPage;
use crate::ui::links;
use crate::ui::loading::LoadingIndicator;
use crate::ui::metrics_page::MetricsPage;
use crate::ui::notice::Notices;
use crate::ui::object_menu::{Jump, JumpSlot, NamespacePicker};
use crate::ui::overview::OverviewPage;
use crate::ui::palette::{self, CommandPalette};
use crate::ui::placeholder::PlaceholderPage;
use crate::ui::port_forwards::PortForwardsPage;
use crate::ui::resource_list::ResourceListPage;
use crate::ui::shell::{
    use_window_title, CaptionBar, CaptionSpace, HotbarCommand, Sidebar, StatusBar, TabView, TopBar,
};

/// App stylesheet, embedded so plain `cargo run` works without a dev server.
pub const STYLE: &str = include_str!("../assets/main.css");

/// Navigator pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page {
    Overview,
    Pods,
    Deployments,
    StatefulSets,
    DaemonSets,
    ReplicaSets,
    Jobs,
    CronJobs,
    HPAs,
    ConfigMaps,
    Secrets,
    Services,
    Ingresses,
    PersistentVolumes,
    PersistentVolumeClaims,
    Nodes,
    Events,
    Metrics,
    CostMonitoring,
    HelmReleases,
    PortForwards,
    /// One page of the Flux section (dashboard or a single CRD kind).
    Flux(FluxView),
    /// One page of the External Secrets subgroup (dashboard or a kind
    /// list), shown when the cluster has the ESO CRDs.
    ExternalSecrets(EsoView),
    /// A discovery-driven page: the id of a [`crate::discovery::NavEntry`]
    /// (`group/version/Kind`, core group without the group part). Covers
    /// every listable kind without a dedicated page, CRDs included.
    Generic(String),
}

impl Page {
    /// Resource services reject desktop-only pages rather than guessing a kind.
    pub fn resource_kind(&self) -> Option<podscope_kube::ResourceKind> {
        use podscope_kube::ResourceKind as R;
        Some(match self {
            Self::Pods => R::Pods,
            Self::Deployments => R::Deployments,
            Self::StatefulSets => R::StatefulSets,
            Self::DaemonSets => R::DaemonSets,
            Self::ReplicaSets => R::ReplicaSets,
            Self::Jobs => R::Jobs,
            Self::CronJobs => R::CronJobs,
            Self::HPAs => R::HPAs,
            Self::ConfigMaps => R::ConfigMaps,
            Self::Secrets => R::Secrets,
            Self::Services => R::Services,
            Self::Ingresses => R::Ingresses,
            Self::PersistentVolumes => R::PersistentVolumes,
            Self::PersistentVolumeClaims => R::PersistentVolumeClaims,
            Self::Nodes => R::Nodes,
            Self::Events => R::Events,
            Self::Generic(id) => R::Generic(id.clone()),
            _ => return None,
        })
    }

    pub fn title(&self) -> String {
        use Page::*;
        let static_title: &'static str = match self {
            Overview => "Overview",
            Pods => "Pods",
            Deployments => "Deployments",
            StatefulSets => "StatefulSets",
            DaemonSets => "DaemonSets",
            ReplicaSets => "ReplicaSets",
            Jobs => "Jobs",
            CronJobs => "CronJobs",
            HPAs => "HPAs",
            ConfigMaps => "ConfigMaps",
            Secrets => "Secrets",
            Services => "Services",
            Ingresses => "Ingresses",
            PersistentVolumes => "PersistentVolumes",
            PersistentVolumeClaims => "PersistentVolumeClaims",
            Nodes => "Nodes",
            Events => "Events",
            Metrics => "Metrics",
            CostMonitoring => "Cost Monitoring",
            HelmReleases => "Helm Releases",
            PortForwards => "Port Forwards",
            Flux(v) => v.title(),
            ExternalSecrets(v) => v.title(),
            // Generic IDs include the kind, independently of any cluster cache.
            Generic(id) => {
                return crate::discovery::plural(&crate::discovery::parse_gvk(id).2);
            }
        };
        static_title.to_string()
    }
}

impl From<podscope_kube::ResourceKind> for Page {
    fn from(kind: podscope_kube::ResourceKind) -> Self {
        use podscope_kube::ResourceKind as R;
        match kind {
            R::Pods => Self::Pods,
            R::Deployments => Self::Deployments,
            R::StatefulSets => Self::StatefulSets,
            R::DaemonSets => Self::DaemonSets,
            R::ReplicaSets => Self::ReplicaSets,
            R::Jobs => Self::Jobs,
            R::CronJobs => Self::CronJobs,
            R::HPAs => Self::HPAs,
            R::ConfigMaps => Self::ConfigMaps,
            R::Secrets => Self::Secrets,
            R::Services => Self::Services,
            R::Ingresses => Self::Ingresses,
            R::PersistentVolumes => Self::PersistentVolumes,
            R::PersistentVolumeClaims => Self::PersistentVolumeClaims,
            R::Nodes => Self::Nodes,
            R::Events => Self::Events,
            R::Generic(id) => Self::Generic(id),
        }
    }
}

fn choose_active_cluster(
    saved: Option<String>,
    current: Option<String>,
    contexts: &[ContextInfo],
) -> Option<String> {
    saved
        .filter(|name| contexts.iter().any(|context| &context.name == name))
        .or_else(|| current.filter(|name| contexts.iter().any(|context| &context.name == name)))
        .or_else(|| contexts.first().map(|context| context.name.clone()))
}

fn dock_tabs_to_close(
    visible: &[DockTab],
    active_id: Option<u64>,
    action: DockMenuAction,
) -> Vec<u64> {
    let position = active_id.and_then(|id| visible.iter().position(|tab| tab.id == id));
    match action {
        DockMenuAction::CloseAll => visible.iter().map(|tab| tab.id).collect(),
        DockMenuAction::Close => position
            .map(|index| vec![visible[index].id])
            .unwrap_or_default(),
        DockMenuAction::CloseAllOthers => position
            .map(|index| {
                visible
                    .iter()
                    .filter(|tab| tab.id != visible[index].id)
                    .map(|tab| tab.id)
                    .collect()
            })
            .unwrap_or_default(),
        DockMenuAction::CloseLeft => position
            .map(|index| visible.iter().take(index).map(|tab| tab.id).collect())
            .unwrap_or_default(),
        DockMenuAction::CloseRight => position
            .map(|index| visible.iter().skip(index + 1).map(|tab| tab.id).collect())
            .unwrap_or_default(),
    }
}

/// Connection state of one cluster tab.
#[derive(Clone, PartialEq)]
pub enum ConnState {
    Disconnected,
    Connecting,
    Connected { conn: crate::k8s::ClusterConn },
    Failed(String),
}

/// State for resizing a split-view pane.
#[derive(Clone, Debug, PartialEq)]
struct SplitResizeDrag {
    tab_id: u64,
    left: f64,
    width: f64,
}

#[derive(Clone, PartialEq)]
struct DetachedPageGroup {
    pages: Vec<Page>,
    active: Page,
}

#[derive(Clone, PartialEq)]
struct DetachedViewState {
    right: DetachedPageGroup,
    left: Option<DetachedPageGroup>,
    split_ratio: f64,
    split_active_right: bool,
}

fn normalize_detached_group(mut group: DetachedPageGroup) -> DetachedPageGroup {
    if !group.pages.is_empty() && !group.pages.contains(&group.active) {
        group.pages.push(group.active.clone());
    }
    group
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewCloseAction {
    All,
    Others,
    Left,
    Right,
}

/// Apply a bulk action to the right-clicked tab's group. An empty group is
/// allowed; navigating to a page opens a new tab in it.
fn close_view_tabs(
    pages: &mut Vec<Page>,
    active: &mut Page,
    anchor: &Page,
    action: ViewCloseAction,
) {
    let Some(index) = pages.iter().position(|page| page == anchor) else {
        return;
    };
    match action {
        ViewCloseAction::All => pages.clear(),
        ViewCloseAction::Others => pages.retain(|page| page == anchor),
        ViewCloseAction::Left => {
            pages.drain(..index);
        }
        ViewCloseAction::Right => pages.truncate(index + 1),
    }
    if !pages.is_empty() {
        *active = anchor.clone();
    }
}

/// Closes one tab. The next one takes its place, or else the one before.
fn close_view_tab(pages: &mut Vec<Page>, active: &mut Page, page: &Page) {
    let Some(index) = pages.iter().position(|candidate| candidate == page) else {
        return;
    };
    pages.remove(index);
    if active == page {
        if let Some(next) = pages.get(index).or(pages.last()) {
            *active = next.clone();
        }
    }
}

/// Ends the split of a separate window when one side has no tabs left.
fn drop_empty_group(right: &mut DetachedPageGroup, left: &mut Option<DetachedPageGroup>) {
    if right.pages.is_empty() {
        if let Some(left) = left.take() {
            *right = left;
        }
    } else if left.as_ref().is_some_and(|left| left.pages.is_empty()) {
        *left = None;
    }
}

/// One open cluster tab: a kubeconfig context with its own connection and
/// navigation state. Tabs persist until closed.
#[derive(Clone)]
pub struct Tab {
    pub id: u64,
    pub context: String,
    pub conn: ConnState,
    /// Namespace list for the status-bar selector (filled once connected).
    pub namespaces: Vec<String>,
    /// Selected namespaces for the status-bar multi-select; empty = all.
    pub ns_filter: Vec<String>,
    /// The active page in the right/main view group.
    pub page: Page,
    /// Open view tabs in the right/main group (the current page is in this list).
    pub view_tabs: Vec<Page>,
    /// Left pane page when the main view is split.
    pub split_page: Option<Page>,
    /// Open view tabs in the left split group.
    pub split_tabs: Option<Vec<Page>>,
    /// Relative width of the left pane (clamped to 20–80%).
    pub split_ratio: f64,
    /// Whether the right pane currently owns keyboard/navigation focus.
    pub split_active_right: bool,
    /// Last right-pane page, used to seed the left pane when splitting.
    pub previous_page: Option<Page>,
    /// Page titles visited in this tab, oldest first, consecutive repeats
    /// deduped. Feeds the Ask AI "navigation history" context block.
    pub nav_history: Vec<String>,
    /// Discovery-driven navigator entries for this cluster (filled once
    /// connected; feeds the sidebar's generic sections and the palette).
    pub discovery: Vec<NavEntry>,
    /// True once the discovery fetch has finished (successfully or not), so
    /// the sidebar's "Discovering…" placeholder stops showing.
    pub discovery_done: bool,
}

impl Tab {
    pub fn active_page(&self) -> &Page {
        match &self.split_page {
            Some(page) if !self.split_active_right => page,
            _ => &self.page,
        }
    }

    /// The page to see in the active pane, if any is open.
    fn open_page(&self) -> Option<&Page> {
        let page = self.active_page();
        let tabs = match &self.split_tabs {
            Some(tabs) if !self.split_active_right => tabs,
            _ => &self.view_tabs,
        };
        tabs.contains(page).then_some(page)
    }

    /// Ends the split when one of its sides has no tabs left.
    fn drop_empty_pane(&mut self) {
        let Some(left_tabs) = &self.split_tabs else {
            return;
        };
        if self.view_tabs.is_empty() {
            self.view_tabs = left_tabs.clone();
            if let Some(page) = self.split_page.take() {
                self.page = page;
            }
        } else if !left_tabs.is_empty() {
            return;
        }
        self.split_page = None;
        self.split_tabs = None;
        self.split_active_right = true;
    }

    fn set_active_page(&mut self, page: Page) {
        if self.split_page.is_some() && !self.split_active_right {
            let tabs = self.split_tabs.get_or_insert_with(Vec::new);
            if !tabs.contains(&page) {
                tabs.push(page.clone());
            }
            self.split_page = Some(page);
        } else {
            let previous = self
                .view_tabs
                .contains(&self.page)
                .then(|| self.page.clone());
            if !self.view_tabs.contains(&page) {
                self.view_tabs.push(page.clone());
            }
            self.previous_page = previous;
            self.page = page;
        }
    }

    fn toggle_split(&mut self) {
        if let Some(left_page) = self.split_page.take() {
            let left_tabs = self
                .split_tabs
                .take()
                .unwrap_or_else(|| vec![left_page.clone()]);
            if !self.split_active_right && !left_tabs.is_empty() {
                self.page = left_page;
            }
            for page in left_tabs {
                if !self.view_tabs.contains(&page) {
                    self.view_tabs.push(page);
                }
            }
            if !self.view_tabs.is_empty() && !self.view_tabs.contains(&self.page) {
                self.page = self.view_tabs[0].clone();
            }
            self.split_active_right = true;
        } else {
            if self.view_tabs.is_empty() {
                return;
            }
            let current = self.page.clone();
            let mut left_tabs: Vec<Page> = self
                .view_tabs
                .iter()
                .filter(|page| **page != current)
                .cloned()
                .collect();
            if left_tabs.is_empty() {
                left_tabs.push(self.previous_page.clone().unwrap_or(Page::Overview));
            }
            self.view_tabs.retain(|page| *page == current);
            if self.view_tabs.is_empty() {
                self.view_tabs.push(current.clone());
            }
            self.split_page = left_tabs.last().cloned();
            self.split_tabs = Some(left_tabs);
            self.split_active_right = true;
        }
    }

    fn activate_view_page(&mut self, right: bool, page: Page) {
        if self.split_page.is_some() {
            self.split_active_right = right;
        }
        self.set_active_page(page);
    }

    fn detached_views(&self) -> DetachedViewState {
        let left = self.split_page.as_ref().map(|active| {
            normalize_detached_group(DetachedPageGroup {
                pages: self
                    .split_tabs
                    .clone()
                    .unwrap_or_else(|| vec![active.clone()]),
                active: active.clone(),
            })
        });
        DetachedViewState {
            right: normalize_detached_group(DetachedPageGroup {
                pages: self.view_tabs.clone(),
                active: self.page.clone(),
            }),
            left,
            split_ratio: self.split_ratio,
            split_active_right: self.split_active_right,
        }
    }

    fn detach_view_groups(&mut self) {
        self.page = Page::Overview;
        self.view_tabs = vec![Page::Overview];
        if self.split_page.is_some() {
            self.split_page = Some(Page::Overview);
            self.split_tabs = Some(vec![Page::Overview]);
        }
    }

    fn restore_view_groups(&mut self, state: DetachedViewState) {
        let right = normalize_detached_group(state.right);
        self.page = right.active;
        self.view_tabs = right.pages;
        self.split_page = state.left.as_ref().map(|left| left.active.clone());
        self.split_tabs = state.left.map(|left| normalize_detached_group(left).pages);
        self.split_ratio = state.split_ratio.clamp(0.2, 0.8);
        self.split_active_right = state.split_active_right || self.split_page.is_none();
    }

    fn close_view_page(&mut self, right: bool, page: &Page) {
        let (tabs, active) = if right {
            (&mut self.view_tabs, &mut self.page)
        } else if let (Some(tabs), Some(active)) = (&mut self.split_tabs, &mut self.split_page) {
            (tabs, active)
        } else {
            return;
        };
        close_view_tab(tabs, active, page);
        self.drop_empty_pane();
    }

    fn move_view_page(&mut self, page: &Page, source_right: bool, target_right: bool) {
        if source_right == target_right {
            let tabs = if target_right {
                &mut self.view_tabs
            } else if let Some(tabs) = self.split_tabs.as_mut() {
                tabs
            } else {
                return;
            };
            if let Some(index) = tabs.iter().position(|candidate| candidate == page) {
                let item = tabs.remove(index);
                tabs.push(item);
            }
            return;
        }
        if source_right {
            if self.view_tabs.len() <= 1 {
                return;
            }
            let Some(index) = self
                .view_tabs
                .iter()
                .position(|candidate| candidate == page)
            else {
                return;
            };
            self.view_tabs.remove(index);
            if &self.page == page {
                self.page = self.view_tabs[index.min(self.view_tabs.len() - 1)].clone();
            }
            let tabs = self.split_tabs.get_or_insert_with(Vec::new);
            if !tabs.contains(page) {
                tabs.push(page.clone());
            }
            self.split_page = Some(page.clone());
            self.split_active_right = false;
        } else {
            let Some(tabs) = self.split_tabs.as_mut() else {
                return;
            };
            if tabs.len() <= 1 {
                return;
            }
            let Some(index) = tabs.iter().position(|candidate| candidate == page) else {
                return;
            };
            tabs.remove(index);
            if self.split_page.as_ref() == Some(page) {
                self.split_page = Some(tabs[index.min(tabs.len() - 1)].clone());
            }
            if !self.view_tabs.contains(page) {
                self.view_tabs.push(page.clone());
            }
            self.page = page.clone();
            self.split_active_right = true;
        }
    }
}

#[derive(Clone)]
struct RestoreViewRequest {
    tab_id: u64,
    context: String,
    conn: Option<ClusterConn>,
    namespaces: Vec<String>,
    ns_filter: Vec<String>,
    discovery: Vec<NavEntry>,
    views: DetachedViewState,
}

fn restore_view_request(tabs: &mut Vec<Tab>, request: RestoreViewRequest) -> usize {
    if let Some(index) = tabs.iter().position(|tab| tab.id == request.tab_id) {
        tabs[index].restore_view_groups(request.views);
        return index;
    }

    let id = next_tab_id();
    let views = request.views;
    let right = normalize_detached_group(views.right);
    let left = views.left.map(normalize_detached_group);
    let has_left = left.is_some();
    tabs.push(Tab {
        id,
        context: request.context,
        conn: request
            .conn
            .map_or(ConnState::Disconnected, |conn| ConnState::Connected {
                conn,
            }),
        namespaces: request.namespaces,
        ns_filter: request.ns_filter,
        page: right.active.clone(),
        view_tabs: right.pages,
        split_page: left.as_ref().map(|left| left.active.clone()),
        split_tabs: left.map(|left| left.pages),
        split_ratio: views.split_ratio.clamp(0.2, 0.8),
        split_active_right: views.split_active_right || !has_left,
        previous_page: None,
        nav_history: vec![right.active.title()],
        discovery: request.discovery,
        discovery_done: true,
    });
    tabs.len() - 1
}

static RESTORE_VIEW_QUEUE: OnceLock<Mutex<Vec<RestoreViewRequest>>> = OnceLock::new();

fn queue_restore_view(request: RestoreViewRequest) {
    if let Ok(mut queue) = RESTORE_VIEW_QUEUE.get_or_init(Default::default).lock() {
        queue.push(request);
    }
}

fn take_restore_view_requests() -> Vec<RestoreViewRequest> {
    RESTORE_VIEW_QUEUE
        .get_or_init(Default::default)
        .lock()
        .map(|mut queue| std::mem::take(&mut *queue))
        .unwrap_or_default()
}

/// A resource attached to an Ask AI question (from a seeded command or the
/// drawer's chip).
#[derive(Clone, PartialEq, Debug)]
pub struct AskResource {
    pub kind: String,
    pub name: String,
    pub namespace: Option<String>,
}

/// An Ask AI request as produced by an entry point (before the drawer id is
/// assigned). `instruction` is the command's multi-bullet directive, sent
/// to the model as a system message right after the user message.
#[derive(Clone, PartialEq, Debug)]
pub struct AskSeed {
    pub message: String,
    pub instruction: Option<String>,
    pub resource: Option<AskResource>,
}

/// A seed plus the id the drawer uses to tell repeated requests apart (so
/// re-running the same command re-seeds the input).
#[derive(Clone, PartialEq, Debug)]
pub struct AskAiRequest {
    pub id: u64,
    pub message: String,
    pub instruction: Option<String>,
    pub resource: Option<AskResource>,
}

/// An id for a new cluster tab. Ids are never used twice: work started for a
/// closed tab must not reach another one, which may show another cluster.
fn next_tab_id() -> u64 {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

/// Spawn (or re-spawn) a connect task for a tab, updating it by id.
fn spawn_connect(context: Option<ContextInfo>, tabs: Signal<Vec<Tab>>, id: u64) {
    spawn(async move {
        let mut tabs = tabs;
        let Some(context) = context else {
            let missing = "The context is no longer in the kubeconfig".to_string();
            set_tab_conn(&tabs, id, ConnState::Failed(missing));
            return;
        };
        set_tab_conn(&tabs, id, ConnState::Connecting);
        match k8s::connect(&context).await {
            Ok(c) => {
                set_tab_conn(&tabs, id, ConnState::Connected { conn: c.clone() });
                // Namespace list feeds the status-bar selector.
                if let Ok(list) = rows::list_namespaces(&c.client).await {
                    if let Some(t) = tabs.write().iter_mut().find(|t| t.id == id) {
                        t.namespaces = list;
                    }
                }
                // Discovery-driven pages: every listable kind (CRDs
                // included) becomes a navigator entry. Failures are silent
                // — the static navigation keeps working without them.
                let disc_client = c.clone();
                spawn(async move {
                    let result = crate::discovery::fetch_for_connection(
                        &disc_client.client,
                        &disc_client.discovery,
                    )
                    .await;
                    if let Some(t) = tabs.write().iter_mut().find(|t| t.id == id) {
                        if !matches!(&t.conn, ConnState::Connected { conn } if conn == &disc_client)
                        {
                            return;
                        }
                        if let Ok(entries) = result {
                            t.discovery = entries;
                        }
                        t.discovery_done = true;
                    }
                });
            }
            Err(e) => set_tab_conn(&tabs, id, ConnState::Failed(format!("{e:#}"))),
        }
    });
}

/// Set the connection state of the tab with the given id (if still open).
fn set_tab_conn(tabs: &Signal<Vec<Tab>>, id: u64, state: ConnState) {
    let mut tabs = *tabs;
    let mut ts = tabs.write();
    if let Some(t) = ts.iter_mut().find(|t| t.id == id) {
        t.conn = state;
    }
}

/// Re-read the kubeconfig (system + registered additional files) into the
/// app state after an add/remove; tabs whose context disappeared are closed
/// and the front tab follows its context.
fn reload_contexts(
    mut contexts: Signal<Vec<ContextInfo>>,
    mut tabs: Signal<Vec<Tab>>,
    mut active: Signal<usize>,
    mut problems: Signal<Vec<k8s::Problem>>,
) {
    let found = k8s::load_contexts();
    problems.set(found.problems);
    let ctxs = found.list;
    contexts.set(ctxs.clone());
    // Keep the front tab on the same context when it survived.
    let act_ctx = tabs.read().get(active()).map(|t| t.context.clone());
    let mut ts = tabs.write();
    // A context of the same name can now be another cluster.
    ts.retain(|t| {
        ctxs.iter().any(|c| {
            c.name == t.context
                && match &t.conn {
                    ConnState::Connected { conn } => {
                        conn.context.source == c.source && conn.context.server == c.server
                    }
                    _ => true,
                }
        })
    });
    match act_ctx {
        Some(ac) => {
            if let Some(pos) = ts.iter().position(|t| t.context == ac) {
                active.set(pos);
            } else if ts.is_empty() {
                active.set(0);
            } else {
                active.set(active().min(ts.len() - 1));
            }
        }
        None => active.set(0),
    }
}

/// Update one cluster's display preference (display name / icon color).
/// Clears the persisted entry entirely when both fields end up empty.
fn apply_pref(
    mut prefs: Signal<std::collections::HashMap<String, ClusterPref>>,
    name: String,
    f: impl FnOnce(&mut ClusterPref),
) {
    let mut pref = prefs.read().get(&name).cloned().unwrap_or_default();
    f(&mut pref);
    if pref.display_name.is_none() && pref.color.is_none() {
        prefs.write().remove(&name);
        settings::remove_cluster_pref(&name);
    } else {
        prefs.write().insert(name.clone(), pref.clone());
        settings::save_cluster_pref(&name, pref);
    }
}

/// Placeholder shown for non-connected states on resource pages.
fn conn_placeholder(page: &Page, conn: &ConnState) -> Element {
    if matches!(conn, ConnState::Connecting) {
        let title = page.title();
        return rsx! {
            div { class: "page",
                div { class: "page-toolbar", h2 { "{title}" } }
                div { class: "page-body",
                    LoadingIndicator { message: "Connecting to cluster…".to_string() }
                }
            }
        };
    }
    let (title, hint) = match conn {
        ConnState::Connecting => (page.title(), "Connecting to cluster…".to_string()),
        ConnState::Failed(e) => (
            page.title(),
            format!("{e}. Select the cluster in the sidebar to try again."),
        ),
        ConnState::Disconnected => (
            page.title(),
            "No cluster connected — select one in the navigator.".to_string(),
        ),
        ConnState::Connected { .. } => (page.title(), String::new()),
    };
    rsx! {
        PlaceholderPage {
            title,
            hint,
        }
    }
}

/// Limits a crash to the part of the window it happened in. Without it the
/// whole window would be replaced, with the navigation and all open tabs.
#[component]
pub fn CrashGuard(children: Element) -> Element {
    rsx! {
        ErrorBoundary {
            handle_error: |errors: ErrorContext| rsx! {
                div { class: "page-placeholder",
                    div { "This part of Podscope stopped working" }
                    if let Some(error) = errors.error() {
                        div { class: "dim", "{error}" }
                    }
                    button {
                        class: "btn",
                        onclick: move |_| errors.clear_errors(),
                        "Open it again"
                    }
                }
            },
            {children}
        }
    }
}

/// Dioxus only applies keys when diffing a keyed list. A key on a lone static
/// child does not remount it when the page changes, so put the active page in
/// a one-item keyed list to discard its hooks, tasks and selection together.
#[component]
fn PageIdentityBoundary(pane_key: String, page: Page, children: Element) -> Element {
    let identity = format!("{pane_key}-{page:?}");
    rsx! {
        for key in [identity] {
            div {
                key: "{key}",
                class: "page-identity-boundary",
                CrashGuard { {children.clone()} }
            }
        }
    }
}

#[component]
fn ClusterPageView(
    pane_key: String,
    context: String,
    conn: ClusterConn,
    page: Page,
    ns_filter: Vec<String>,
    on_navigate: EventHandler<Page>,
    on_ask_ai: EventHandler<AskSeed>,
    on_open_dock: EventHandler<DockRequest>,
) -> Element {
    let page_key = format!("{pane_key}-{}", page.title());
    let identity = page.clone();
    // The slot is filled before the page opens, which then takes the jump.
    let JumpSlot(mut jumps) = use_context::<JumpSlot>();
    let jump_key = pane_key.clone();
    let on_jump = use_callback(move |jump: Jump| {
        let page = jump.page.clone();
        jumps.set(Some((jump_key.clone(), jump)));
        on_navigate.call(page);
    });
    let content = match page {
        Page::Overview => rsx! {
            OverviewPage {
                key: "{page_key}",
                conn: ConnState::Connected { conn },
                context: Some(context),
                on_navigate,
                on_jump,
            }
        },
        Page::PortForwards => rsx! {
            PortForwardsPage {
                key: "{page_key}",
                conn,
                ns_filter,
            }
        },
        Page::Metrics => rsx! {
            MetricsPage {
                key: "{page_key}",
                conn,
                ns_filter,
            }
        },
        Page::CostMonitoring => rsx! {
            CostMonitoringPage {
                key: "{page_key}",
                conn,
            }
        },
        Page::HelmReleases => rsx! {
            HelmReleasesPage {
                key: "{page_key}",
                conn,
                ns_filter,
                on_jump,
            }
        },
        Page::Flux(view) => match view {
            FluxView::Dashboard => rsx! {
                FluxDashboardPage {
                    key: "{page_key}",
                    conn,
                    on_navigate: move |view| on_navigate.call(Page::Flux(view)),
                }
            },
            other => rsx! {
                FluxListPage {
                    key: "{page_key}",
                    conn,
                    view: other,
                    pane_key: pane_key.clone(),
                    ns_filter,
                    on_jump,
                    on_ask_ai,
                    on_open_dock,
                }
            },
        },
        Page::ExternalSecrets(view) => match view {
            EsoView::Dashboard => rsx! {
                EsoDashboardPage {
                    key: "{page_key}",
                    conn,
                    on_navigate: move |view| on_navigate.call(Page::ExternalSecrets(view)),
                }
            },
            other => rsx! {
                EsoListPage {
                    key: "{page_key}",
                    conn,
                    view: other,
                    pane_key: pane_key.clone(),
                    ns_filter,
                    on_jump,
                    on_ask_ai,
                    on_open_dock,
                }
            },
        },
        other => rsx! {
            ResourceListPage {
                key: "{page_key}",
                conn,
                page: other,
                pane_key: pane_key.clone(),
                ns_filter,
                on_jump,
                on_ask_ai,
                on_open_dock,
            }
        },
    };
    rsx! {
        PageIdentityBoundary { pane_key, page: identity, {content} }
    }
}

/// Let the mouse wheel scroll the strips of tabs that have one row and no
/// scrollbar. Once per window.
fn use_tab_strip_wheel() {
    use_hook(|| {
        document::eval(
            "document.addEventListener('wheel', e => {
                const strip = e.target.closest?.('.dock-tabstrip, .tab-strip');
                if (!strip || e.deltaX || strip.scrollWidth <= strip.clientWidth) return;
                e.preventDefault();
                strip.scrollLeft += e.deltaY;
            }, { passive: false });",
        );
    });
}

#[component]
fn ViewTabStrip(
    tabs: Vec<Page>,
    active_page: Page,
    pane_right: bool,
    dragged: Signal<Option<(bool, Page)>>,
    on_select: EventHandler<(bool, Page)>,
    on_close: EventHandler<(bool, Page)>,
    on_bulk_close: EventHandler<(bool, Page, ViewCloseAction)>,
    on_move: EventHandler<(bool, bool, Page)>,
) -> Element {
    let menu = use_menu_ctx();
    rsx! {
        div {
            class: "main-view-tabstrip",
            ondragover: move |ev: DragEvent| {
                if dragged.read().is_some() {
                    ev.prevent_default();
                }
            },
            ondrop: move |ev: DragEvent| {
                ev.prevent_default();
                if let Some((source_right, page)) = dragged.read().clone() {
                    on_move.call((source_right, pane_right, page));
                }
                dragged.set(None);
            },
            for (index, page) in tabs.clone().into_iter().enumerate() {
                {
                    let title = page.title();
                    let key = format!("{page:?}-{pane_right}");
                    let active = page == active_page;
                    let drag_page = page.clone();
                    let tab_page = page.clone();
                    let close_page = page.clone();
                    let menu_page = page.clone();
                    let tab_title = title.clone();
                    let count = tabs.len();
                    let oncontextmenu = move |ev: MouseEvent| {
                        on_select.call((pane_right, menu_page.clone()));
                        let item = |label, action| {
                            let anchor = menu_page.clone();
                            MenuItem::action(label, Callback::new(move |()| on_bulk_close.call((pane_right, anchor.clone(), action))))
                        };
                        let mut items = vec![item("Close All Tabs", ViewCloseAction::All)];
                        if count > 1 { items.push(item("Close Other Tabs", ViewCloseAction::Others)); }
                        if index > 0 { items.push(item("Close Tabs to the Left", ViewCloseAction::Left)); }
                        if index + 1 < count { items.push(item("Close Tabs to the Right", ViewCloseAction::Right)); }
                        ctx_menu_event(ev, menu, items);
                    };
                    rsx! {
                        div {
                            key: "{key}",
                            class: if active { "main-view-tab active" } else { "main-view-tab" },
                            draggable: true,
                            title: "{title} · Right-click for tab actions",
                            onclick: move |_| on_select.call((pane_right, tab_page.clone())),
                            oncontextmenu,
                            ondragstart: {
                                let mut dragged = dragged;
                                move |_: DragEvent| dragged.set(Some((pane_right, drag_page.clone())))
                            },
                            ondragend: {
                                let mut dragged = dragged;
                                move |_| dragged.set(None)
                            },
                            ondragover: move |ev: DragEvent| {
                                if dragged.read().is_some() {
                                    ev.prevent_default();
                                }
                            },
                            ondrop: move |ev: DragEvent| {
                                ev.prevent_default();
                                ev.stop_propagation();
                                if let Some((source_right, page)) = dragged.read().clone() {
                                    on_move.call((source_right, pane_right, page));
                                }
                                dragged.set(None);
                            },
                            span { class: "main-view-tab-title", "{tab_title}" }
                            button {
                                class: "main-view-tab-close",
                                title: "Close view tab",
                                onclick: move |ev: MouseEvent| {
                                    ev.stop_propagation();
                                    on_close.call((pane_right, close_page.clone()));
                                },
                                "✕"
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn DetachedPageWindow(
    context: String,
    source_tab_id: u64,
    conn: ClusterConn,
    views: DetachedViewState,
    namespaces: Vec<String>,
    ns_filter: Vec<String>,
    discovery: Vec<NavEntry>,
) -> Element {
    use_context_provider(|| crate::ui::resource_list::SeparateWindow);
    let mut right_pages = use_signal(|| views.right.pages.clone());
    let mut current_right = use_signal(|| views.right.active.clone());
    let mut left_pages = use_signal(|| views.left.as_ref().map(|group| group.pages.clone()));
    let mut current_left = use_signal(|| views.left.as_ref().map(|group| group.active.clone()));
    let mut split_active = use_signal(|| views.split_active_right);
    let menu = MenuState::new();
    let _menu = use_context_provider(move || menu);
    use_tab_strip_wheel();
    let jumps = use_signal(|| None);
    use_context_provider(move || JumpSlot(jumps));
    let window = dioxus::desktop::use_window();
    let theme = settings::load_theme();
    let theme_attr = match theme {
        Theme::Dark => "dark",
        Theme::Light => "light",
    };

    let mut navigate_right_pages = right_pages;
    let mut navigate_right_current = current_right;
    let navigate_right = move |page: Page| {
        let mut pages = navigate_right_pages.read().clone();
        if !pages.contains(&page) {
            pages.push(page.clone());
            navigate_right_pages.set(pages);
        }
        navigate_right_current.set(page);
    };
    let mut navigate_left_pages = left_pages;
    let mut navigate_left_current = current_left;
    let navigate_left = move |page: Page| {
        let mut pages = navigate_left_pages.read().clone().unwrap_or_default();
        if !pages.contains(&page) {
            pages.push(page.clone());
            navigate_left_pages.set(Some(pages));
        }
        navigate_left_current.set(Some(page));
    };
    let select_right = move |page: Page| {
        split_active.set(true);
        current_right.set(page);
    };
    let select_left = move |page: Page| {
        split_active.set(false);
        current_left.set(Some(page));
    };
    // There is no sidebar here, so a window without tabs has no use.
    let closing_window = window.clone();
    let close = use_callback(
        move |(is_right, page, action): (bool, Page, Option<ViewCloseAction>)| {
            let mut right = DetachedPageGroup {
                pages: right_pages(),
                active: current_right(),
            };
            let mut left = left_pages()
                .zip(current_left())
                .map(|(pages, active)| DetachedPageGroup { pages, active });
            let group = if is_right {
                &mut right
            } else if let Some(left) = &mut left {
                left
            } else {
                return;
            };
            match action {
                Some(action) => close_view_tabs(&mut group.pages, &mut group.active, &page, action),
                None => close_view_tab(&mut group.pages, &mut group.active, &page),
            }
            drop_empty_group(&mut right, &mut left);
            if right.pages.is_empty() {
                closing_window.close();
                return;
            }
            split_active.set(is_right || left.is_none());
            right_pages.set(right.pages);
            current_right.set(right.active);
            current_left.set(left.as_ref().map(|left| left.active.clone()));
            left_pages.set(left.map(|left| left.pages));
        },
    );
    let bulk_right = move |(page, action)| close.call((true, page, Some(action)));
    let bulk_left = move |(page, action)| close.call((false, page, Some(action)));
    let close_right = move |page| close.call((true, page, None));
    let close_left = move |page| close.call((false, page, None));

    let right_page_value = current_right();
    use_window_title(if left_pages().is_some() {
        format!("Podscope — {context} — Split view")
    } else {
        format!("Podscope — {context} — {}", right_page_value.title())
    });
    let pref = use_hook(|| settings::load_cluster_prefs().remove(&context));
    let pref = pref.unwrap_or_default();
    let cluster_name = pref.display_name.unwrap_or_else(|| context.clone());
    let icon_style = pref.color.map(|color| format!("color: {color};"));
    let icon_style = icon_style.unwrap_or_default();
    let restore_window = window.clone();
    let restore_context = context.clone();
    let restore_conn = conn.clone();
    let restore_namespaces = namespaces.clone();
    let restore_ns_filter = ns_filter.clone();
    let restore_discovery = discovery.clone();
    let restore_right_pages = right_pages;
    let restore_current_right = current_right;
    let restore_left_pages = left_pages;
    let restore_current_left = current_left;
    let restore_split_active = split_active;
    let split_ratio = views.split_ratio.clamp(0.2, 0.8);
    let restore_to_main = move |_| {
        let left = restore_left_pages()
            .zip(restore_current_left())
            .map(|(pages, active)| normalize_detached_group(DetachedPageGroup { pages, active }));
        queue_restore_view(RestoreViewRequest {
            tab_id: source_tab_id,
            context: restore_context.clone(),
            conn: Some(restore_conn.clone()),
            namespaces: restore_namespaces.clone(),
            ns_filter: restore_ns_filter.clone(),
            discovery: restore_discovery.clone(),
            views: DetachedViewState {
                right: normalize_detached_group(DetachedPageGroup {
                    pages: restore_right_pages.read().clone(),
                    active: restore_current_right(),
                }),
                left,
                split_ratio,
                split_active_right: restore_split_active(),
            },
        });
        restore_window.close();
    };
    let split_active_value = split_active();
    let left_values = left_pages().zip(current_left());

    rsx! {
           style { {STYLE} }
           div { class: "app-shell subwindow-shell", "data-theme": "{theme_attr}",
               CaptionBar { class: "subwindow-header",
                   span { class: "tab-icon", style: "{icon_style}", "⬢" }
                   span { class: "subwindow-title", title: "{context}", "{cluster_name}" }
                   CaptionSpace {}
                   button {
                       class: "btn",
                       title: "Move these tabs back to the main window",
                       onmousedown: move |ev: MouseEvent| ev.stop_propagation(),
                       onclick: restore_to_main,
                       "Restore to Main Window"
                   }
               }
               div { class: "content subwindow-content",
                   if let Some((pages, active_page)) = left_values {
                       {
                           let ratio = split_ratio;
                           let right_ratio = 1.0 - ratio;
                           let split_style = format!("grid-template-columns: minmax(0, {ratio}fr) 4px minmax(0, {right_ratio}fr);");
                           let left_class = if split_active_value { "main-view-pane" } else { "main-view-pane active" };
                           let right_class = if split_active_value { "main-view-pane active" } else { "main-view-pane" };
                           rsx! {
                               div { class: "main-view-split", style: "{split_style}",
                                   div {
                                       class: "{left_class}",
                                       onmousedown: move |_| split_active.set(false),
                                       DetachedViewPane {
                                           key: "detached-left-{active_page:?}",
                                           context: context.clone(),
                                           conn: conn.clone(),
                                           pages,
                                           active_page,
                                           ns_filter: ns_filter.clone(),
                                           pane_key: format!("detached-{context}-left"),
                                           on_select: select_left,
                                           on_bulk_close: bulk_left,
                                           on_close: close_left,
                                           on_navigate: navigate_left,
                                       }
                                   }
                                   div { class: "main-view-splitter", role: "separator" }
                                   div {
                                       class: "{right_class}",
                                       onmousedown: move |_| split_active.set(true),
                                       DetachedViewPane {
                                           key: "detached-right-{right_page_value:?}",
                                           context: context.clone(),
                                           conn: conn.clone(),
                                           pages: right_pages.read().clone(),
                                           active_page: right_page_value.clone(),
                                           ns_filter: ns_filter.clone(),
                                           pane_key: format!("detached-{context}-right"),
                                           on_select: select_right,
                                           on_bulk_close: bulk_right,
    on_close: close_right,
                                           on_navigate: navigate_right,
                                       }
                                   }
                               }
                           }
                       }
                   } else {
                       div { class: "main-view-single",
                           DetachedViewPane {
                               key: "detached-main-{right_page_value:?}",
                               context: context.clone(),
                               conn: conn.clone(),
                               pages: right_pages.read().clone(),
                               active_page: right_page_value,
                               ns_filter: ns_filter.clone(),
                               pane_key: format!("detached-{context}"),
                               on_select: select_right,
                               on_bulk_close: bulk_right,
    on_close: close_right,
                               on_navigate: navigate_right,
                           }
                       }
                   }
               }
               ContextMenu {}
               Notices {}
           }
       }
}

#[component]
fn DetachedViewPane(
    context: String,
    conn: ClusterConn,
    pages: Vec<Page>,
    active_page: Page,
    ns_filter: Vec<String>,
    pane_key: String,
    on_select: EventHandler<Page>,
    on_bulk_close: EventHandler<(Page, ViewCloseAction)>,
    on_close: EventHandler<Page>,
    on_navigate: EventHandler<Page>,
) -> Element {
    let menu = use_menu_ctx();
    let page_key = format!("{pane_key}-{active_page:?}");
    let no_ask = EventHandler::new(|_: AskSeed| {});
    let no_dock = EventHandler::new(|_: DockRequest| {});
    rsx! {
        div { class: "main-view-tabstrip",
            for (index, tab_page) in pages.clone().into_iter().enumerate() {
                {
                    let tab_title = tab_page.title();
                    let tab_key = format!("{tab_page:?}");
                    let selected = tab_page == active_page;
                    let selected_class = if selected { "main-view-tab active" } else { "main-view-tab" };
                    let menu_page = tab_page.clone();
                    let close_page = tab_page.clone();
                    let count = pages.len();
                    let oncontextmenu = move |ev: MouseEvent| {
                        on_select.call(menu_page.clone());
                        let item = |label, action| {
                            let anchor = menu_page.clone();
                            MenuItem::action(label, Callback::new(move |()| on_bulk_close.call((anchor.clone(), action))))
                        };
                        let mut items = vec![item("Close All Tabs", ViewCloseAction::All)];
                        if count > 1 { items.push(item("Close Other Tabs", ViewCloseAction::Others)); }
                        if index > 0 { items.push(item("Close Tabs to the Left", ViewCloseAction::Left)); }
                        if index + 1 < count { items.push(item("Close Tabs to the Right", ViewCloseAction::Right)); }
                        ctx_menu_event(ev, menu, items);
                    };
                    rsx! {
                        div {
                            key: "{tab_key}",
                            class: "{selected_class}",
                            title: "{tab_title} · Right-click for tab actions",
                            onclick: move |_| on_select.call(tab_page.clone()),
                            oncontextmenu,
                            span { class: "main-view-tab-title", "{tab_title}" }
                            button {
                                class: "main-view-tab-close",
                                title: "Close view tab",
                                onclick: move |ev: MouseEvent| {
                                    ev.stop_propagation();
                                    on_close.call(close_page.clone());
                                },
                                "✕"
                            }
                        }
                    }
                }
            }
        }
        div { class: "main-view-pane-content",
            if pages.is_empty() {
                PlaceholderPage { title: "No view tabs open".to_string(), hint: "Restore this window to the main window to choose another page.".to_string() }
            } else {
                ClusterPageView {
                    key: "{page_key}",
                    pane_key,
                    context,
                    conn,
                    page: active_page,
                    ns_filter,
                    on_navigate,
                    on_ask_ai: no_ask,
                    on_open_dock: no_dock,
                }
            }
        }
    }
}

#[component]
pub fn App() -> Element {
    // Shared right-click context menu (overlay rendered at the app root).
    // Note: `MenuState::new` creates signals, so it must run as top-level
    // hooks here — `use_context_provider` runs its initializer while the
    // scope's hook list is already borrowed, so nested hooks would panic.
    let menu = MenuState::new();
    let _menu = use_context_provider(move || menu);
    use_tab_strip_wheel();
    let jumps = use_signal(|| None);
    use_context_provider(move || JumpSlot(jumps));
    let mut contexts = use_signal(Vec::<ContextInfo>::new);
    let mut problems = use_signal(Vec::<k8s::Problem>::new);
    // Open cluster tabs + which one is in front.
    let mut tabs = use_signal(Vec::<Tab>::new);
    let mut active = use_signal(|| 0usize);
    let mut last_saved_cluster = use_signal(settings::load_active_cluster);
    use_effect(move || {
        let selected = tabs.read().get(active()).map(|tab| tab.context.clone());
        if let Some(name) = selected {
            if last_saved_cluster.peek().as_deref() != Some(name.as_str()) {
                settings::save_active_cluster(&name);
                last_saved_cluster.set(Some(name));
            }
        }
    });
    let split_bounds = use_signal(|| None::<(f64, f64)>);
    let mut split_drag = use_signal(|| None::<SplitResizeDrag>);
    let view_tab_dragged = use_signal(|| None::<(bool, Page)>);
    let mut restore_tabs = tabs;
    let mut restore_active = active;
    use_future(move || async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_millis(250));
        loop {
            ticker.tick().await;
            let requests = take_restore_view_requests();
            if !requests.is_empty() {
                let mut all_tabs = restore_tabs.write();
                for request in requests {
                    let index = restore_view_request(&mut all_tabs, request);
                    restore_active.set(index);
                }
            }
        }
    });
    // Command palette (Ctrl+`), toggled by a window-level listener below.
    let mut palette_open = use_signal(|| false);
    // Paged Hotbar slot assignments and the currently visible bank.
    let hotbar_slots = use_signal(settings::load_hotbar_slots);
    let hotbar_bank = use_signal(settings::load_hotbar_bank);
    let background_prompts = use_signal(|| settings::load_ai().background_prompts);
    let hotbar_dragged = use_signal(|| None::<Page>);
    let keyboard_shortcuts = use_signal(settings::load_keyboard_shortcuts);
    let mut active_ai_run_count = use_signal(|| ai::list_runs().len());
    use_future(move || async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(1));
        loop {
            ticker.tick().await;
            let current = ai::list_runs().len();
            if active_ai_run_count() != current {
                active_ai_run_count.set(current);
            }
        }
    });

    // ---- Cluster management (Phase 11) ----
    // Per-cluster display name / icon color.
    let cluster_prefs = use_signal(settings::load_cluster_prefs);
    // Dialog state: paste kubeconfig, remove cluster, cluster settings and
    // icon color. The last three hold the context name they act on.
    let paste_open = use_signal(|| false);
    let paste_error = use_signal(|| None::<String>);
    let remove_target = use_signal(|| None::<String>);
    let remove_error = use_signal(|| None::<String>);
    let settings_context = use_signal(|| None::<String>);
    let color_context = use_signal(|| None::<String>);

    // UI theme, persisted across launches.
    let theme = use_signal(settings::load_theme);
    let toggle_theme = {
        let mut theme = theme;
        move |_| {
            let next = match theme() {
                Theme::Dark => Theme::Light,
                Theme::Light => Theme::Dark,
            };
            theme.set(next);
            settings::save_theme(next);
        }
    };
    let toggle_hotbar_page = {
        let mut hotbar_slots = hotbar_slots;
        move |key: String| {
            let mut slots = hotbar_slots.read().clone();
            if let Some(index) = slots
                .iter()
                .position(|slot| slot.as_deref() == Some(key.as_str()))
            {
                slots[index] = None;
            } else if let Some(slot) = slots.iter_mut().find(|slot| slot.is_none()) {
                *slot = Some(key);
            } else if slots.len() < 64 {
                slots.push(Some(key));
            }
            while slots.last().is_some_and(Option::is_none) {
                slots.pop();
            }
            hotbar_slots.set(slots.clone());
            settings::save_hotbar_slots(&slots);
        }
    };
    let change_hotbar_bank = {
        let mut hotbar_bank = hotbar_bank;
        move |bank: usize| {
            hotbar_bank.set(bank);
            settings::save_hotbar_bank(bank);
        }
    };
    let set_keyboard_shortcut = {
        let mut keyboard_shortcuts = keyboard_shortcuts;
        move |(command_id, shortcut): (String, Option<String>)| {
            let mut shortcuts = keyboard_shortcuts.read().clone();
            match shortcut {
                Some(shortcut) => {
                    shortcuts.retain(|_, value| value != &shortcut);
                    shortcuts.insert(command_id, shortcut);
                }
                None => {
                    shortcuts.remove(&command_id);
                }
            }
            keyboard_shortcuts.set(shortcuts.clone());
            settings::save_keyboard_shortcuts(&shortcuts);
        }
    };
    let drop_hotbar_page = {
        let mut hotbar_slots = hotbar_slots;
        let mut hotbar_dragged = hotbar_dragged;
        move |slot: usize| {
            let Some(page) = hotbar_dragged() else { return };
            let key = palette::page_key(&page);
            let mut slots = hotbar_slots.read().clone();
            let bank_count = slots.len().max(1).div_ceil(8);
            let target = hotbar_bank().min(bank_count - 1) * 8 + slot;
            if settings::place_hotbar_page(&mut slots, target, key) {
                hotbar_slots.set(slots.clone());
                settings::save_hotbar_slots(&slots);
            }
            hotbar_dragged.set(None);
        }
    };

    // Keys pressed while nothing has the focus go to the document body, which
    // is outside the app's elements. Hand them to the shell, so that shortcuts
    // work there too.
    use_hook(|| {
        document::eval(
            r#"document.addEventListener("keydown", (event) => {
                if (event.target !== document.body) return;
                const shell = document.querySelector(".app-shell");
                if (shell && !shell.dispatchEvent(new KeyboardEvent("keydown", event))) {
                    event.preventDefault();
                }
            });"#,
        );
    });

    // Restore Podscope's last selected cluster without changing kubeconfig's
    // current-context. Fall back if the saved context no longer exists.
    use_future(move || async move {
        let found = k8s::load_contexts();
        problems.set(found.problems.clone());
        let auto = choose_active_cluster(
            settings::load_active_cluster(),
            found.current.clone(),
            &found.list,
        );
        contexts.set(found.list.clone());
        if let Some(name) = auto {
            let id = next_tab_id();
            tabs.write().push(Tab {
                id,
                context: name.clone(),
                conn: ConnState::Disconnected,
                namespaces: Vec::new(),
                ns_filter: Vec::new(),
                page: Page::Overview,
                view_tabs: vec![Page::Overview],
                split_page: None,
                split_tabs: None,
                split_ratio: 0.5,
                split_active_right: true,
                previous_page: None,
                nav_history: vec![Page::Overview.title()],
                discovery: Vec::new(),
                discovery_done: false,
            });
            active.set(0);
            let context = found.list.iter().find(|c| c.name == name).cloned();
            spawn_connect(context, tabs, id);
        }
    });

    // Sidebar cluster click: focus the tab for that context, or open one.
    let select_context = {
        move |name: String| {
            let existing = tabs.read().iter().find(|t| t.context == name).map(|t| t.id);
            if let Some(id) = existing {
                if let Some(pos) = tabs.read().iter().position(|t| t.id == id) {
                    active.set(pos);
                    let failed = matches!(tabs.read()[pos].conn, ConnState::Failed(_));
                    if failed {
                        let context = contexts.read().iter().find(|c| c.name == name).cloned();
                        spawn_connect(context, tabs, id);
                    }
                }
                return;
            }
            let id = next_tab_id();
            tabs.write().push(Tab {
                id,
                context: name.clone(),
                conn: ConnState::Disconnected,
                namespaces: Vec::new(),
                ns_filter: Vec::new(),
                page: Page::Overview,
                view_tabs: vec![Page::Overview],
                split_page: None,
                split_tabs: None,
                split_ratio: 0.5,
                split_active_right: true,
                previous_page: None,
                nav_history: vec![Page::Overview.title()],
                discovery: Vec::new(),
                discovery_done: false,
            });
            active.set(tabs.read().len() - 1);
            let context = contexts.read().iter().find(|c| c.name == name).cloned();
            spawn_connect(context, tabs, id);
        }
    };

    let select_tab = move |id: u64| {
        if let Some(pos) = tabs.read().iter().position(|t| t.id == id) {
            active.set(pos);
        }
    };

    let close_tab = move |id: u64| {
        let mut ts = tabs.write();
        let Some(pos) = ts.iter().position(|t| t.id == id) else {
            return;
        };
        let act = active();
        ts.remove(pos);
        if ts.is_empty() {
            active.set(0);
        } else if pos < act {
            // Closing a tab left of the active one shifts it down.
            active.set(act - 1);
        } else if pos == act {
            // Keep the neighbour at the same index in front.
            active.set(pos.min(ts.len() - 1));
        }
    };

    // Tab-strip context menu: keep only the right-clicked tab (and put it in
    // front), or close everything.
    let close_other_tabs = move |id: u64| {
        let mut ts = tabs.write();
        ts.retain(|t| t.id == id);
        if let Some(pos) = ts.iter().position(|t| t.id == id) {
            active.set(pos);
        }
    };
    let close_tabs_left = move |id: u64| {
        let mut ts = tabs.write();
        if let Some(index) = ts.iter().position(|tab| tab.id == id) {
            ts.drain(..index);
            active.set(0);
        }
    };
    let close_tabs_right = move |id: u64| {
        let mut ts = tabs.write();
        if let Some(index) = ts.iter().position(|tab| tab.id == id) {
            ts.truncate(index + 1);
            active.set(index);
        }
    };
    let close_all_tabs = move |_: ()| {
        tabs.write().clear();
        active.set(0);
    };

    // ---- Cluster-management actions (Phase 11) ----

    // "Add kubeconfig by pasting": validate the YAML, write it to the app's
    // own kubeconfigs folder, so the user's own file is left alone, and
    // register it.
    let open_paste = {
        let mut paste_open = paste_open;
        let mut paste_error = paste_error;
        move |_| {
            paste_error.set(None);
            paste_open.set(true);
        }
    };
    let add_pasted = {
        let mut paste_open = paste_open;
        let mut paste_error = paste_error;
        move |text: String| {
            let trimmed = text.trim().to_string();
            if trimmed.is_empty() {
                paste_error.set(Some("Paste a kubeconfig YAML first.".into()));
                return;
            }
            match kube::config::Kubeconfig::from_yaml(&trimmed) {
                Ok(kc) if kc.contexts.is_empty() => {
                    paste_error.set(Some("The pasted kubeconfig contains no contexts.".into()));
                    return;
                }
                Err(e) => {
                    paste_error.set(Some(format!("Invalid kubeconfig: {e}")));
                    return;
                }
                Ok(kc) => {
                    let known = contexts.read();
                    let taken = kc
                        .contexts
                        .iter()
                        .find(|new| known.iter().any(|c| c.name == new.name));
                    if let Some(taken) = taken {
                        paste_error.set(Some(format!(
                            "There already is a context named \"{}\". Rename it in the text and add it again.",
                            taken.name
                        )));
                        return;
                    }
                }
            }
            let Some(dir) = settings::kubeconfigs_dir() else {
                paste_error.set(Some("Cannot determine the kubeconfigs folder.".into()));
                return;
            };
            if let Err(e) = std::fs::create_dir_all(&dir) {
                paste_error.set(Some(format!("Failed to create {}: {e}", dir.display())));
                return;
            }
            // Random-enough file id without extra deps: pid + clock nanos.
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let fname = format!("{}-{nanos}-pasted-kubeconfig.yaml", std::process::id());
            let path = dir.join(&fname);
            if let Err(e) = std::fs::write(&path, &trimmed) {
                paste_error.set(Some(format!("Failed to write the kubeconfig file: {e}")));
                return;
            }
            let mut paths = settings::load_additional_kubeconfigs();
            let s = path.to_string_lossy().to_string();
            if !paths.contains(&s) {
                paths.push(s);
                settings::save_additional_kubeconfigs(&paths);
            }
            paste_open.set(false);
            reload_contexts(contexts, tabs, active, problems);
        }
    };

    // "Add kubeconfig from filesystem": native multi-select; picked files are registered in place.
    let add_from_filesystem = {
        move |_| {
            spawn(async move {
                let Some(handles) = rfd::AsyncFileDialog::new()
                    .set_title("Sync file(s)")
                    .set_show_hidden_files(true)
                    .pick_files()
                    .await
                else {
                    return;
                };
                let mut paths = settings::load_additional_kubeconfigs();
                let mut changed = false;
                for h in &handles {
                    let s = h.path().to_string_lossy().to_string();
                    if !paths.contains(&s) {
                        paths.push(s);
                        changed = true;
                    }
                }
                if changed {
                    settings::save_additional_kubeconfigs(&paths);
                    reload_contexts(contexts, tabs, active, problems);
                }
            });
        }
    };

    // Take an added kubeconfig out again. The file is not touched.
    let forget_file = move |file: std::path::PathBuf| {
        let mut paths = settings::load_additional_kubeconfigs();
        paths.retain(|path| std::path::Path::new(path) != file);
        settings::save_additional_kubeconfigs(&paths);
        reload_contexts(contexts, tabs, active, problems);
    };

    // Cluster settings dialog (display name + icon color).
    let open_cluster_settings = {
        let mut settings_context = settings_context;
        move |name: String| settings_context.set(Some(name))
    };
    let close_cluster_settings = {
        let mut settings_context = settings_context;
        move |_| settings_context.set(None)
    };
    let rename_cluster = {
        move |display: String| {
            let Some(name) = settings_context.read().clone() else {
                return;
            };
            apply_pref(cluster_prefs, name, |p| {
                p.display_name = if display.is_empty() {
                    None
                } else {
                    Some(display)
                };
            });
        }
    };

    // Icon color: the context-menu action opens the picker dialog; Reset
    // clears the color directly (keeping any display name).
    let open_color_picker = {
        let mut color_context = color_context;
        move |name: String| color_context.set(Some(name))
    };
    let close_color_picker = {
        let mut color_context = color_context;
        move |_| color_context.set(None)
    };
    let reset_color = {
        move |name: String| {
            apply_pref(cluster_prefs, name, |p| p.color = None);
        }
    };

    // Remove-cluster dialog + the actual kubeconfig edit.
    let open_remove = {
        let mut remove_target = remove_target;
        let mut remove_error = remove_error;
        move |name: String| {
            remove_error.set(None);
            remove_target.set(Some(name));
        }
    };
    let close_remove = {
        let mut remove_target = remove_target;
        move |_| remove_target.set(None)
    };
    let do_remove = {
        let mut remove_target = remove_target;
        let mut remove_error = remove_error;
        let mut cluster_prefs = cluster_prefs;
        move |new_current: Option<String>| {
            let Some(name) = remove_target.read().clone() else {
                return;
            };
            let Some(ctx) = contexts.read().iter().find(|c| c.name == name).cloned() else {
                remove_error.set(Some("Context not found — reload and try again.".into()));
                return;
            };
            if let Err(e) =
                k8s::remove_context_from_kubeconfig(&ctx.file, &name, new_current.as_deref())
            {
                remove_error.set(Some(format!("{e:#}")));
                return;
            }
            // An additional kubeconfig that lost its last context is no
            // longer registered (the file itself stays on disk).
            if let Some(src) = &ctx.source {
                let has_contexts = std::fs::read_to_string(src)
                    .ok()
                    .and_then(|t| serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&t).ok())
                    .and_then(|doc| {
                        doc.get("contexts")
                            .and_then(serde_yaml_ng::Value::as_sequence)
                            .map(|s| !s.is_empty())
                    })
                    .unwrap_or(false);
                if !has_contexts {
                    let s = src.to_string_lossy().to_string();
                    let mut paths = settings::load_additional_kubeconfigs();
                    paths.retain(|p| *p != s);
                    settings::save_additional_kubeconfigs(&paths);
                }
            }
            // The removed cluster takes its appearance prefs with it.
            cluster_prefs.write().remove(&name);
            settings::remove_cluster_pref(&name);
            remove_target.set(None);
            // reload_contexts closes the tabs of removed contexts.
            reload_contexts(contexts, tabs, active, problems);
        }
    };

    // Page/namespace changes apply to the tab in front.
    let select_page = {
        let mut tabs = tabs;
        let active = active;
        move |p: Page| {
            if let Some(t) = tabs.write().get_mut(active()) {
                // Feed the Ask AI navigation-history context: push the page
                // title, deduping consecutive repeats (capped to keep the
                // tab struct small).
                let title = p.title();
                t.set_active_page(p);
                if t.nav_history.last().map(String::as_str) != Some(title.as_str()) {
                    t.nav_history.push(title);
                    if t.nav_history.len() > 50 {
                        t.nav_history.remove(0);
                    }
                }
            }
        }
    };
    let navigate = select_page;
    let toggle_split = move |_| {
        if let Some(tab) = tabs.write().get_mut(active()) {
            tab.toggle_split();
        }
    };
    let focus_split_pane = move |right: bool| {
        let mut tabs = tabs;
        let active = active;
        let mut all_tabs = tabs.write();
        if let Some(tab) = all_tabs.get_mut(active()) {
            if tab.split_page.is_some() {
                tab.split_active_right = right;
            }
        }
    };
    let on_split_mounted = move |ev: MountedEvent| {
        let data = ev.data();
        let mut bounds = split_bounds;
        spawn(async move {
            if let Ok(rect) = data.get_client_rect().await {
                bounds.set(Some((rect.origin.x, rect.size.width)));
            }
        });
    };
    let on_split_resize_start = move |ev: MouseEvent| {
        let Some((left, width)) = split_bounds.read().as_ref().copied() else {
            return;
        };
        let Some(tab) = tabs.read().get(active()).cloned() else {
            return;
        };
        if tab.split_page.is_some() {
            ev.prevent_default();
            split_drag.set(Some(SplitResizeDrag {
                tab_id: tab.id,
                left,
                width,
            }));
        }
    };
    let on_split_resize_move = move |ev: MouseEvent| {
        let Some(drag) = split_drag.read().clone() else {
            return;
        };
        let ratio = ((ev.client_coordinates().x - drag.left) / drag.width).clamp(0.2, 0.8);
        if let Some(tab) = tabs.write().iter_mut().find(|tab| tab.id == drag.tab_id) {
            tab.split_ratio = ratio;
        }
    };
    let on_split_resize_end = move |_| split_drag.set(None);
    let activate_view_tab = move |(right, page): (bool, Page)| {
        let mut tabs = tabs;
        let mut all_tabs = tabs.write();
        if let Some(tab) = all_tabs.get_mut(active()) {
            tab.activate_view_page(right, page);
        }
    };
    let close_view_tab = move |(right, page): (bool, Page)| {
        let mut tabs = tabs;
        let mut all_tabs = tabs.write();
        if let Some(tab) = all_tabs.get_mut(active()) {
            tab.close_view_page(right, &page);
        }
    };
    let bulk_close_view_tabs = move |(right, page, action): (bool, Page, ViewCloseAction)| {
        let mut all_tabs = tabs.write();
        if let Some(tab) = all_tabs.get_mut(active()) {
            if right {
                close_view_tabs(&mut tab.view_tabs, &mut tab.page, &page, action);
                if tab.view_tabs.is_empty() {
                    tab.previous_page = None;
                }
                tab.split_active_right = true;
            } else if let (Some(pages), Some(active_page)) =
                (&mut tab.split_tabs, &mut tab.split_page)
            {
                close_view_tabs(pages, active_page, &page, action);
                tab.split_active_right = false;
            }
            tab.drop_empty_pane();
        }
    };
    let move_view_tab = move |(source_right, target_right, page): (bool, bool, Page)| {
        let mut tabs = tabs;
        let mut all_tabs = tabs.write();
        if let Some(tab) = all_tabs.get_mut(active()) {
            tab.move_view_page(&page, source_right, target_right);
        }
    };
    let select_namespace = {
        let mut tabs = tabs;
        let active = active;
        move |ns: Vec<String>| {
            if let Some(t) = tabs.write().get_mut(active()) {
                t.ns_filter = ns;
            }
        }
    };
    let pick_namespaces = use_callback(select_namespace);
    use_context_provider(move || NamespacePicker(pick_namespaces));

    // Ask AI drawer: open flag, the latest seed request, and whether the
    // drawer has ever been opened (it stays mounted afterwards so an
    // in-flight reply survives closing it).
    let ask_open = use_signal(|| false);
    let ask_seed = use_signal(|| None::<AskAiRequest>);
    let ask_ever_opened = use_signal(|| false);
    let ask_next_id = use_signal(|| 0u64);
    let mut background_prompt_open = use_signal(|| false);
    let background_prompt_request = use_signal(|| None::<AskAiRequest>);
    let prompt_shortcut_request = use_signal(|| 0u64);

    // Global prompt shortcut: opens Ask AI and its saved-prompt picker.

    // Top-bar / palette entry: open the drawer unseeded.
    let open_ask = {
        let mut ask_open = ask_open;
        let mut ask_ever_opened = ask_ever_opened;
        move |_| {
            ask_ever_opened.set(true);
            ask_open.set(true);
        }
    };
    // Seeded entry (resource command menu): open with prompt + chip.
    let open_ask_seed = {
        let mut ask_open = ask_open;
        let mut ask_ever_opened = ask_ever_opened;
        let mut ask_seed = ask_seed;
        let mut ask_next_id = ask_next_id;
        move |seed: AskSeed| {
            ask_next_id.set(ask_next_id() + 1);
            ask_seed.set(Some(AskAiRequest {
                id: ask_next_id(),
                message: seed.message,
                instruction: seed.instruction,
                resource: seed.resource,
            }));
            ask_ever_opened.set(true);
            ask_open.set(true);
        }
    };

    // ---- Bottom dock ----
    // Tabs (logs / terminal / events), each bound to the kubeconfig context
    // it was opened from: the panel shows only the front context's tabs and
    // hides itself when that context has none. `dock_active_id` falls back
    // to the first visible tab when the active one is gone (closed / other
    // context).
    let dock_tabs = use_signal(Vec::<DockTab>::new);
    let dock_active_id = use_signal(|| None::<u64>);
    let dock_next_id = use_signal(|| 0u64);
    let dock_height = use_signal(|| 280.0f64);
    // Tabs survive minimization.
    let dock_minimized = use_signal(|| false);

    // Row context menu / drawer "Logs" / "Terminal" / "Events": open (or
    // focus) the dock tab for this resource of the front context — deduped
    // to one tab per context + kind + namespace + target + container.
    let open_dock = {
        let mut dock_tabs = dock_tabs;
        let mut dock_active_id = dock_active_id;
        let mut dock_next_id = dock_next_id;
        let mut dock_minimized = dock_minimized;
        let tabs = tabs;
        let active = active;
        move |req: DockRequest| {
            let Some(context) = tabs.read().get(active()).map(|t| t.context.clone()) else {
                return;
            };
            // (kind, namespace, target, kind_label, container) — the dedupe
            // identity.
            let (kind, namespace, target, kind_label, container) = match req {
                DockRequest::Logs {
                    namespace,
                    pod,
                    container,
                } => (DockTabKind::Logs, namespace, pod, String::new(), container),
                DockRequest::Terminal {
                    namespace,
                    pod,
                    container,
                } => (
                    DockTabKind::Terminal,
                    namespace,
                    pod,
                    String::new(),
                    container,
                ),
                DockRequest::Events {
                    namespace,
                    kind,
                    name,
                } => (DockTabKind::Events, namespace, name, kind, None),
            };
            // Bind the signal read so the borrow outlives the find (the
            // Ref is a temporary; `existing` must own its result).
            let existing = {
                let all = dock_tabs.read();
                all.iter()
                    .find(|t| {
                        t.context == context
                            && t.kind == kind
                            && t.namespace == namespace
                            && t.target == target
                            && t.kind_label == kind_label
                            && t.container == container
                    })
                    .map(|t| t.id)
            };
            let id = match existing {
                Some(id) => id,
                None => {
                    dock_next_id.set(dock_next_id() + 1);
                    let id = dock_next_id();
                    dock_tabs.write().push(DockTab {
                        id,
                        context,
                        kind,
                        namespace,
                        target,
                        kind_label,
                        container,
                    });
                    id
                }
            };
            dock_active_id.set(Some(id));
            // Opening a tab from a menu while the dock is collapsed shows it.
            dock_minimized.set(false);
        }
    };
    let dock_activate = {
        let mut dock_active_id = dock_active_id;
        move |id: u64| dock_active_id.set(Some(id))
    };
    let dock_close_tab = {
        let mut dock_tabs = dock_tabs;
        let mut dock_active_id = dock_active_id;
        move |id: u64| {
            dock_tabs.write().retain(|t| t.id != id);
            if dock_active_id() == Some(id) {
                dock_active_id.set(None);
            }
        }
    };
    // Dock actions menu: close / close all / close all others / close to
    // either side. Every action is scoped to the front context's tabs;
    // other contexts keep theirs.
    let dock_menu_action = {
        let mut dock_tabs = dock_tabs;
        let mut dock_active_id = dock_active_id;
        let tabs = tabs;
        let active = active;
        move |action: DockMenuAction| {
            let Some(front) = tabs.read().get(active()).map(|t| t.context.clone()) else {
                return;
            };
            // Snapshot the visible tabs (strip order) and the resolved active
            // id (the stored one when visible, else the first).
            let (visible, active_id) = {
                let all = dock_tabs.read();
                let vis: Vec<DockTab> =
                    all.iter().filter(|t| t.context == front).cloned().collect();
                let aid = dock_active_id()
                    .filter(|id| vis.iter().any(|t| t.id == *id))
                    .or_else(|| vis.first().map(|t| t.id));
                (vis, aid)
            };
            let drop_ids = dock_tabs_to_close(&visible, active_id, action);
            dock_tabs.write().retain(|t| !drop_ids.contains(&t.id));
            if active_id.is_some_and(|id| drop_ids.contains(&id)) {
                dock_active_id.set(None);
            } else {
                dock_active_id.set(active_id);
            }
        }
    };
    let dock_minimize = {
        let mut dock_minimized = dock_minimized;
        move |_| dock_minimized.set(true)
    };
    let dock_unminimize = {
        let mut dock_minimized = dock_minimized;
        move |_| dock_minimized.set(false)
    };
    let dock_resize = {
        let mut dock_height = dock_height;
        move |h: f64| dock_height.set(h)
    };

    // Command palette: run = navigate the front tab, focus/open a cluster,
    // open the AI drawer, or toggle the theme.
    let open_palette = move |_| palette_open.set(true);
    let palette_run = {
        let mut select_page = select_page;
        let mut select_context = select_context;
        let mut toggle_theme = toggle_theme;
        let mut toggle_split = toggle_split;
        let mut ask_open = ask_open;
        let mut ask_ever_opened = ask_ever_opened;
        let mut background_prompt_open = background_prompt_open;
        move |item: palette::Item| {
            palette_open.set(false);
            match item.kind {
                palette::ItemKind::Page(p) => select_page(p),
                palette::ItemKind::Cluster(name) => select_context(name),
                palette::ItemKind::ToggleTheme => toggle_theme(()),
                palette::ItemKind::ToggleSplit => toggle_split(()),
                palette::ItemKind::AskAi => {
                    ask_ever_opened.set(true);
                    ask_open.set(true);
                }
                palette::ItemKind::RunPromptInBackground => {
                    background_prompt_open.set(true);
                }
                palette::ItemKind::ReportProblem => links::open(links::REPORT_PROBLEM),
                palette::ItemKind::SuggestFeature => links::open(links::SUGGEST_FEATURE),
            }
        }
    };
    let palette_close = move |_| palette_open.set(false);
    let palette_open_value = palette_open();

    let ctx_list = contexts.read().clone();
    // Palette wants plain names; ctx_list itself moves into the Sidebar.
    let palette_contexts: Vec<String> = ctx_list.iter().map(|c| c.name.clone()).collect();
    let tabs_vec = tabs.read().clone();
    let active_idx = active();

    // Discovery-driven navigator entries for the front tab (sidebar + palette).
    let discovery_entries: Vec<NavEntry> = tabs_vec
        .get(active_idx)
        .map(|t| t.discovery.clone())
        .unwrap_or_default();
    let palette_discovery = discovery_entries.clone();
    let hotbar_slot_ids = hotbar_slots.read().clone();
    let pinned_page_ids: Vec<String> = hotbar_slot_ids.iter().filter_map(Clone::clone).collect();
    let hotbar_bank_count = hotbar_slot_ids.len().max(1).div_ceil(8);
    let hotbar_bank_value = hotbar_bank().min(hotbar_bank_count - 1);
    let ai_settings = settings::load_ai();
    let background_prompts_value = background_prompts.read().clone();
    let all_page_items = palette::all_items(&palette_contexts, &palette_discovery, theme());
    let hotbar_commands: Vec<Option<HotbarCommand>> = (0..8)
        .map(|slot| {
            let id = hotbar_slot_ids
                .get(hotbar_bank_value * 8 + slot)
                .and_then(Option::as_ref)?;
            let command = if let Some(prompt_id) = id.strip_prefix("background-prompt:") {
                background_prompts_value
                    .iter()
                    .find(|prompt| prompt.id == prompt_id)
                    .map(|prompt| HotbarCommand {
                        key: id.clone(),
                        label: prompt.label.clone(),
                        icon: "✦",
                        page: None,
                        prompt_id: Some(prompt.id.clone()),
                    })
            } else {
                all_page_items.iter().find_map(|item| match &item.kind {
                    palette::ItemKind::Page(page) if palette::page_key(page) == id.as_str() => {
                        Some(HotbarCommand {
                            key: id.clone(),
                            label: item
                                .label
                                .strip_prefix("Go to ")
                                .unwrap_or(&item.label)
                                .to_string(),
                            icon: item.icon,
                            page: Some(page.clone()),
                            prompt_id: None,
                        })
                    }
                    _ => None,
                })
            };
            // It keeps its place, and can be removed, while this cluster does
            // not have the page.
            Some(command.unwrap_or_else(|| HotbarCommand {
                key: id.clone(),
                label: palette::missing_label(id),
                icon: "?",
                page: None,
                prompt_id: None,
            }))
        })
        .collect();
    let open_page = tabs_vec.get(active_idx).and_then(Tab::open_page);
    let is_page_pinned =
        open_page.is_some_and(|page| pinned_page_ids.contains(&palette::page_key(page)));
    let shortcuts_value = keyboard_shortcuts.read().clone();
    let shortcut_items = all_page_items.clone();
    let mut run_palette_shortcut = palette_run;
    let on_app_keydown = move |ev: KeyboardEvent| {
        if let Some(shortcut) = palette::built_in_shortcut(ev.code(), ev.modifiers()) {
            ev.prevent_default();
            let (mut palette_open, mut ask_open) = (palette_open, ask_open);
            let mut ask_ever_opened = ask_ever_opened;
            let mut prompt_shortcut_request = prompt_shortcut_request;
            match shortcut {
                palette::BuiltInShortcut::Palette => palette_open.toggle(),
                palette::BuiltInShortcut::Prompts => {
                    ask_open.set(true);
                    ask_ever_opened.set(true);
                    prompt_shortcut_request += 1;
                }
            }
            return;
        }
        let Some(chord) = palette::shortcut_from_event(&ev) else {
            return;
        };
        let Some((command_id, _)) = shortcuts_value.iter().find(|(_, value)| value == &&chord)
        else {
            return;
        };
        if let Some(item) = shortcut_items
            .iter()
            .find(|item| palette::item_key(&item.kind) == *command_id)
        {
            ev.prevent_default();
            run_palette_shortcut(item.clone());
        }
    };
    // "Discovering…" placeholder: front tab is connecting or discovery is
    // still running (and hasn't finished/failed yet).
    let discovering = tabs_vec
        .get(active_idx)
        .map(|t| {
            !t.discovery_done && !matches!(t.conn, ConnState::Disconnected | ConnState::Failed(_))
        })
        .unwrap_or(false);

    // Per-context status dots for the navigator (no tab = unknown).
    let cluster_dots: Vec<(String, &'static str)> = ctx_list
        .iter()
        .map(|c| {
            let dot = match tabs_vec.iter().find(|t| t.context == c.name) {
                None => "unknown",
                Some(t) => match &t.conn {
                    ConnState::Connected { .. } => "ok",
                    ConnState::Failed(_) => "error",
                    _ => "notice",
                },
            };
            (c.name.clone(), dot)
        })
        .collect();

    // Cluster display preferences (display name + icon color) for this
    // render: sidebar rows, tab strip, top-bar title and status bar.
    let prefs_map = cluster_prefs.read().clone();

    let tab_views: Vec<TabView> = tabs_vec
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let pref = prefs_map.get(&t.context);
            TabView {
                id: t.id,
                context: t.context.clone(),
                display: pref
                    .and_then(|p| p.display_name.clone())
                    .unwrap_or_else(|| t.context.clone()),
                color: pref.and_then(|p| p.color.clone()),
                active: i == active_idx,
            }
        })
        .collect();

    // Everything below renders the tab in front; its state (connection,
    // page, namespace) is per-tab, so switching tabs switches everything.
    let active_tab = tabs_vec.get(active_idx);
    let content = match active_tab {
        None => rsx! {
            PlaceholderPage {
                title: "No cluster open".to_string(),
                hint: "Select a cluster in the navigator to open a tab.".to_string(),
            }
        },
        Some(tab) => match &tab.conn {
            ConnState::Connected { conn } => {
                if let Some(left_page) = tab.split_page.clone() {
                    let right_page = tab.page.clone();
                    let split_tab_id = tab.id;
                    let ratio = tab.split_ratio.clamp(0.2, 0.8);
                    let right_ratio = 1.0 - ratio;
                    let split_style = format!(
                        "grid-template-columns: minmax(0, {ratio}fr) 4px minmax(0, {right_ratio}fr);"
                    );
                    let left_page_key = format!("{}-left-{}", tab.id, left_page.title());
                    let right_page_key = format!("{}-right-{}", tab.id, right_page.title());
                    let left_class = if tab.split_active_right {
                        "main-view-pane"
                    } else {
                        "main-view-pane active"
                    };
                    let right_class = if tab.split_active_right {
                        "main-view-pane active"
                    } else {
                        "main-view-pane"
                    };
                    rsx! {
                        div {
                            class: "main-view-split",
                            style: "{split_style}",
                            onmounted: on_split_mounted,
                            div {
                                class: "{left_class}",
                                onmousedown: move |_| focus_split_pane(false),
                                ViewTabStrip {
                                    tabs: tab.split_tabs.clone().unwrap_or_else(|| vec![left_page.clone()]),
                                    active_page: left_page.clone(),
                                    pane_right: false,
                                    dragged: view_tab_dragged,
                                    on_select: activate_view_tab,
                                    on_close: close_view_tab,
                                    on_bulk_close: bulk_close_view_tabs,
                                    on_move: move_view_tab,
                                }
                                div { class: "main-view-pane-content",
                                    if tab.split_tabs.as_ref().is_some_and(Vec::is_empty) {
                                        PlaceholderPage { title: "No page open".to_string(), hint: "Choose one in the sidebar, or press Ctrl+` to search.".to_string() }
                                    } else {
                                        ClusterPageView {
                                            key: "{left_page_key}",
                                            pane_key: format!("{}-left", tab.id),
                                            context: tab.context.clone(),
                                            conn: conn.clone(),
                                            page: left_page,
                                            ns_filter: tab.ns_filter.clone(),
                                            on_navigate: navigate,
                                            on_ask_ai: open_ask_seed,
                                            on_open_dock: open_dock,
                                        }
                                    }
                                }
                            }
                            div {
                                class: "main-view-splitter",
                                role: "separator",
                                aria_label: "Resize split panes",
                                aria_orientation: "vertical",
                                tabindex: "0",
                                title: "Drag to resize panes; use the arrow keys to adjust",
                                onmousedown: on_split_resize_start,
                                onkeydown: move |ev: KeyboardEvent| {
                                    let delta = match ev.key() {
                                        keyboard_types::Key::ArrowLeft => -0.05,
                                        keyboard_types::Key::ArrowRight => 0.05,
                                        _ => return,
                                    };
                                    ev.prevent_default();
                                    let mut tabs = tabs;
                                    let mut all_tabs = tabs.write();
                                    if let Some(tab) = all_tabs.iter_mut().find(|t| t.id == split_tab_id) {
                                        tab.split_ratio = (tab.split_ratio + delta).clamp(0.2, 0.8);
                                    }
                                },
                            }
                            div {
                                class: "{right_class}",
                                onmousedown: move |_| focus_split_pane(true),
                                ViewTabStrip {
                                    tabs: tab.view_tabs.clone(),
                                    active_page: right_page.clone(),
                                    pane_right: true,
                                    dragged: view_tab_dragged,
                                    on_select: activate_view_tab,
                                    on_close: close_view_tab,
                                    on_bulk_close: bulk_close_view_tabs,
                                    on_move: move_view_tab,
                                }
                                div { class: "main-view-pane-content",
                                    if tab.view_tabs.is_empty() {
                                        PlaceholderPage { title: "No page open".to_string(), hint: "Choose one in the sidebar, or press Ctrl+` to search.".to_string() }
                                    } else {
                                        ClusterPageView {
                                            key: "{right_page_key}",
                                            pane_key: format!("{}-right", tab.id),
                                            context: tab.context.clone(),
                                            conn: conn.clone(),
                                            page: right_page,
                                            ns_filter: tab.ns_filter.clone(),
                                            on_navigate: navigate,
                                            on_ask_ai: open_ask_seed,
                                            on_open_dock: open_dock,
                                        }
                                    }
                            }
                        }
                    }
                    }
                } else {
                    let page_key = format!("{}-main-{}", tab.id, tab.page.title());
                    rsx! {
                        div { class: "main-view-single",
                            ViewTabStrip {
                                tabs: tab.view_tabs.clone(),
                                active_page: tab.page.clone(),
                                pane_right: true,
                                dragged: view_tab_dragged,
                                on_select: activate_view_tab,
                                on_close: close_view_tab,
                                on_bulk_close: bulk_close_view_tabs,
                                on_move: move_view_tab,
                            }
                            div { class: "main-view-pane-content",
                                if tab.view_tabs.is_empty() {
                                    PlaceholderPage { title: "No page open".to_string(), hint: "Choose one in the sidebar, or press Ctrl+` to search.".to_string() }
                                } else {
                                    ClusterPageView {
                                        key: "{page_key}",
                                        pane_key: format!("{}-main", tab.id),
                                        context: tab.context.clone(),
                                        conn: conn.clone(),
                                        page: tab.page.clone(),
                                        ns_filter: tab.ns_filter.clone(),
                                        on_navigate: navigate,
                                        on_ask_ai: open_ask_seed,
                                        on_open_dock: open_dock,
                                    }
                                }
                            }
                        }
                    }
                }
            }
            other_state => conn_placeholder(tab.active_page(), other_state),
        },
    };

    // The top bar / status bar show the display name (cluster pref) when set;
    // the sidebar highlight keys off the real context name.
    let (bar_context, bar_conn, bar_namespaces, bar_ns_filter) = match active_tab {
        Some(tab) => {
            let display = prefs_map
                .get(&tab.context)
                .and_then(|p| p.display_name.clone())
                .unwrap_or_else(|| tab.context.clone());
            (
                Some(display),
                tab.conn.clone(),
                tab.namespaces.clone(),
                tab.ns_filter.clone(),
            )
        }
        None => (None, ConnState::Disconnected, Vec::new(), Vec::new()),
    };
    let active_context = active_tab.map(|t| t.context.clone());
    let new_window_target = active_tab.and_then(|tab| match &tab.conn {
        ConnState::Connected { conn }
            if !tab.view_tabs.is_empty() && !tab.split_tabs.as_ref().is_some_and(Vec::is_empty) =>
        {
            Some((
                tab.id,
                tab.context.clone(),
                conn.clone(),
                tab.detached_views(),
                tab.namespaces.clone(),
                tab.ns_filter.clone(),
                tab.discovery.clone(),
            ))
        }
        _ => None,
    });
    let new_window_enabled = new_window_target.is_some();
    let desktop = dioxus::desktop::use_window();
    let open_new_window = {
        let desktop = desktop.clone();
        let tabs = tabs;
        move |_| {
            let Some((source_tab_id, context, conn, views, namespaces, ns_filter, discovery)) =
                new_window_target.clone()
            else {
                return;
            };
            let transferred_views = views.clone();
            let view_title = if views.left.is_some() {
                "Split view".to_string()
            } else {
                views.right.active.title()
            };
            let title = format!("Podscope — {context} — {view_title}");
            let dom = VirtualDom::new_with_props(
                DetachedPageWindow,
                DetachedPageWindowProps {
                    context,
                    source_tab_id,
                    conn,
                    views,
                    namespaces,
                    ns_filter,
                    discovery,
                },
            );
            let window = crate::app_window(&title)
                .with_inner_size(dioxus::desktop::LogicalSize::new(1080.0, 760.0))
                .with_min_inner_size(dioxus::desktop::LogicalSize::new(640.0, 400.0));
            let config = crate::desktop_config(window);
            let desktop = desktop.clone();
            let mut tabs = tabs;
            spawn(async move {
                if desktop.new_window(dom, config).try_resolve().await.is_ok() {
                    if let Some(tab) = tabs.write().iter_mut().find(|tab| tab.id == source_tab_id) {
                        if tab.detached_views() == transferred_views {
                            tab.detach_view_groups();
                        }
                    }
                }
            });
        }
    };

    // Ask AI drawer inputs: the client only exists while connected; the
    // drawer itself stays mounted (hidden) once opened.
    let ask_enabled = matches!(
        active_tab.map(|t| &t.conn),
        Some(ConnState::Connected { .. })
    );
    let ask_conn: Option<ClusterConn> = match active_tab {
        Some(t) => match &t.conn {
            ConnState::Connected { conn } => Some(conn.clone()),
            _ => None,
        },
        None => None,
    };
    let ask_context = active_tab.map(|t| t.context.clone()).unwrap_or_default();
    let ask_namespaces = active_tab.map(|t| t.namespaces.clone()).unwrap_or_default();
    let ask_nav_history = active_tab
        .map(|t| t.nav_history.clone())
        .unwrap_or_default();
    let ask_open_value = ask_open();
    let ask_seed_value = ask_seed();
    let ask_ever_opened_value = ask_ever_opened();
    let background_prompt_shortcuts = ai_settings.prompt_shortcuts.clone();
    let has_active_ai_run = active_ai_run_count() > 0;
    let background_run_enabled =
        ask_enabled && ai::is_configured(&ai_settings) && !has_active_ai_run;
    let background_prompt_disabled_reason = if !ask_enabled {
        "Connect to a cluster before starting a background AI run.".to_string()
    } else if !ai::is_configured(&ai_settings) {
        "Configure an AI provider before starting a background run.".to_string()
    } else if has_active_ai_run {
        "An AI run is already active. Stop it before starting another.".to_string()
    } else {
        String::new()
    };
    let run_background_prompt = {
        let mut background_prompt_open = background_prompt_open;
        let mut background_prompt_request = background_prompt_request;
        let mut ask_ever_opened = ask_ever_opened;
        let mut ask_next_id = ask_next_id;
        move |prompt: String| {
            let prompt = prompt.trim().to_string();
            if prompt.is_empty() || !background_run_enabled {
                return;
            }
            ask_next_id.set(ask_next_id() + 1);
            background_prompt_request.set(Some(AskAiRequest {
                id: ask_next_id(),
                message: prompt,
                instruction: None,
                resource: None,
            }));
            ask_ever_opened.set(true);
            background_prompt_open.set(false);
        }
    };
    let save_background_prompt = {
        let mut background_prompts = background_prompts;
        let mut hotbar_slots = hotbar_slots;
        move |(selected_id, label, prompt, pin): (Option<String>, String, String, bool)| {
            let label = label.trim().to_string();
            let prompt = prompt.trim().to_string();
            if label.is_empty() || prompt.is_empty() {
                return;
            }
            let mut ai_settings = settings::load_ai();
            let existing = selected_id
                .as_deref()
                .and_then(|id| {
                    ai_settings
                        .background_prompts
                        .iter()
                        .find(|item| item.id == id)
                })
                .or_else(|| {
                    ai_settings
                        .background_prompts
                        .iter()
                        .find(|item| item.label == label)
                });
            let id = existing.map(|item| item.id.clone()).unwrap_or_else(|| {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_nanos())
                    .unwrap_or_default();
                format!("cmd-{stamp:x}")
            });
            let saved = BackgroundPrompt {
                id: id.clone(),
                label,
                prompt,
            };
            if let Some(item) = ai_settings
                .background_prompts
                .iter_mut()
                .find(|item| item.id == id)
            {
                *item = saved;
            } else {
                ai_settings.background_prompts.push(saved);
            }
            settings::save_ai(&ai_settings);
            background_prompts.set(ai_settings.background_prompts.clone());

            if pin {
                let key = format!("background-prompt:{id}");
                let mut slots = hotbar_slots.read().clone();
                if settings::pin_hotbar_command(&mut slots, key) {
                    hotbar_slots.set(slots.clone());
                    settings::save_hotbar_slots(&slots);
                }
            }
        }
    };
    let delete_background_prompt = {
        let mut background_prompts = background_prompts;
        let mut hotbar_slots = hotbar_slots;
        move |id: String| {
            let mut ai_settings = settings::load_ai();
            ai_settings.background_prompts.retain(|item| item.id != id);
            settings::save_ai(&ai_settings);
            background_prompts.set(ai_settings.background_prompts.clone());
            let key = format!("background-prompt:{id}");
            let mut slots = hotbar_slots.read().clone();
            slots.iter_mut().for_each(|slot| {
                if slot.as_deref() == Some(key.as_str()) {
                    *slot = None;
                }
            });
            while slots.last().is_some_and(Option::is_none) {
                slots.pop();
            }
            hotbar_slots.set(slots.clone());
            settings::save_hotbar_slots(&slots);
        }
    };
    let run_hotbar_prompt = {
        let prompts = background_prompts;
        let mut run = run_background_prompt;
        move |id: String| {
            if let Some(prompt) = prompts.read().iter().find(|item| item.id == id) {
                run(prompt.prompt.clone());
            }
        }
    };

    // Dock inputs: only the front context's tabs are visible; the active tab
    // falls back to the first visible one when its own is gone. The panel is
    // rendered only while at least one tab is visible.
    let dock_visible: Vec<DockTab> = dock_tabs
        .read()
        .iter()
        .filter(|t| active_context.as_ref() == Some(&t.context))
        .cloned()
        .collect();
    let dock_panes: Vec<(DockTab, Option<ClusterConn>)> = dock_tabs
        .read()
        .iter()
        .map(|dock_tab| {
            let tabs = tabs.read();
            let conn = tabs.iter().find(|t| t.context == dock_tab.context);
            let conn = conn.and_then(|t| match &t.conn {
                ConnState::Connected { conn } => Some(conn.clone()),
                _ => None,
            });
            (dock_tab.clone(), conn)
        })
        .collect();
    let dock_active: Option<DockTab> = dock_active_id
        .read()
        .and_then(|id| dock_visible.iter().find(|t| t.id == id).cloned())
        .or_else(|| dock_visible.first().cloned());
    let dock_height_value = dock_height();

    let theme_attr = match theme() {
        Theme::Dark => "dark",
        Theme::Light => "light",
    };

    // Plain data for the remove-cluster dialog, rebuilt from the current
    // kubeconfig state each render (None when no context is targeted).
    let remove_dialog = remove_target.read().clone().and_then(|name| {
        let ctx = ctx_list.iter().find(|c| c.name == name)?;
        // Which file holds the context, and is it one of the app's own
        // (pasted) kubeconfigs? That decides the dialog's wording.
        let internal_dir = settings::kubeconfigs_dir();
        let source_path = ctx.file.clone();
        let internal = internal_dir.is_some_and(|dir| source_path.starts_with(dir));
        let is_current = k8s::file_current_context(&source_path).as_deref() == Some(name.as_str());
        // Other contexts stored in the same file (the dropdown options).
        let other_contexts: Vec<String> = ctx_list
            .iter()
            .filter(|c| c.name != name)
            .filter(|c| c.file == ctx.file)
            .map(|c| c.name.clone())
            .collect();
        Some(RemoveTarget {
            context: name,
            source_label: source_path.to_string_lossy().to_string(),
            internal,
            is_current,
            other_contexts,
        })
    });

    rsx! {
        style { {STYLE} }
        div {
            class: "app-shell",
            "data-theme": "{theme_attr}",
            onkeydown: on_app_keydown,
            TopBar {
                page: active_tab.and_then(|t| t.open_page().cloned()),
                split_active: active_tab.is_some_and(|t| t.split_page.is_some()),
                context: bar_context.clone(),
                tabs: tab_views,
                hotbar_commands,
                hotbar_bank: hotbar_bank_value,
                hotbar_bank_count,
                hotbar_dragged,
                is_page_pinned,
                theme: theme(),
                on_select_tab: select_tab,
                on_close_tab: close_tab,
                on_close_other_tab: close_other_tabs,
                on_close_tabs_left: close_tabs_left,
                on_close_tabs_right: close_tabs_right,
                on_close_all_tabs: close_all_tabs,
                on_open_palette: open_palette,
                on_hotbar_page: select_page,
                on_hotbar_prompt: run_hotbar_prompt,
                on_change_hotbar_bank: change_hotbar_bank,
                on_drop_hotbar_page: drop_hotbar_page,
                on_unpin: toggle_hotbar_page,
                on_toggle_theme: toggle_theme,
                on_toggle_split: toggle_split,
                on_open_new_window: open_new_window,
                new_window_enabled,
                on_ask_ai: open_ask,
                ask_enabled: ask_enabled,
                // The cluster menu handlers are shared with the sidebar
                // (they only capture Copy signals, so cloning is cheap).
                on_cluster_settings: open_cluster_settings,
                on_remove_cluster: open_remove,
                on_pick_color: open_color_picker,
                on_reset_color: reset_color,
            }
            div { class: "main",
                for sidebar_key in [active_context.clone().unwrap_or_default()] {
                    Sidebar {
                        key: "{sidebar_key}",
                        contexts: ctx_list.clone(),
                        cluster_dots: cluster_dots.clone(),
                        prefs: prefs_map.clone(),
                        active_context: active_context.clone(),
                        page: active_tab.and_then(|t| t.open_page().cloned()),
                        discovery: discovery_entries.clone(),
                        discovering,
                        problems: problems(),
                        on_select_context: select_context,
                        on_select_page: select_page,
                        hotbar_dragged,
                        on_cluster_settings: open_cluster_settings,
                        on_remove_cluster: open_remove,
                        on_pick_color: open_color_picker,
                        on_reset_color: reset_color,
                        on_paste_kubeconfig: open_paste,
                        on_add_from_filesystem: add_from_filesystem,
                        on_forget_file: forget_file,
                    }
                }
                div { class: "content-col",
                    div { class: "content", {content} }
                    // Bottom dock: hidden entirely when the front context has
                    // no dock tabs;
                    // minimized it collapses to a thin bar with the "Open"
                    // chevron.
                    if !dock_visible.is_empty() && dock_minimized() {
                        DockMinimizedBar { on_open: dock_unminimize }
                    }
                    if !dock_panes.is_empty() {
                        DockPanel {
                            hidden: dock_visible.is_empty() || dock_minimized(),
                            tabs: dock_visible,
                            active: dock_active,
                            panes: dock_panes,
                            height: dock_height_value,
                            on_activate: dock_activate,
                            on_close_tab: dock_close_tab,
                            on_minimize: dock_minimize,
                            on_dock_action: dock_menu_action,
                            on_resize: dock_resize,
                        }
                    }
                }
                if ask_ever_opened_value {
                    AiChatDrawer {
                        open: ask_open_value,
                        conn: ask_conn,
                        context: ask_context,
                        namespaces: ask_namespaces,
                        nav_history: ask_nav_history,
                        seed: ask_seed_value,
                        background_request: background_prompt_request(),
                        prompt_shortcut_request: prompt_shortcut_request(),
                        on_close: {
                            let mut ask_open = ask_open;
                            move |_| ask_open.set(false)
                        },
                    }
                }
            }
            StatusBar {
                context: bar_context,
                conn: bar_conn,
                namespaces: bar_namespaces,
                ns_filter: bar_ns_filter,
                on_namespace: select_namespace,
            }
            if palette_open_value {
                CommandPalette {
                    contexts: palette_contexts,
                    discovery: palette_discovery,
                    theme: theme(),
                    pinned_page_ids,
                    shortcuts: keyboard_shortcuts.read().clone(),
                    hotbar_dragged,
                    on_toggle_pin: toggle_hotbar_page,
                    on_set_shortcut: set_keyboard_shortcut,
                    on_run: palette_run,
                    on_close: palette_close,
                }
            }
            if background_prompt_open() {
                BackgroundPromptModal {
                    shortcuts: background_prompt_shortcuts,
                    commands: background_prompts_value,
                    enabled: background_run_enabled,
                    disabled_reason: background_prompt_disabled_reason,
                    on_run: run_background_prompt,
                    on_save_command: save_background_prompt,
                    on_delete_command: delete_background_prompt,
                    on_cancel: move |_| background_prompt_open.set(false),
                }
            }
            // Cluster-management dialogs (Phase 11).
            if paste_open() {
                PasteKubeconfigDialog {
                    sync_folder: settings::kubeconfigs_dir()
                        .map(|d| d.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    error: paste_error(),
                    on_close: {
                        let mut paste_open = paste_open;
                        move |_| paste_open.set(false)
                    },
                    on_add: add_pasted,
                }
            }
            if let Some(target) = remove_dialog.clone() {
                RemoveClusterDialog {
                    target,
                    error: remove_error(),
                    on_close: close_remove,
                    on_remove: do_remove,
                }
            }
            if let Some(name) = settings_context() {
                ClusterSettingsDialog {
                    context: name.clone(),
                    display_name: prefs_map.get(&name).and_then(|p| p.display_name.clone()),
                    color: prefs_map.get(&name).and_then(|p| p.color.clone()),
                    on_close: close_cluster_settings,
                    on_rename: rename_cluster,
                    // Commits against the context this settings dialog is open
                    // for (settings_context), not the standalone color picker.
                    on_color: {
                        move |color: Option<String>| {
                            let Some(name) = settings_context.read().clone() else {
                                return;
                            };
                            apply_pref(cluster_prefs, name, |p| p.color = color);
                        }
                    },
                }
            }
            if let Some(name) = color_context() {
                IconColorDialog {
                    color: prefs_map.get(&name).and_then(|p| p.color.clone()),
                    on_close: close_color_picker,
                    on_pick: {
                        move |color: String| {
                            let Some(name) = color_context.read().clone() else {
                                return;
                            };
                            apply_pref(cluster_prefs, name, |p| p.color = Some(color));
                        }
                    },
                    on_reset: {
                        move |_| {
                            let Some(name) = color_context.read().clone() else {
                                return;
                            };
                            apply_pref(cluster_prefs, name, |p| p.color = None);
                        }
                    },
                }
            }
            if split_drag().is_some() {
                div {
                    class: "main-view-split-overlay",
                    onmousemove: on_split_resize_move,
                    onmouseup: on_split_resize_end,
                }
            }
            ContextMenu {}
            Notices {}
            crate::ui::update::UpdateCard {}
        }
    }
}

#[cfg(test)]
mod split_view_tests {
    use super::{
        choose_active_cluster, close_view_tabs, dock_tabs_to_close, restore_view_request,
        ConnState, CrashGuard, DetachedPageGroup, DetachedViewState, Page, PageIdentityBoundary,
        RestoreViewRequest, Tab, ViewCloseAction,
    };
    use dioxus::prelude::*;
    use std::{cell::Cell, rc::Rc};

    #[test]
    fn resource_identities_round_trip_and_exclude_non_resource_pages() {
        let pages = [
            Page::Pods,
            Page::Deployments,
            Page::StatefulSets,
            Page::DaemonSets,
            Page::ReplicaSets,
            Page::Jobs,
            Page::CronJobs,
            Page::HPAs,
            Page::ConfigMaps,
            Page::Secrets,
            Page::Services,
            Page::Ingresses,
            Page::PersistentVolumes,
            Page::PersistentVolumeClaims,
            Page::Nodes,
            Page::Events,
            Page::Generic("example.io/v1/Widget".to_string()),
        ];
        for page in pages {
            assert_eq!(Page::from(page.resource_kind().unwrap()), page);
        }
        for page in [
            Page::Overview,
            Page::Metrics,
            Page::CostMonitoring,
            Page::HelmReleases,
            Page::PortForwards,
        ] {
            assert_eq!(page.resource_kind(), None);
        }
        assert_eq!(
            Page::Flux(crate::flux::FluxView::Dashboard).resource_kind(),
            None
        );
        assert_eq!(
            Page::ExternalSecrets(crate::eso::EsoView::Dashboard).resource_kind(),
            None
        );
    }

    #[component]
    fn LifecycleProbe(mounts: Rc<Cell<usize>>, drops: Rc<Cell<usize>>) -> Element {
        use_hook(move || mounts.set(mounts.get() + 1));
        use_drop(move || drops.set(drops.get() + 1));
        rsx! { div { "page content" } }
    }

    #[component]
    fn LifecycleTestApp(
        selection: Rc<Cell<u8>>,
        mounts: Rc<Cell<usize>>,
        drops: Rc<Cell<usize>>,
    ) -> Element {
        let page = match selection.get() {
            0 => Page::Nodes,
            1 => Page::Pods,
            2 => Page::Deployments,
            3 => Page::Generic("one/v1/Widget".to_string()),
            _ => Page::Generic("two/v1/Widget".to_string()),
        };
        rsx! {
            PageIdentityBoundary { pane_key: "test-pane".to_string(), page,
                LifecycleProbe { mounts, drops }
            }
        }
    }

    #[component]
    fn CrashingPart(crash: Rc<Cell<bool>>) -> Element {
        assert!(!crash.get(), "crash requested by the test");
        rsx! { "part" }
    }

    #[component]
    fn CrashTestApp(
        crash: Rc<Cell<bool>>,
        mounts: Rc<Cell<usize>>,
        drops: Rc<Cell<usize>>,
    ) -> Element {
        rsx! {
            LifecycleProbe { mounts, drops }
            CrashGuard { CrashingPart { crash } }
        }
    }

    #[test]
    fn a_crash_leaves_the_rest_of_the_window_alone() {
        let crash = Rc::new(Cell::new(true));
        let mounts = Rc::new(Cell::new(0));
        let drops = Rc::new(Cell::new(0));
        let mut dom = VirtualDom::new_with_props(
            CrashTestApp,
            CrashTestAppProps {
                crash,
                mounts: mounts.clone(),
                drops: drops.clone(),
            },
        );
        dom.rebuild_in_place();
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        assert_eq!((mounts.get(), drops.get()), (1, 0));
    }

    #[test]
    fn page_identity_remounts_state_when_switching_resource_kind() {
        let selection = Rc::new(Cell::new(0));
        let mounts = Rc::new(Cell::new(0));
        let drops = Rc::new(Cell::new(0));
        let mut dom = VirtualDom::new_with_props(
            LifecycleTestApp,
            LifecycleTestAppProps {
                selection: selection.clone(),
                mounts: mounts.clone(),
                drops: drops.clone(),
            },
        );
        dom.rebuild_in_place();
        assert_eq!(mounts.get(), 1);
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        assert_eq!(mounts.get(), 1, "same page must retain its state");
        assert_eq!(drops.get(), 0);
        selection.set(1);
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        assert_eq!(mounts.get(), 2, "Pods must not reuse Nodes state");
        assert_eq!(drops.get(), 1, "the Nodes component must be dropped");
        selection.set(2);
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        assert_eq!(mounts.get(), 3, "Deployments must not reuse Pods state");
        selection.set(3);
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        assert_eq!(mounts.get(), 4);
        selection.set(4);
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        assert_eq!(
            mounts.get(),
            5,
            "resources with the same title need distinct state"
        );
        selection.set(0);
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        assert_eq!(mounts.get(), 6, "returning to Nodes starts a fresh watcher");
    }

    #[test]
    fn bulk_close_view_tabs_preserves_target_and_all_can_be_empty() {
        let pages = vec![Page::Overview, Page::Pods, Page::Nodes, Page::Deployments];
        let run = |action| {
            let mut list = pages.clone();
            let mut active = Page::Overview;
            close_view_tabs(&mut list, &mut active, &Page::Nodes, action);
            (list, active)
        };
        assert_eq!(
            run(ViewCloseAction::Others),
            (vec![Page::Nodes], Page::Nodes)
        );
        assert_eq!(
            run(ViewCloseAction::Left),
            (vec![Page::Nodes, Page::Deployments], Page::Nodes)
        );
        assert_eq!(
            run(ViewCloseAction::Right),
            (vec![Page::Overview, Page::Pods, Page::Nodes], Page::Nodes)
        );
        assert!(run(ViewCloseAction::All).0.is_empty());
        let mut list = pages.clone();
        let mut active = Page::Pods;
        close_view_tabs(&mut list, &mut active, &Page::Events, ViewCloseAction::All);
        assert_eq!(
            list, pages,
            "a stale menu target must not close unrelated tabs"
        );
    }

    #[test]
    fn a_separate_window_loses_the_side_without_tabs() {
        let group = |pages: &[Page]| DetachedPageGroup {
            pages: pages.to_vec(),
            active: pages.first().cloned().unwrap_or(Page::Overview),
        };
        let after = |right: &[Page], left: Option<&[Page]>| {
            let (mut right, mut left) = (group(right), left.map(group));
            super::drop_empty_group(&mut right, &mut left);
            (right.pages, left.map(|left| left.pages))
        };
        let (pods, nodes) = ([Page::Pods], [Page::Nodes]);
        assert_eq!(
            after(&pods, Some(&nodes)),
            (pods.to_vec(), Some(nodes.to_vec()))
        );
        assert_eq!(after(&pods, Some(&[])), (pods.to_vec(), None));
        assert_eq!(after(&[], Some(&nodes)), (nodes.to_vec(), None));
        assert_eq!(after(&[], Some(&[])), (Vec::new(), None));
        assert_eq!(after(&[], None), (Vec::new(), None));
    }

    #[test]
    fn closing_a_tab_shows_its_neighbour() {
        let mut pages = vec![Page::Pods, Page::Nodes, Page::Events];
        let mut active = Page::Nodes;
        super::close_view_tab(&mut pages, &mut active, &Page::Nodes);
        assert_eq!(active, Page::Events);
        super::close_view_tab(&mut pages, &mut active, &Page::Events);
        assert_eq!((active, pages), (Page::Pods, vec![Page::Pods]));
    }

    #[test]
    fn empty_detached_group_stays_empty_when_restored() {
        let mut tab = tab();
        tab.restore_view_groups(DetachedViewState {
            right: DetachedPageGroup {
                pages: Vec::new(),
                active: Page::Nodes,
            },
            left: None,
            split_ratio: 0.5,
            split_active_right: true,
        });
        assert!(tab.view_tabs.is_empty());
        tab.set_active_page(Page::Pods);
        assert_eq!(tab.view_tabs, vec![Page::Pods]);
        assert_eq!(tab.previous_page, None);
    }

    #[test]
    fn closing_a_split_group_does_not_resurrect_stale_pages() {
        let mut tab = tab();
        tab.view_tabs = vec![Page::Pods, Page::Nodes];
        tab.page = Page::Nodes;
        tab.toggle_split();
        let left = tab.split_page.clone().unwrap();
        close_view_tabs(
            tab.split_tabs.as_mut().unwrap(),
            tab.split_page.as_mut().unwrap(),
            &left,
            ViewCloseAction::All,
        );
        tab.split_active_right = false;
        tab.toggle_split();
        assert_eq!(tab.view_tabs, vec![Page::Nodes]);
        assert_eq!(tab.page, Page::Nodes);
        close_view_tabs(
            &mut tab.view_tabs,
            &mut tab.page,
            &Page::Nodes,
            ViewCloseAction::All,
        );
        tab.toggle_split();
        assert!(tab.split_page.is_none());
        tab.set_active_page(Page::Events);
        assert_eq!(tab.view_tabs, vec![Page::Events]);
    }

    #[test]
    fn dock_bulk_close_actions_keep_the_active_tab_when_expected() {
        use crate::ui::dock::{DockMenuAction as Action, DockTab, DockTabKind};
        let make = |id| DockTab {
            id,
            context: "home".into(),
            kind: DockTabKind::Logs,
            namespace: "default".into(),
            target: format!("pod-{id}"),
            kind_label: String::new(),
            container: None,
        };
        let tabs = vec![make(1), make(2), make(3), make(4)];
        assert_eq!(
            dock_tabs_to_close(&tabs, Some(2), Action::CloseAllOthers),
            vec![1, 3, 4]
        );
        assert_eq!(
            dock_tabs_to_close(&tabs, Some(2), Action::CloseLeft),
            vec![1]
        );
        assert_eq!(
            dock_tabs_to_close(&tabs, Some(2), Action::CloseRight),
            vec![3, 4]
        );
        assert_eq!(dock_tabs_to_close(&tabs, Some(2), Action::Close), vec![2]);
        assert_eq!(
            dock_tabs_to_close(&tabs, None, Action::CloseAllOthers),
            Vec::<u64>::new()
        );
    }

    #[test]
    fn cluster_profile_prefers_saved_context_then_kubeconfig_fallback() {
        let context = |name: &str| crate::k8s::ContextInfo {
            name: name.into(),
            namespace: None,
            server: None,
            source: None,
            file: "config".into(),
        };
        let contexts = vec![context("dev"), context("home")];
        assert_eq!(
            choose_active_cluster(Some("home".into()), Some("dev".into()), &contexts).as_deref(),
            Some("home")
        );
        assert_eq!(
            choose_active_cluster(Some("deleted".into()), Some("dev".into()), &contexts).as_deref(),
            Some("dev")
        );
        assert_eq!(
            choose_active_cluster(None, None, &contexts).as_deref(),
            Some("dev")
        );
        assert_eq!(choose_active_cluster(None, None, &[]), None);
    }

    fn tab() -> Tab {
        Tab {
            id: 1,
            context: "kind-dev".to_string(),
            conn: ConnState::Disconnected,
            namespaces: Vec::new(),
            ns_filter: Vec::new(),
            page: Page::Pods,
            view_tabs: vec![Page::Pods],
            split_page: None,
            split_tabs: None,
            split_ratio: 0.5,
            split_active_right: true,
            previous_page: Some(Page::Overview),
            nav_history: vec!["Overview".to_string(), "Pods".to_string()],
            discovery: Vec::new(),
            discovery_done: false,
        }
    }

    #[test]
    fn split_keeps_active_page_right_and_focus_changes_target() {
        let mut tab = tab();
        tab.toggle_split();
        assert_eq!(tab.split_page, Some(Page::Overview));
        assert_eq!(tab.active_page(), &Page::Pods);
        tab.split_active_right = false;
        assert_eq!(tab.active_page(), &Page::Overview);
        tab.set_active_page(Page::Services);
        assert_eq!(tab.split_page, Some(Page::Services));
        assert_eq!(tab.page, Page::Pods);
    }

    #[test]
    fn closing_left_focused_split_preserves_that_page() {
        let mut tab = tab();
        tab.toggle_split();
        tab.split_active_right = false;
        tab.toggle_split();
        assert!(tab.split_page.is_none());
        assert_eq!(tab.page, Page::Overview);
        assert!(tab.split_active_right);
    }

    #[test]
    fn the_last_view_tab_can_be_closed_and_opened_again() {
        let mut tab = tab();
        tab.set_active_page(Page::Services);
        tab.close_view_page(true, &Page::Services);
        assert_eq!(tab.open_page(), Some(&Page::Pods));
        tab.close_view_page(true, &Page::Pods);
        assert!(tab.view_tabs.is_empty());
        assert_eq!(tab.open_page(), None);
        tab.set_active_page(Page::Pods);
        assert_eq!(tab.view_tabs, vec![Page::Pods]);
        assert_eq!(tab.open_page(), Some(&Page::Pods));
    }

    #[test]
    fn closing_the_last_tab_of_a_side_ends_the_split() {
        for right in [true, false] {
            let mut tab = tab();
            tab.set_active_page(Page::Services);
            tab.toggle_split();
            tab.split_active_right = right;
            // Pods is on the left and Services on the right.
            let (closed, left) = if right {
                (Page::Services, Page::Pods)
            } else {
                (Page::Pods, Page::Services)
            };
            tab.close_view_page(right, &closed);
            assert!(tab.split_page.is_none() && tab.split_tabs.is_none());
            assert_eq!(tab.view_tabs, vec![left.clone()]);
            assert_eq!(tab.open_page(), Some(&left));
        }
    }

    #[test]
    fn view_tabs_are_kept_per_group_and_move_between_groups() {
        let mut tab = tab();
        tab.set_active_page(Page::Services);
        assert_eq!(tab.view_tabs, vec![Page::Pods, Page::Services]);
        tab.toggle_split();
        assert_eq!(tab.split_tabs, Some(vec![Page::Pods]));
        assert_eq!(tab.view_tabs, vec![Page::Services]);

        tab.activate_view_page(false, Page::Pods);
        tab.set_active_page(Page::Overview);
        tab.move_view_page(&Page::Pods, false, true);
        assert_eq!(tab.split_tabs, Some(vec![Page::Overview]));
        assert_eq!(tab.view_tabs, vec![Page::Services, Page::Pods]);
        assert_eq!(tab.active_page(), &Page::Pods);

        tab.move_view_page(&Page::Pods, true, false);
        assert_eq!(tab.split_page, Some(Page::Pods));
        assert_eq!(tab.active_page(), &Page::Pods);
    }

    fn detached_state() -> DetachedViewState {
        DetachedViewState {
            right: DetachedPageGroup {
                pages: vec![Page::Pods, Page::Services],
                active: Page::Services,
            },
            left: Some(DetachedPageGroup {
                pages: vec![Page::Overview, Page::Deployments],
                active: Page::Deployments,
            }),
            split_ratio: 0.42,
            split_active_right: false,
        }
    }

    #[test]
    fn detaching_and_restoring_a_split_preserves_both_groups_and_selection() {
        let mut source = tab();
        source.set_active_page(Page::Services);
        source.toggle_split();
        source.activate_view_page(false, Page::Deployments);
        source.activate_view_page(true, Page::Events);
        source.split_ratio = 0.42;
        source.split_active_right = false;

        let state = source.detached_views();
        assert_eq!(state.right.pages, vec![Page::Services, Page::Events]);
        assert_eq!(state.right.active, Page::Events);
        let left = state.left.as_ref().unwrap();
        assert_eq!(left.pages, vec![Page::Pods, Page::Deployments]);
        assert_eq!(left.active, Page::Deployments);

        source.detach_view_groups();
        assert_eq!(source.view_tabs, vec![Page::Overview]);
        assert_eq!(source.split_tabs, Some(vec![Page::Overview]));

        source.restore_view_groups(state);
        assert_eq!(source.view_tabs, vec![Page::Services, Page::Events]);
        assert_eq!(source.page, Page::Events);
        assert_eq!(source.split_tabs, Some(vec![Page::Pods, Page::Deployments]));
        assert_eq!(source.split_page, Some(Page::Deployments));
        assert_eq!(source.split_ratio, 0.42);
        assert!(!source.split_active_right);
    }

    #[test]
    fn detached_split_restores_into_a_new_context_tab_if_source_was_closed() {
        let mut tabs = Vec::new();
        let index = restore_view_request(
            &mut tabs,
            RestoreViewRequest {
                tab_id: 7,
                context: "kind-dev".to_string(),
                conn: None,
                namespaces: vec!["default".to_string()],
                ns_filter: vec!["default".to_string()],
                discovery: Vec::new(),
                views: detached_state(),
            },
        );
        assert_eq!(index, 0);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].context, "kind-dev");
        assert_eq!(tabs[0].page, Page::Services);
        assert_eq!(tabs[0].view_tabs, vec![Page::Pods, Page::Services]);
        assert_eq!(tabs[0].split_page, Some(Page::Deployments));
        assert_eq!(
            tabs[0].split_tabs,
            Some(vec![Page::Overview, Page::Deployments])
        );
        assert!(!tabs[0].split_active_right);
        assert_eq!(tabs[0].namespaces, vec!["default"]);
    }

    #[test]
    fn detached_split_restores_to_an_existing_cluster_tab() {
        let mut tabs = vec![tab()];
        let index = restore_view_request(
            &mut tabs,
            RestoreViewRequest {
                tab_id: 1,
                context: "kind-dev".to_string(),
                conn: None,
                namespaces: Vec::new(),
                ns_filter: Vec::new(),
                discovery: Vec::new(),
                views: detached_state(),
            },
        );
        assert_eq!(index, 0);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].view_tabs, vec![Page::Pods, Page::Services]);
        assert_eq!(tabs[0].page, Page::Services);
        assert_eq!(
            tabs[0].split_tabs,
            Some(vec![Page::Overview, Page::Deployments])
        );
        assert_eq!(tabs[0].split_page, Some(Page::Deployments));
    }
}
