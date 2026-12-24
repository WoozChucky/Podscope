//! What the Overview shows about a cluster.

use std::time::Duration;

use k8s_openapi::api::core::v1::Event;
use kube::{Api, Client};
use podscope_observability::capacity::{self, NodeCapacity};

use crate::capacity_view::{Capacity, CapacityMessage, CapacityView};
use crate::cluster_issues::{self, IssueRow};
use crate::discovery::DiscoveryCache;
use crate::k8s::ClusterConn;
use crate::model::{Context, Model};
use crate::object_menu::Jump;
use crate::page::Page;
use crate::rows;

#[derive(Clone, Default)]
pub struct Snapshot {
    pub pods_running: usize,
    pub pods_pending: usize,
    pub pods_failed: usize,
    pub pods_other: usize,
    pub nodes_total: usize,
    pub nodes_ready: usize,
    pub capacity: Vec<NodeCapacity>,
    pub counts: Vec<(Page, usize)>,
    /// The cluster's issues; `None` until the first snapshot lands (the
    /// card then shows its loading state).
    pub issues: Option<Vec<IssueRow>>,
    /// Whether the events/nodes sources failed.
    pub issues_failed: bool,
}

pub async fn fetch_snapshot(client: &Client) -> anyhow::Result<Snapshot> {
    let pods: Api<k8s_openapi::api::core::v1::Pod> = Api::all(client.clone());
    let nodes: Api<k8s_openapi::api::core::v1::Node> = Api::all(client.clone());
    let events: Api<Event> = Api::all(client.clone());

    let mut s = Snapshot::default();
    // Pods and nodes feed the cards above, so their failures surface in the
    // page error banner; the events list only feeds the issues card, so a
    // failing events list sets `issues_failed` instead.
    let params = Default::default();
    let (pod_list, node_list, event_list) = tokio::join!(
        pods.list(&params),
        nodes.list(&params),
        events.list(&params),
    );
    let pod_items = pod_list?.items;
    let node_items = node_list?.items;
    s.issues_failed = event_list.is_err();
    let event_items = event_list.map(|l| l.items).unwrap_or_default();

    for pod in &pod_items {
        let phase = pod.status.as_ref().and_then(|st| st.phase.as_deref());
        match phase {
            Some("Running") => s.pods_running += 1,
            Some("Pending") => s.pods_pending += 1,
            Some("Failed") => s.pods_failed += 1,
            _ => s.pods_other += 1,
        }
    }
    s.capacity = capacity::of(&node_items, &pod_items);
    s.nodes_total = node_items.len();
    s.nodes_ready = node_items
        .iter()
        .filter(|n| {
            n.status
                .as_ref()
                .map(|st| {
                    st.conditions
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .any(|c| c.type_ == "Ready" && c.status == "True")
                })
                .unwrap_or(false)
        })
        .count();

    s.issues = Some(cluster_issues::current_issues(
        &node_items,
        &pod_items,
        &event_items,
    ));
    s.counts = rows::count_kinds(client).await;
    Ok(s)
}

/// How long to wait before the cluster is read again.
const REFRESH: Duration = Duration::from_secs(10);

/// The Overview of a cluster.
pub struct Overview {
    conn: ClusterConn,
    context: String,
    snapshot: Option<Snapshot>,
    /// Whether the snapshot is the latest answer of the cluster.
    fresh: bool,
    pub error: Option<String>,
    /// Only there while the cluster has nodes.
    capacity: Option<Capacity>,
    capacity_view: Option<CapacityView>,
    /// Seconds that the time of the user is ahead of UTC.
    utc_offset: i64,
}

pub enum OverviewMessage {
    Snapshot(Result<Snapshot, String>),
    Capacity(CapacityMessage),
    /// Seconds that the time of the user is ahead of UTC.
    UtcOffset(i64),
}

/// Something that is read from the cluster.
#[derive(Debug, PartialEq)]
pub enum Loaded<T> {
    Known(T),
    Loading(&'static str),
    /// It could not be read. The error is above the page.
    Unknown(&'static str),
}

/// The current problems of the cluster.
#[derive(Debug, PartialEq)]
pub enum Warnings {
    Loading(&'static str),
    Unknown(&'static str),
    /// Only some of what tells about problems could be read.
    Failed(&'static str, &'static str),
    None(&'static str, &'static str),
    Some(Vec<Warning>),
}

/// One problem and the object that has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Warning {
    /// Tells the problems apart.
    pub key: String,
    pub message: String,
    pub object: String,
    pub kind: String,
    pub age: String,
    pub hint: String,
    /// Opens the events of the object. Kinds that no page lists have none.
    pub jump: Option<Jump>,
}

impl Warning {
    fn new(issue: &IssueRow, discovery: &DiscoveryCache) -> Self {
        let IssueRow {
            kind,
            object_group,
            object_kind,
            name,
            namespace,
            message,
            created_unix: _,
        } = issue;
        let message = match message.is_empty() {
            true => "<unknown>",
            false => message,
        };
        let jump = Jump::to_object(object_group, object_kind, namespace, name, discovery);
        let hint = match jump {
            Some(_) => format!("Open {object_kind} {name}"),
            None => format!("{object_kind} {name}"),
        };
        Self {
            key: format!("{kind}/{object_kind}/{namespace}/{name}/{message}"),
            message: message.to_string(),
            object: name.clone(),
            kind: kind.clone(),
            age: issue.age(),
            hint,
            jump: jump.map(Jump::with_events),
        }
    }
}

impl Overview {
    /// `context` is what the cluster is called.
    pub fn new(conn: ClusterConn, context: String) -> Self {
        Self {
            snapshot: conn.cache.overview(),
            conn,
            context,
            fresh: false,
            error: None,
            capacity: None,
            capacity_view: None,
            utc_offset: 0,
        }
    }

    /// Says that what is shown was read earlier.
    pub fn stale_text(&self) -> Option<&'static str> {
        let is_stale = self.snapshot.is_some() && !self.fresh;
        is_stale.then_some(match self.error {
            Some(_) => "Showing cached data · Refresh failed",
            None => "Showing cached data · Refreshing…",
        })
    }

    /// How many problems there are, once that is known.
    pub fn issue_count(&self) -> Option<usize> {
        Some(self.snapshot.as_ref()?.issues.as_ref()?.len())
    }

    /// Usage and capacity of the nodes.
    pub fn capacity(&self) -> Option<&CapacityView> {
        self.capacity_view.as_ref()
    }

    pub fn cluster(&self) -> Vec<(&'static str, String)> {
        let version = self.conn.version.clone();
        vec![
            ("Context", self.context.clone()),
            ("API server", self.conn.server.clone()),
            ("Version", version.unwrap_or_else(|| "-".into())),
        ]
    }

    pub fn pods(&self) -> Loaded<Vec<(&'static str, String)>> {
        self.loaded("Loading pods…", "Unavailable", |s| {
            vec![
                ("Running", s.pods_running.to_string()),
                ("Pending", s.pods_pending.to_string()),
                ("Failed", s.pods_failed.to_string()),
                ("Other", s.pods_other.to_string()),
            ]
        })
    }

    pub fn nodes(&self) -> Loaded<Vec<(&'static str, String)>> {
        self.loaded("Loading nodes…", "Unavailable", |s| {
            let control_plane = s.capacity.iter().filter(|n| n.is_control_plane).count();
            let mut facts = vec![
                ("Total", s.nodes_total.to_string()),
                ("Ready", s.nodes_ready.to_string()),
            ];
            if control_plane > 0 {
                let workers = s.nodes_total - control_plane;
                facts.push(("Control plane", control_plane.to_string()));
                facts.push(("Workers", workers.to_string()));
            }
            facts
        })
    }

    /// How many objects each page lists.
    pub fn counts(&self) -> Loaded<&[(Page, usize)]> {
        let unknown = "Resource counts unavailable";
        self.loaded("Loading resource counts…", unknown, |s| &s.counts[..])
    }

    fn loaded<'a, T>(
        &'a self,
        loading: &'static str,
        unknown: &'static str,
        pick: impl FnOnce(&'a Snapshot) -> T,
    ) -> Loaded<T> {
        match &self.snapshot {
            Some(snapshot) => Loaded::Known(pick(snapshot)),
            None if self.error.is_some() => Loaded::Unknown(unknown),
            None => Loaded::Loading(loading),
        }
    }

    pub fn warnings(&self) -> Warnings {
        const UNKNOWN: &str = "Could not check for warnings";
        let snapshot = self.snapshot.as_ref();
        let Some((snapshot, issues)) = snapshot.and_then(|s| Some((s, s.issues.as_ref()?))) else {
            return match self.error {
                Some(_) => Warnings::Unknown(UNKNOWN),
                None => Warnings::Loading("Checking for warnings…"),
            };
        };
        if !issues.is_empty() {
            let discovery = &self.conn.discovery;
            let issues = issues.iter().map(|issue| Warning::new(issue, discovery));
            return Warnings::Some(issues.collect());
        }
        if snapshot.issues_failed {
            let hint = "The events or the nodes of the cluster could not be loaded";
            return Warnings::Failed(UNKNOWN, hint);
        }
        Warnings::None("✓ No issues found", "Everything is fine in the Cluster")
    }

    /// Runs `work` on the part about the capacity, if it is there.
    fn with_capacity(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce(&mut Capacity, &mut Context<Capacity>),
    ) {
        if let Some(capacity) = &mut self.capacity {
            let ask = |(): ()| {};
            cx.part(OverviewMessage::Capacity, ask, |cx| work(capacity, cx));
        }
    }

    /// Passes the nodes of the snapshot on to the part about the capacity.
    fn nodes_changed(&mut self, cx: &mut Context<Self>) {
        let nodes = self.snapshot.as_ref().map(|s| s.capacity.clone());
        let nodes = nodes.unwrap_or_default();
        if nodes.is_empty() {
            if self.capacity.take().is_some() {
                Capacity::WORK.into_iter().for_each(|work| cx.stop(work));
            }
        } else if self.capacity.is_some() {
            let nodes = CapacityMessage::Nodes(nodes);
            self.with_capacity(cx, |capacity, cx| capacity.update(nodes, cx));
        } else {
            let (client, cache) = (self.conn.client.clone(), self.conn.cache.clone());
            self.capacity = Some(Capacity::new(client, cache, nodes));
            self.with_capacity(cx, Capacity::start);
        }
    }
}

impl Model for Overview {
    type Message = OverviewMessage;
    type Request = ();

    fn start(&mut self, cx: &mut Context<Self>) {
        let client = self.conn.client.clone();
        cx.start("snapshot", |out| async move {
            loop {
                let snapshot = fetch_snapshot(&client).await;
                let snapshot = snapshot.map_err(|e| format!("{e:#}"));
                out.send(OverviewMessage::Snapshot(snapshot));
                tokio::time::sleep(REFRESH).await;
            }
        });
        self.nodes_changed(cx);
    }

    fn update(&mut self, message: OverviewMessage, cx: &mut Context<Self>) {
        match message {
            OverviewMessage::Snapshot(Ok(snapshot)) => {
                self.conn.cache.set_overview(snapshot.clone());
                self.snapshot = Some(snapshot);
                self.fresh = true;
                self.error = None;
                self.nodes_changed(cx);
            }
            OverviewMessage::Snapshot(Err(error)) => {
                self.fresh = false;
                self.error = Some(error);
            }
            OverviewMessage::Capacity(message) => {
                self.with_capacity(cx, |capacity, cx| capacity.update(message, cx));
            }
            OverviewMessage::UtcOffset(seconds) => self.utc_offset = seconds,
        }
    }

    fn settle(&mut self) {
        let capacity = self.capacity.as_ref();
        self.capacity_view = capacity.map(|capacity| capacity.view(self.utc_offset));
    }
}

#[cfg(test)]
mod tests {
    use podscope_observability::cluster_history::{History, NodeUsage};
    use podscope_observability::metrics;

    use super::*;
    use crate::capacity_view::{Source, TimeChart, UsageHistory, CONTROL_PLANE};
    use crate::charts::HOUR;
    use crate::object_menu::{DetailTab, JumpTo};
    use crate::test_support::conn;
    use crate::view_cache::ViewCache;

    fn overview() -> (Overview, Context<Overview>) {
        let mut overview = Overview::new(conn(), "dev".into());
        let mut cx = Context::default();
        overview.start(&mut cx);
        overview.settle();
        (overview, cx)
    }

    /// Runs one message and returns the work that it started.
    fn send(overview: &mut Overview, message: OverviewMessage) -> Vec<&'static str> {
        let mut cx = Context::default();
        overview.update(message, &mut cx);
        overview.settle();
        cx.started()
    }

    fn node(name: &str, is_control_plane: bool) -> NodeCapacity {
        NodeCapacity {
            name: name.into(),
            is_control_plane,
            ..NodeCapacity::default()
        }
    }

    fn with_nodes() -> Snapshot {
        Snapshot {
            nodes_total: 3,
            nodes_ready: 2,
            capacity: vec![node("a", true), node("b", false), node("c", false)],
            issues: Some(Vec::new()),
            ..Snapshot::default()
        }
    }

    fn history(end: i64) -> History {
        let points = vec![(0, 1.0), (60, 2.0)];
        History {
            start: 0,
            end,
            step: 60,
            nodes: vec![NodeUsage {
                node: "a".into(),
                cpu: points.clone(),
                memory: points,
            }],
        }
    }

    fn found(seconds: i64, source: Source) -> OverviewMessage {
        let found = Ok((source, history(seconds)));
        OverviewMessage::Capacity(CapacityMessage::History(seconds, found))
    }

    fn cpu_chart(view: &CapacityView) -> &TimeChart {
        match &view.history {
            UsageHistory::Charts(charts) => &charts[0],
            other => panic!("there are no lines: {other:?}"),
        }
    }

    #[test]
    fn the_page_says_what_is_loading_missing_or_old() {
        let (mut page, cx) = overview();
        assert_eq!(cx.started(), ["snapshot"]);
        assert_eq!(page.stale_text(), None);
        assert_eq!(page.pods(), Loaded::Loading("Loading pods…"));
        assert_eq!(page.warnings(), Warnings::Loading("Checking for warnings…"));

        send(&mut page, OverviewMessage::Snapshot(Err("no route".into())));
        assert_eq!(page.error.as_deref(), Some("no route"));
        assert_eq!(page.nodes(), Loaded::Unknown("Unavailable"));
        assert_eq!(
            page.counts(),
            Loaded::Unknown("Resource counts unavailable")
        );
        assert_eq!(
            page.warnings(),
            Warnings::Unknown("Could not check for warnings")
        );

        send(&mut page, OverviewMessage::Snapshot(Ok(with_nodes())));
        assert_eq!((page.error.as_deref(), page.stale_text()), (None, None));
        let nodes = [
            ("Total", "3"),
            ("Ready", "2"),
            ("Control plane", "1"),
            ("Workers", "2"),
        ];
        let nodes = nodes.map(|(label, value)| (label, value.to_string()));
        assert_eq!(page.nodes(), Loaded::Known(nodes.to_vec()));
        assert_eq!(page.issue_count(), Some(0));
        assert!(matches!(page.warnings(), Warnings::None(..)));

        send(&mut page, OverviewMessage::Snapshot(Err("no route".into())));
        assert_eq!(
            page.stale_text(),
            Some("Showing cached data · Refresh failed")
        );
        assert!(matches!(page.nodes(), Loaded::Known(_)));

        // Another page of the same connection starts with what is known.
        let again = Overview::new(page.conn.clone(), "dev".into());
        assert_eq!(
            again.stale_text(),
            Some("Showing cached data · Refreshing…")
        );
    }

    #[test]
    fn a_warning_leads_to_the_events_of_its_object() {
        let issue = |object_kind: &str| IssueRow {
            kind: "BackOff".into(),
            object_group: String::new(),
            object_kind: object_kind.into(),
            name: "web".into(),
            namespace: "shop".into(),
            message: String::new(),
            created_unix: None,
        };
        let (mut page, _) = overview();
        let snapshot = Snapshot {
            issues: Some(vec![issue("Pod"), issue("Mystery")]),
            ..with_nodes()
        };
        send(&mut page, OverviewMessage::Snapshot(Ok(snapshot)));
        let Warnings::Some(warnings) = page.warnings() else {
            panic!("there are two");
        };
        let [pod, mystery] = &warnings[..] else {
            panic!("there are two");
        };
        assert_eq!(pod.message, "<unknown>");
        assert_eq!(pod.hint, "Open Pod web");
        let jump = pod.jump.as_ref().unwrap();
        assert_eq!(jump.page, Page::Pods);
        assert!(matches!(
            &jump.to,
            JumpTo::Object { tab: DetailTab::Events, name, .. } if name == "web"
        ));
        assert_eq!(
            (mystery.hint.as_str(), &mystery.jump),
            ("Mystery web", &None)
        );
    }

    #[test]
    fn events_that_could_not_be_read_do_not_count_as_no_problems() {
        let (mut page, _) = overview();
        let snapshot = Snapshot {
            issues_failed: true,
            ..with_nodes()
        };
        send(&mut page, OverviewMessage::Snapshot(Ok(snapshot)));
        assert!(matches!(page.warnings(), Warnings::Failed(..)));
    }

    #[test]
    fn usage_is_read_while_the_cluster_has_nodes() {
        let (mut page, _) = overview();
        assert_eq!(page.capacity(), None);
        let snapshot = || OverviewMessage::Snapshot(Ok(with_nodes()));
        assert_eq!(send(&mut page, snapshot()), ["usage", "history"]);
        // The next snapshot does not start it again.
        assert!(send(&mut page, snapshot()).is_empty());
        assert!(page.capacity().is_some());
        let empty = OverviewMessage::Snapshot(Ok(Snapshot::default()));
        send(&mut page, empty);
        assert_eq!(page.capacity(), None);
        // What was on its way does no harm.
        assert!(send(&mut page, found(HOUR, Source::Prometheus)).is_empty());
    }

    #[test]
    fn another_time_range_keeps_the_old_lines_until_its_own_are_there() {
        let (mut page, _) = overview();
        send(&mut page, OverviewMessage::Snapshot(Ok(with_nodes())));
        let view = page.capacity().unwrap();
        assert_eq!(view.history, UsageHistory::Loading("Loading history…"));

        send(&mut page, found(HOUR, Source::Prometheus));
        let view = page.capacity().unwrap();
        assert!(matches!(view.history, UsageHistory::Charts(_)));
        assert!(view.has_ranges && !view.is_outdated);
        assert_eq!(view.source_text, "History from Prometheus");

        let day = 24 * HOUR;
        let range = || OverviewMessage::Capacity(CapacityMessage::Range(day));
        assert_eq!(send(&mut page, range()), ["history"]);
        assert!(send(&mut page, range()).is_empty());
        assert!(page.capacity().unwrap().is_outdated);

        // An answer for the hour before comes too late.
        assert!(send(&mut page, found(HOUR, Source::Prometheus)).is_empty());
        assert!(page.capacity().unwrap().is_outdated);

        assert_eq!(send(&mut page, found(day, Source::Prometheus)), ["history"]);
        let view = page.capacity().unwrap();
        assert!(!view.is_outdated);
        let cpu = cpu_chart(view);
        assert_eq!(cpu.frame.end, day);

        let failed = CapacityMessage::History(day, Err("down".into()));
        send(&mut page, OverviewMessage::Capacity(failed));
        let view = page.capacity().unwrap();
        assert_eq!(
            view.history_error.as_deref(),
            Some("The history could not be loaded: down")
        );
        assert!(matches!(view.history, UsageHistory::Charts(_)));
    }

    #[test]
    fn a_cluster_without_any_source_says_so_in_one_line() {
        let (mut page, _) = overview();
        send(&mut page, OverviewMessage::Snapshot(Ok(with_nodes())));
        let usage = CapacityMessage::Usage(Err(metrics::NOT_INSTALLED.into()));
        send(&mut page, OverviewMessage::Capacity(usage));
        let nothing = Ok((Source::Samples, History::default()));
        let nothing = CapacityMessage::History(HOUR, nothing);
        send(&mut page, OverviewMessage::Capacity(nothing));
        let view = page.capacity().unwrap();
        assert!(matches!(view.history, UsageHistory::NoSource(_)));
        assert_eq!((view.source_text, view.has_ranges), ("", false));
        assert_eq!(view.history_error, None);
    }

    #[test]
    fn samples_grow_while_the_page_is_open() {
        let (mut page, _) = overview();
        send(&mut page, OverviewMessage::Snapshot(Ok(with_nodes())));
        send(&mut page, found(HOUR, Source::Samples));
        let mut samples = history(HOUR);
        samples.nodes[0].cpu.push((120, 7.0));
        let usage = CapacityMessage::Usage(Ok((Default::default(), samples)));
        send(&mut page, OverviewMessage::Capacity(usage));
        let view = page.capacity().unwrap();
        let cpu = cpu_chart(view);
        assert_eq!(cpu.plot.last.as_deref(), Some("7.00 cores"));
        assert_eq!(cpu.mark(120).unwrap().value, "7.00 cores");
        assert_eq!(cpu.mark(90), None);
        assert_eq!(cpu.spot_at(cpu.frame.x(65)), Some(60));
        assert_eq!(cpu.spot_at(cpu.frame.x(600)), None);
    }

    #[test]
    fn only_the_chosen_nodes_are_added_up() {
        let (mut page, _) = overview();
        let mut snapshot = with_nodes();
        for node in &mut snapshot.capacity {
            node.allocatable.pods = 110.0;
        }
        send(&mut page, OverviewMessage::Snapshot(Ok(snapshot)));
        assert_eq!(page.capacity().unwrap().pods_total, "330");
        let scope = |name: &str| {
            let scope = CapacityMessage::Scope(name.into());
            OverviewMessage::Capacity(scope)
        };
        send(&mut page, scope(CONTROL_PLANE));
        assert_eq!(page.capacity().unwrap().pods_total, "110");
        send(&mut page, scope("b"));
        assert_eq!(page.capacity().unwrap().chosen, "b");
    }

    #[test]
    fn times_are_those_of_the_user() {
        let (mut page, _) = overview();
        send(&mut page, OverviewMessage::UtcOffset(2 * HOUR));
        send(&mut page, OverviewMessage::Snapshot(Ok(with_nodes())));
        send(&mut page, found(HOUR, Source::Prometheus));
        let view = page.capacity().unwrap();
        let cpu = cpu_chart(view);
        assert_eq!(cpu.mark(60).unwrap().time, "Thu 02:01");
    }

    #[test]
    fn overview_cache_restores_and_replaces_last_snapshot_per_connection() {
        let cache = ViewCache::default();
        let other = ViewCache::default();
        assert!(cache.overview().is_none());
        cache.set_overview(Snapshot {
            pods_running: 3,
            nodes_total: 1,
            ..Snapshot::default()
        });
        assert_eq!(cache.clone().overview().unwrap().pods_running, 3);
        assert!(other.overview().is_none());
        cache.set_overview(Snapshot {
            pods_running: 0,
            nodes_total: 2,
            ..Snapshot::default()
        });
        let refreshed = cache.overview().unwrap();
        assert_eq!(refreshed.pods_running, 0);
        assert_eq!(refreshed.nodes_total, 2);
    }
}
