//! Open clusters, their view tabs, and the groups shown in separate windows.

use std::sync::{Mutex, OnceLock};

use crate::discovery::NavEntry;
use crate::k8s::ClusterConn;
use crate::page::Page;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewCloseAction {
    All,
    Others,
    Left,
    Right,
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
    pub fn active_page(&self) -> &Page {
        match &self.split_page {
            Some(page) if !self.split_active_right => page,
            _ => &self.page,
        }
    }

    /// The page to see in the active pane, if any is open.
    pub fn open_page(&self) -> Option<&Page> {
        let page = self.active_page();
        let tabs = match &self.split_tabs {
            Some(tabs) if !self.split_active_right => tabs,
            _ => &self.view_tabs,
        };
        tabs.contains(page).then_some(page)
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

#[derive(Clone)]
pub struct RestoreViewRequest {
    pub tab_id: u64,
    pub context: String,
    pub conn: Option<ClusterConn>,
    pub namespaces: Vec<String>,
    pub ns_filter: Vec<String>,
    pub discovery: Vec<NavEntry>,
    pub views: DetachedViewState,
}

pub fn restore_view_request(tabs: &mut Vec<Tab>, request: RestoreViewRequest) -> usize {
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

pub fn queue_restore_view(request: RestoreViewRequest) {
    if let Ok(mut queue) = RESTORE_VIEW_QUEUE.get_or_init(Default::default).lock() {
        queue.push(request);
    }
}

pub fn take_restore_view_requests() -> Vec<RestoreViewRequest> {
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
pub fn next_tab_id() -> u64 {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}
