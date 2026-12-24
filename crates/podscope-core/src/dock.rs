//! The tabs at the bottom of the window: logs, terminals and events.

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
    /// Pod name (Logs / Terminal) or resource name (Events).
    pub target: String,
    /// GVK kind of the resource, for Events tabs (empty otherwise).
    pub kind_label: String,
    /// The container that was picked, for Logs and Terminal tabs.
    pub container: Option<String>,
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
