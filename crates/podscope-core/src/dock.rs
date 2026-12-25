//! The tabs at the bottom of the window: logs, terminals and events.

use k8s_openapi::apimachinery::pkg::apis::meta::v1::LabelSelector;

use crate::debug_container::DebugContainer;

/// What a dock tab shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DockTabKind {
    Logs,
    Terminal,
    Events,
}

/// One dock tab: a view of one resource of one cluster context.
#[derive(Clone, PartialEq, Debug)]
pub struct DockTab {
    pub id: u64,
    pub context: String,
    pub kind: DockTabKind,
    pub namespace: String,
    /// Pod name (Logs / Terminal) or resource name (Events, and Logs of a
    /// workload).
    pub target: String,
    /// GVK kind of the resource, for Events tabs and Logs of a workload (empty
    /// otherwise).
    pub kind_label: String,
    /// Which Pods belong to the workload, for Logs of all of them.
    pub pods: Option<LabelSelector>,
    /// The container that was picked, for Logs and Terminal tabs.
    pub container: Option<String>,
    /// For a terminal in a debug container that was added for it.
    pub debug: Option<DebugContainer>,
}

impl DockTabKind {
    /// Short lowercase name, used to disambiguate tab titles.
    pub fn label(self) -> &'static str {
        match self {
            DockTabKind::Logs => "logs",
            DockTabKind::Terminal => "terminal",
            DockTabKind::Events => "events",
        }
    }
}

impl DockTab {
    /// Label for the tab strip: the pod or resource name, plus a `· kind` suffix when
    /// another tab of a different kind shows the same target in this context
    /// (so logs / terminal / events of one pod stay distinguishable while a
    /// single tab keeps the plain name).
    pub fn title_among(&self, all: &[DockTab]) -> String {
        let clash = all.iter().any(|o| {
            o.id != self.id
                && o.kind != self.kind
                && o.context == self.context
                && o.namespace == self.namespace
                && o.target == self.target
        });
        let name = match &self.container {
            Some(container) => format!("{} ({container})", self.target),
            None => self.target.clone(),
        };
        if clash {
            format!("{name} · {}", self.kind.label())
        } else {
            name
        }
    }
}

/// "Open a dock tab" request from a resource row or the detail drawer (the
/// context is filled in by the app from the tab in front).
#[derive(Clone, Debug)]
pub enum DockRequest {
    Logs {
        namespace: String,
        pod: String,
        container: Option<String>,
    },
    /// The logs of all Pods of a workload.
    WorkloadLogs {
        namespace: String,
        kind: String,
        name: String,
        pods: LabelSelector,
    },
    Terminal {
        namespace: String,
        pod: String,
        container: Option<String>,
    },
    Events {
        namespace: String,
        kind: String,
        name: String,
    },
    /// A terminal in a debug container, which ends with it.
    Debug(DebugContainer),
}

/// Instead of a tab whose cluster has no connection.
pub const NOT_CONNECTED: &str = "Cluster not connected — this tab is unavailable.";

const MIN_HEIGHT: f64 = 140.0;
/// What stays of the window above the highest dock.
const MIN_SPACE_ABOVE: f64 = 80.0;

/// The height closest to `height` that the dock can have in this window.
pub fn fitting_height(height: f64, window_height: f64) -> f64 {
    // A very low window has no room for both.
    let max = (window_height - MIN_SPACE_ABOVE).max(MIN_HEIGHT);
    height.clamp(MIN_HEIGHT, max)
}

/// Items of the dock menu. They act on the tabs of the context in front.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DockMenuAction {
    Close,
    CloseAll,
    CloseAllOthers,
    CloseLeft,
    CloseRight,
}

/// All dock tabs and which one is in front. Only those of the context in front
/// are to be seen.
pub struct Dock {
    pub tabs: Vec<DockTab>,
    active_id: Option<u64>,
    last_id: u64,
    pub height: f64,
    /// The tabs stay while the dock is minimized.
    pub is_minimized: bool,
}

impl Default for Dock {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active_id: None,
            last_id: 0,
            height: 280.0,
            is_minimized: false,
        }
    }
}

impl Dock {
    pub fn visible(&self, context: &str) -> Vec<DockTab> {
        let tabs = self.tabs.iter().filter(|tab| tab.context == context);
        tabs.cloned().collect()
    }

    /// The tab in front, or else the first one.
    pub fn active(&self, context: &str) -> Option<&DockTab> {
        let mut visible = self.tabs.iter().filter(|tab| tab.context == context);
        let active = visible.clone().find(|tab| Some(tab.id) == self.active_id);
        active.or_else(|| visible.next())
    }

    /// Opens a tab, or shows the one that has the same content already.
    pub fn open(&mut self, context: &str, request: DockRequest) {
        let mut tab = DockTab::new(context, request);
        let same = self.tabs.iter().find(|open| {
            tab.id = open.id;
            **open == tab
        });
        let id = match same {
            Some(open) => open.id,
            None => {
                self.last_id += 1;
                tab.id = self.last_id;
                self.tabs.push(tab);
                self.last_id
            }
        };
        self.active_id = Some(id);
        self.is_minimized = false;
    }

    /// Closes what does not go on without the tab of its cluster.
    pub fn leave(&mut self, context: &str) {
        self.tabs
            .retain(|tab| tab.debug.is_none() || tab.context != context);
    }

    pub fn select(&mut self, id: u64) {
        self.active_id = Some(id);
    }

    pub fn close(&mut self, id: u64) {
        self.tabs.retain(|tab| tab.id != id);
        if self.active_id == Some(id) {
            self.active_id = None;
        }
    }

    /// The dock menu. Items that would do nothing are left out.
    pub fn menu(&self, context: &str) -> Vec<(DockMenuAction, &'static str)> {
        let count = self.visible(context).len();
        let active = self.active(context).map(|tab| tab.id);
        let mut visible = self.tabs.iter().filter(|tab| tab.context == context);
        let place = visible.position(|tab| Some(tab.id) == active);
        let items = [
            (DockMenuAction::Close, "Close tab", count > 0),
            (DockMenuAction::CloseAll, "Close all tabs", true),
            (
                DockMenuAction::CloseAllOthers,
                "Close other tabs",
                count > 1,
            ),
            (
                DockMenuAction::CloseLeft,
                "Close tabs to the left",
                place.is_some_and(|place| place > 0),
            ),
            (
                DockMenuAction::CloseRight,
                "Close tabs to the right",
                place.is_some_and(|place| place + 1 < count),
            ),
        ];
        let items = items.into_iter().filter(|(_, _, is_there)| *is_there);
        items.map(|(action, label, _)| (action, label)).collect()
    }

    pub fn act(&mut self, context: &str, action: DockMenuAction) {
        let Some(active) = self.active(context).map(|tab| tab.id) else {
            return;
        };
        self.active_id = Some(active);
        let visible = self.visible(context).into_iter().map(|tab| tab.id);
        let visible: Vec<u64> = visible.collect();
        let place = visible.iter().position(|id| *id == active).unwrap_or(0);
        for (index, id) in visible.into_iter().enumerate() {
            let closes = match action {
                DockMenuAction::Close => index == place,
                DockMenuAction::CloseAll => true,
                DockMenuAction::CloseAllOthers => index != place,
                DockMenuAction::CloseLeft => index < place,
                DockMenuAction::CloseRight => index > place,
            };
            if closes {
                self.close(id);
            }
        }
    }
}

impl DockTab {
    fn new(context: &str, request: DockRequest) -> Self {
        let mut selector = None;
        let debug = match &request {
            DockRequest::Debug(container) => Some(container.clone()),
            _ => None,
        };
        let (kind, namespace, target, kind_label, container) = match request {
            DockRequest::Logs {
                namespace,
                pod,
                container,
            } => (DockTabKind::Logs, namespace, pod, String::new(), container),
            DockRequest::WorkloadLogs {
                namespace,
                kind,
                name,
                pods,
            } => {
                selector = Some(pods);
                (DockTabKind::Logs, namespace, name, kind, None)
            }
            DockRequest::Terminal {
                namespace,
                pod,
                container,
            } => {
                let kind = DockTabKind::Terminal;
                (kind, namespace, pod, String::new(), container)
            }
            DockRequest::Events {
                namespace,
                kind,
                name,
            } => (DockTabKind::Events, namespace, name, kind, None),
            DockRequest::Debug(debug) => {
                let (namespace, pod) = (debug.namespace().into(), debug.pod().into());
                let name = Some(debug.name().to_string());
                (DockTabKind::Terminal, namespace, pod, String::new(), name)
            }
        };
        Self {
            id: 0,
            context: context.to_string(),
            kind,
            namespace,
            target,
            kind_label,
            pods: selector,
            container,
            debug,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logs(pod: &str) -> DockRequest {
        DockRequest::Logs {
            namespace: "default".into(),
            pod: pod.into(),
            container: None,
        }
    }

    fn ids(dock: &Dock) -> Vec<u64> {
        dock.tabs.iter().map(|tab| tab.id).collect()
    }

    #[test]
    fn the_same_content_opens_once_and_shows_the_dock() {
        let mut dock = Dock::default();
        dock.open("home", logs("a"));
        dock.open("home", logs("b"));
        dock.is_minimized = true;
        dock.open("home", logs("a"));
        assert_eq!(ids(&dock), [1, 2]);
        assert_eq!(dock.active("home").unwrap().target, "a");
        assert!(!dock.is_minimized);
        dock.open("work", logs("a"));
        assert_eq!(ids(&dock), [1, 2, 3]);
        assert_eq!(dock.active("home").unwrap().id, 1);
        dock.close(3);
        assert!(dock.active("work").is_none());
    }

    #[test]
    fn the_logs_of_a_workload_are_not_those_of_a_pod_with_its_name() {
        let mut dock = Dock::default();
        let workload = |kind: &str| DockRequest::WorkloadLogs {
            namespace: "default".into(),
            kind: kind.into(),
            name: "a".into(),
            pods: LabelSelector::default(),
        };
        dock.open("home", logs("a"));
        dock.open("home", workload("Deployment"));
        dock.open("home", workload("StatefulSet"));
        dock.open("home", workload("Deployment"));
        assert_eq!(ids(&dock), [1, 2, 3]);
        let tab = dock.active("home").unwrap();
        assert_eq!((tab.id, tab.kind), (2, DockTabKind::Logs));
        assert!(tab.pods.is_some() && dock.tabs[0].pods.is_none());
    }

    #[test]
    fn a_debug_container_goes_with_its_tab_or_its_cluster() {
        let conn = crate::test_support::conn();
        let container = DebugContainer::new(&conn, "shop", "web", "debug-abc");
        let mut dock = Dock::default();
        dock.open("home", logs("a"));
        dock.open("home", DockRequest::Debug(container.clone()));
        let tab = dock.active("home").unwrap();
        assert_eq!(tab.title_among(&dock.tabs), "web (debug-abc)");
        assert_eq!(tab.kind, DockTabKind::Terminal);
        dock.leave("work");
        assert_eq!(ids(&dock), [1, 2]);
        dock.leave("home");
        assert_eq!(ids(&dock), [1]);
    }

    #[test]
    fn the_menu_acts_on_the_tabs_of_its_context() {
        let left_after = |action| {
            let mut dock = Dock::default();
            dock.open("work", logs("other"));
            for pod in ["a", "b", "c", "d"] {
                dock.open("home", logs(pod));
            }
            dock.select(3);
            dock.act("home", action);
            (ids(&dock), dock.active("home").map(|tab| tab.id))
        };
        use DockMenuAction::*;
        assert_eq!(left_after(Close), (vec![1, 2, 4, 5], Some(2)));
        assert_eq!(left_after(CloseAll), (vec![1], None));
        assert_eq!(left_after(CloseAllOthers), (vec![1, 3], Some(3)));
        assert_eq!(left_after(CloseLeft), (vec![1, 3, 4, 5], Some(3)));
        assert_eq!(left_after(CloseRight), (vec![1, 2, 3], Some(3)));
    }
    #[test]
    fn the_menu_leaves_out_what_would_do_nothing() {
        use DockMenuAction::*;
        let mut dock = Dock::default();
        let actions = |dock: &Dock| -> Vec<_> {
            let menu = dock.menu("home").into_iter();
            menu.map(|(action, _)| action).collect()
        };
        dock.open("work", logs("other"));
        dock.open("home", logs("a"));
        assert_eq!(actions(&dock), [Close, CloseAll]);
        dock.open("home", logs("b"));
        assert_eq!(actions(&dock), [Close, CloseAll, CloseAllOthers, CloseLeft]);
        dock.select(2);
        assert_eq!(
            actions(&dock),
            [Close, CloseAll, CloseAllOthers, CloseRight]
        );
    }

    #[test]
    fn the_height_leaves_room_for_the_page() {
        assert_eq!(fitting_height(300.0, 900.0), 300.0);
        assert_eq!(fitting_height(10.0, 900.0), 140.0);
        assert_eq!(fitting_height(890.0, 900.0), 820.0);
        assert_eq!(fitting_height(300.0, 100.0), 140.0);
    }
}
