//! Open clusters, their view tabs, and the groups shown in separate windows.

use std::sync::Mutex;

use crate::discovery::NavEntry;
use crate::k8s::ClusterConn;
use crate::page::Page;
use tokio::sync::Notify;

/// Connection state of one cluster tab.
#[derive(Clone, PartialEq)]
pub enum ConnState {
    Disconnected,
    Connecting,
    Connected { conn: crate::k8s::ClusterConn },
    Failed(String),
}

#[derive(Clone, PartialEq)]
pub struct DetachedPageGroup {
    pub pages: Vec<Page>,
    pub active: Page,
}

#[derive(Clone, PartialEq)]
pub struct DetachedViewState {
    pub right: DetachedPageGroup,
    pub left: Option<DetachedPageGroup>,
    pub split_ratio: f64,
    pub split_active_right: bool,
}

pub fn normalize_detached_group(mut group: DetachedPageGroup) -> DetachedPageGroup {
    if !group.pages.is_empty() && !group.pages.contains(&group.active) {
        group.pages.push(group.active.clone());
    }
    group
}

impl DetachedViewState {
    fn group(&mut self, is_right: bool) -> Option<&mut DetachedPageGroup> {
        if is_right {
            Some(&mut self.right)
        } else {
            self.left.as_mut()
        }
    }

    /// Shows a page on one side, in a new tab if it has none there.
    pub fn show(&mut self, is_right: bool, page: Page) {
        let Some(group) = self.group(is_right) else {
            return;
        };
        if !group.pages.contains(&page) {
            group.pages.push(page.clone());
        }
        group.active = page;
        self.split_active_right = is_right;
    }

    /// Closes one tab, or several around it. Returns whether any are left: a
    /// separate window has no sidebar, so it has no use without tabs.
    pub fn close(&mut self, is_right: bool, page: &Page, action: Option<ViewCloseAction>) -> bool {
        let Some(group) = self.group(is_right) else {
            return true;
        };
        match action {
            Some(action) => close_view_tabs(&mut group.pages, &mut group.active, page, action),
            None => close_view_tab(&mut group.pages, &mut group.active, page),
        }
        drop_empty_group(&mut self.right, &mut self.left);
        self.split_active_right = is_right || self.left.is_none();
        !self.right.pages.is_empty()
    }

    /// The title of the separate window with these tabs.
    pub fn window_title(&self, context: &str) -> String {
        let view = match self.left {
            Some(_) => "Split view".to_string(),
            None => self.right.active.title(),
        };
        format!("Podscope — {context} — {view}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewCloseAction {
    All,
    Others,
    Left,
    Right,
}

/// What a tab says when the mouse rests on it.
pub fn view_tab_tip(title: &str) -> String {
    format!("{title} · Right-click for tab actions")
}

pub const CLOSE_VIEW_TAB: &str = "Close view tab";

/// The menu of the tab at `place` among `count` tabs.
pub fn view_tab_menu(place: usize, count: usize) -> Vec<(&'static str, ViewCloseAction)> {
    use ViewCloseAction::{All, Left, Others, Right};
    let entries = [
        ("Close All Tabs", All, true),
        ("Close Other Tabs", Others, count > 1),
        ("Close Tabs to the Left", Left, place > 0),
        ("Close Tabs to the Right", Right, place + 1 < count),
    ];
    let entries = entries.into_iter().filter(|(_, _, is_there)| *is_there);
    entries.map(|(label, action, _)| (label, action)).collect()
}

/// What the sides of a split view are called.
pub fn side_name(is_right: bool) -> &'static str {
    match is_right {
        true => "Right side",
        false => "Left side",
    }
}

/// The bar between them.
pub const SPLITTER: &str = "Resize split panes";
pub const SPLITTER_TIP: &str = "Drag to resize panes; use the arrow keys to adjust";
/// How far an arrow key moves it.
pub const SPLITTER_STEP: f64 = 0.05;

/// The button of a separate window that gives its tabs back.
pub const RESTORE: &str = "Restore to Main Window";
pub const RESTORE_TIP: &str = "Move these tabs back to the main window";

pub fn window_problem(error: impl std::fmt::Display) -> String {
    format!("The window did not open: {error}")
}

/// Apply a bulk action to the right-clicked tab's group. An empty group is
/// allowed; navigating to a page opens a new tab in it.
pub fn close_view_tabs(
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
pub fn close_view_tab(pages: &mut Vec<Page>, active: &mut Page, page: &Page) {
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
pub fn drop_empty_group(right: &mut DetachedPageGroup, left: &mut Option<DetachedPageGroup>) {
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
    pub fn new(context: String) -> Self {
        Self {
            id: next_tab_id(),
            context,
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
        }
    }

    pub fn connection(&self) -> Option<&ClusterConn> {
        match &self.conn {
            ConnState::Connected { conn } => Some(conn),
            _ => None,
        }
    }

    /// Goes to a page and remembers that, for Ask AI.
    pub fn visit(&mut self, page: Page) {
        let title = page.title();
        self.set_active_page(page);
        if self.nav_history.last() != Some(&title) {
            self.nav_history.push(title);
            if self.nav_history.len() > 50 {
                self.nav_history.remove(0);
            }
        }
    }

    pub fn set_split_ratio(&mut self, ratio: f64) {
        self.split_ratio = ratio.clamp(0.2, 0.8);
    }

    pub fn can_separate(&self) -> bool {
        let has_empty_side =
            self.view_tabs.is_empty() || self.split_tabs.as_ref().is_some_and(Vec::is_empty);
        self.connection().is_some() && !has_empty_side
    }

    /// What a window of their own needs for these pages.
    pub fn separate_window(&self) -> Option<SeparateWindow> {
        let conn = self.connection().filter(|_| self.can_separate())?;
        Some(SeparateWindow {
            tab_id: self.id,
            context: self.context.clone(),
            conn: conn.clone(),
            namespaces: self.namespaces.clone(),
            ns_filter: self.ns_filter.clone(),
            discovery: self.discovery.clone(),
            views: self.detached_views(),
        })
    }

    pub fn active_page(&self) -> &Page {
        match &self.split_page {
            Some(page) if !self.split_active_right => page,
            _ => &self.page,
        }
    }

    /// The page to see in the active pane, if any is open.
    pub fn open_page(&self) -> Option<&Page> {
        self.page_on(self.is_right_active())
    }

    pub fn is_right_active(&self) -> bool {
        self.split_page.is_none() || self.split_active_right
    }

    /// The tabs of one side. Without a split all of them are on the right.
    pub fn tabs_on(&self, is_right: bool) -> &[Page] {
        match is_right {
            true => &self.view_tabs,
            false => {
                let tabs = self.split_tabs.as_deref();
                tabs.unwrap_or(self.split_page.as_slice())
            }
        }
    }

    /// The page to see on one side, if any is open there.
    pub fn page_on(&self, is_right: bool) -> Option<&Page> {
        let page = match is_right {
            true => &self.page,
            false => self.split_page.as_ref()?,
        };
        self.tabs_on(is_right).contains(page).then_some(page)
    }

    /// Ends the split when one of its sides has no tabs left.
    pub fn drop_empty_pane(&mut self) {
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

    pub fn set_active_page(&mut self, page: Page) {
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

    pub fn toggle_split(&mut self) {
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

    pub fn activate_view_page(&mut self, right: bool, page: Page) {
        if self.split_page.is_some() {
            self.split_active_right = right;
        }
        self.set_active_page(page);
    }

    pub fn detached_views(&self) -> DetachedViewState {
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

    pub fn detach_view_groups(&mut self) {
        self.page = Page::Overview;
        self.view_tabs = vec![Page::Overview];
        if self.split_page.is_some() {
            self.split_page = Some(Page::Overview);
            self.split_tabs = Some(vec![Page::Overview]);
        }
    }

    pub fn restore_view_groups(&mut self, state: DetachedViewState) {
        let right = normalize_detached_group(state.right);
        self.page = right.active;
        self.view_tabs = right.pages;
        self.split_page = state.left.as_ref().map(|left| left.active.clone());
        self.split_tabs = state.left.map(|left| normalize_detached_group(left).pages);
        self.split_ratio = state.split_ratio.clamp(0.2, 0.8);
        self.split_active_right = state.split_active_right || self.split_page.is_none();
    }

    pub fn close_view_page(&mut self, right: bool, page: &Page) {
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

    /// Closes several tabs around `page` on one side.
    pub fn close_view_pages(&mut self, right: bool, page: &Page, action: ViewCloseAction) {
        if right {
            close_view_tabs(&mut self.view_tabs, &mut self.page, page, action);
            if self.view_tabs.is_empty() {
                self.previous_page = None;
            }
            self.split_active_right = true;
        } else if let (Some(tabs), Some(active)) = (&mut self.split_tabs, &mut self.split_page) {
            close_view_tabs(tabs, active, page, action);
            self.split_active_right = false;
        }
        self.drop_empty_pane();
    }

    pub fn move_view_page(&mut self, page: &Page, source_right: bool, target_right: bool) {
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

/// The pages of a cluster tab that are shown in a window of their own. The same
/// is sent back to the main window when they return to it.
#[derive(Clone, PartialEq)]
pub struct SeparateWindow {
    pub tab_id: u64,
    pub context: String,
    pub conn: ClusterConn,
    pub namespaces: Vec<String>,
    pub ns_filter: Vec<String>,
    pub discovery: Vec<NavEntry>,
    pub views: DetachedViewState,
}

/// Puts the pages back in their tab, or in a new one if that is closed. Returns
/// its place.
pub fn restore_views(tabs: &mut Vec<Tab>, window: SeparateWindow) -> usize {
    if let Some(index) = tabs.iter().position(|tab| tab.id == window.tab_id) {
        tabs[index].restore_view_groups(window.views);
        return index;
    }
    let mut tab = Tab {
        conn: ConnState::Connected { conn: window.conn },
        namespaces: window.namespaces,
        ns_filter: window.ns_filter,
        discovery: window.discovery,
        discovery_done: true,
        ..Tab::new(window.context)
    };
    tab.restore_view_groups(window.views);
    tab.nav_history = vec![tab.page.title()];
    tabs.push(tab);
    tabs.len() - 1
}

static RETURNED: Mutex<Vec<SeparateWindow>> = Mutex::new(Vec::new());
static HAS_RETURNED: Notify = Notify::const_new();

/// Gives the pages of a separate window back to the main one.
pub fn return_to_main_window(window: SeparateWindow) {
    if let Ok(mut returned) = RETURNED.lock() {
        returned.push(window);
    }
    HAS_RETURNED.notify_one();
}

/// Waits for separate windows whose pages come back.
pub async fn returned_windows() -> Vec<SeparateWindow> {
    let take = || RETURNED.lock().map(|mut all| std::mem::take(&mut *all));
    loop {
        let returned = take().unwrap_or_default();
        if !returned.is_empty() {
            return returned;
        }
        HAS_RETURNED.notified().await;
    }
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
pub fn next_tab_id() -> u64 {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::conn;

    fn tab() -> Tab {
        Tab {
            page: Page::Pods,
            view_tabs: vec![Page::Pods],
            previous_page: Some(Page::Overview),
            ..Tab::new("kind-dev".into())
        }
    }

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
    fn each_side_has_its_tabs_and_its_page() {
        let mut tab = Tab::new("a".into());
        tab.visit(Page::Pods);
        assert!(tab.tabs_on(false).is_empty() && tab.page_on(false).is_none());
        tab.toggle_split();
        assert_eq!(tab.tabs_on(false), [Page::Overview]);
        assert_eq!(tab.page_on(false), Some(&Page::Overview));
        assert_eq!(tab.tabs_on(true), [Page::Pods]);
        assert_eq!(tab.open_page(), Some(&Page::Pods));
        tab.activate_view_page(false, Page::Overview);
        assert_eq!(tab.open_page(), Some(&Page::Overview));
        tab.close_view_page(true, &Page::Pods);
        assert!(tab.is_right_active());
        assert_eq!(tab.page_on(true), Some(&Page::Overview));
        tab.close_view_page(true, &Page::Overview);
        assert_eq!(tab.page_on(true), None);
    }

    #[test]
    fn the_menu_of_a_tab_offers_what_there_is_to_close() {
        use ViewCloseAction::{All, Left, Others, Right};
        let actions = |place, count| {
            let entries = view_tab_menu(place, count).into_iter();
            entries.map(|(_, action)| action).collect::<Vec<_>>()
        };
        assert_eq!(actions(0, 1), [All]);
        assert_eq!(actions(0, 3), [All, Others, Right]);
        assert_eq!(actions(1, 3), [All, Others, Left, Right]);
        assert_eq!(actions(2, 3), [All, Others, Left]);
    }

    #[test]
    fn a_separate_window_loses_the_side_without_tabs() {
        let group = |pages: &[Page]| DetachedPageGroup {
            pages: pages.to_vec(),
            active: pages.first().cloned().unwrap_or(Page::Overview),
        };
        let after = |right: &[Page], left: Option<&[Page]>| {
            let (mut right, mut left) = (group(right), left.map(group));
            drop_empty_group(&mut right, &mut left);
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
        close_view_tab(&mut pages, &mut active, &Page::Nodes);
        assert_eq!(active, Page::Events);
        close_view_tab(&mut pages, &mut active, &Page::Events);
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
    fn pages_come_back_to_their_tab_or_to_a_new_one() {
        let source = tab();
        let window = SeparateWindow {
            tab_id: source.id,
            context: "kind-dev".into(),
            conn: conn(),
            namespaces: vec!["default".into()],
            ns_filter: vec!["default".into()],
            discovery: Vec::new(),
            views: detached_state(),
        };
        for mut tabs in [vec![source], Vec::new()] {
            let is_new = tabs.is_empty();
            assert_eq!(restore_views(&mut tabs, window.clone()), 0);
            assert_eq!((tabs.len(), &tabs[0].page), (1, &Page::Services));
            assert_eq!(tabs[0].view_tabs, [Page::Pods, Page::Services]);
            assert_eq!(tabs[0].split_page, Some(Page::Deployments));
            let left = Some(vec![Page::Overview, Page::Deployments]);
            assert_eq!(tabs[0].split_tabs, left);
            assert!(!tabs[0].split_active_right);
            assert_eq!(tabs[0].connection().is_some(), is_new);
            assert_eq!(tabs[0].namespaces.len(), usize::from(is_new));
        }
    }
}
