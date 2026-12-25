//! The table of one kind of resource: its rows, how they are filtered, sorted
//! and ticked, its columns, and what is created or deleted from it.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use k8s_openapi::api::apps::v1::Deployment;
use kube::Client;
use podscope_kube::deployment_status::{self, DeploymentStatus};
use podscope_kube::manifest::{self, Created};
use podscope_kube::related::Members;
use podscope_observability::is_absent;
use podscope_observability::metrics::{self, Usage};
use serde_json::Value;

use crate::actions::{self, Action};
use crate::blocked::{self, Blocked};
use crate::cluster_issues;
use crate::discovery::DiscoveryCache;
use crate::grid::{self, count_text, Column, Grid, GridMessage};
use crate::k8s::ClusterConn;
use crate::model::{Context, Model, Out};
use crate::object_menu::{JumpTo, Place};
use crate::object_panel::{ObjectPanel, PanelMessage, PanelRequest};
use crate::page::Page;
use crate::review_dialog::{self, Asked, ReviewMessage, ReviewRequest, Reviewing};
use crate::rows::{self, CellView, KindSpec, RowView};
use crate::settings;
use crate::watch::{self, RowDelta};

/// With more ticked rows than this, it is not asked whether each may be deleted.
const MOST_ASKED: usize = 50;

/// Namespace and name of a row.
pub type Key = (String, String);

fn key_of(row: &RowView) -> Key {
    (row.namespace.clone(), row.name.clone())
}

/// The editor for a new object.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Creating {
    pub error: Option<String>,
    pub busy: bool,
    /// The manifest that turned out to exist already. Applying the same text
    /// again replaces the object.
    replaces: Option<String>,
}

impl Creating {
    pub fn apply_label(&self) -> &'static str {
        if self.replaces.is_some() {
            "Replace"
        } else {
            "Create"
        }
    }
}

/// The columns of a page, as the user has chosen them.
fn load_grid(page: &Page, spec: &KindSpec) -> Grid {
    let widths_key = match page {
        Page::Generic(id) => format!("generic:{id}"),
        _ => format!("page:{}", page.title()),
    };
    let columns_key = match page {
        Page::Pods => "page:Pods:v3".to_string(),
        Page::Nodes => "page:Nodes:v2".to_string(),
        _ => widths_key.clone(),
    };
    let saved = settings::load_table_columns(&columns_key).or_else(|| {
        let (old, legacy_pods) = match page {
            Page::Pods => {
                let v2 = settings::load_table_columns("page:Pods:v2");
                let legacy = v2.is_none();
                let old = v2.or_else(|| settings::load_table_columns("page:Pods"));
                (old, legacy)
            }
            Page::Nodes => (settings::load_table_columns("page:Nodes"), false),
            _ => (None, false),
        };
        let old = Some(old?);
        Some(migrate_table_columns(
            &spec.columns,
            old,
            legacy_pods,
            added_columns(page),
        ))
    });
    let widths = settings::load_table_column_widths(&widths_key);
    make_grid(page, spec, (&columns_key, &widths_key), saved, widths)
}

/// The columns that a later version added next to the name.
fn added_columns(page: &Page) -> &'static [&'static str] {
    match page {
        Page::Pods => &["CPU", "Memory", "QoS"],
        Page::Nodes => &["CPU", "Memory", "Taints"],
        _ => &[],
    }
}

fn make_grid(
    page: &Page,
    spec: &KindSpec,
    (columns_key, widths_key): (&str, &str),
    saved: Option<Vec<String>>,
    widths: HashMap<String, u16>,
) -> Grid {
    let names = ["Namespace", "Name"].into_iter().map(String::from);
    let names: Vec<String> = names.skip(usize::from(!spec.namespaced)).collect();
    let others = spec.columns.iter();
    // A kind can have a column of its own with one of these names.
    let others = others.filter(|name| !names.contains(name)).cloned();
    let all: Vec<String> = names.iter().cloned().chain(others).collect();
    let first = migrate_table_columns(&spec.columns, None, false, added_columns(page));
    let first = names.iter().cloned().chain(first).collect();
    // Earlier versions did not keep the names, which always came first.
    let saved = saved.map(|saved| match saved.iter().any(|name| name == "Name") {
        true => saved,
        false => names.iter().cloned().chain(saved).collect(),
    });
    let widths = widths.into_iter().map(|(key, width)| {
        let name = match key.as_str() {
            "namespace" => Some("Namespace".to_string()),
            "name" => Some("Name".to_string()),
            _ => key
                .strip_prefix("data:")
                .and_then(|index| spec.columns.get(index.parse::<usize>().ok()?).cloned()),
        };
        (name.unwrap_or(key), width)
    });
    let column = |name: String| {
        let mut column = Column::new(name);
        // The name of an event says nothing that the object does not.
        column.takes_rest &= *page != Page::Events || column.name != "Name";
        column
    };
    let columns = all.into_iter().map(column).collect();
    Grid::restore(
        columns_key,
        widths_key,
        columns,
        first,
        saved,
        widths.collect(),
    )
}

/// As long as the usage of a Pod or node gets.
const USAGE: &str = "0000Mi";
/// As wide as that with the bar that nodes have before it, and the gap between.
const USAGE_AND_BAR: &str = "0000000000000Mi";

/// What is in a cell.
#[derive(Clone, Debug, PartialEq)]
pub struct TableCell<'a> {
    pub cell: Cow<'a, CellView>,
    /// For the CPU and memory of a node: how much of it is used, in percent.
    pub used: Option<f64>,
    pub is_cpu: bool,
}

impl TableCell<'_> {
    /// What the bar in the cell stands for.
    pub fn used_text(&self) -> Option<String> {
        let (text, percent) = (&self.cell.text, self.used?);
        Some(format!(
            "{text} · {percent:.1}% of node capacity (metrics-server)"
        ))
    }
}

/// What a column shows of a row.
#[derive(Clone, Copy)]
enum Content<'a> {
    Namespace,
    Name,
    /// The column with this name, and the place of its cell.
    Cell(&'a str, usize),
}

pub struct ResourceTable {
    conn: ClusterConn,
    page: Page,
    spec: KindSpec,
    /// Group and kind of the objects.
    group: String,
    kind: String,
    has_menu: bool,
    pub panel: ObjectPanel,

    rows: Vec<RowView>,
    pub loaded: bool,
    /// Whether the rows are what the cluster has now, not what was kept from an
    /// earlier visit or before the connection broke.
    pub fresh: bool,
    pub error: Option<String>,
    metrics: HashMap<Key, Usage>,
    metrics_loaded: bool,
    metrics_error: Option<String>,
    /// UIDs of the objects that have a warning.
    warned: HashSet<String>,

    namespaces: Vec<String>,
    pub filter: String,
    /// Only these are listed, and what they are.
    only: Option<(String, Members)>,
    /// The rows to show, in order: indices into `rows`.
    shown: Vec<usize>,
    insights: Option<Insights>,
    outdated: bool,

    checked: HashSet<Key>,
    pub asking_to_delete: bool,
    pub deleting: bool,
    pub creating: Option<Creating>,
    /// The review of a manifest that replaces an object. Without one, nothing
    /// is replaced in the native interface.
    pub review: Option<Reviewing>,
    /// Counts the times the editor was opened or cancelled or a review asked
    /// for, to tell the outcome
    /// for the text in it from that for an earlier one.
    create_session: u32,
    grid: Grid,
}

pub enum TableMessage {
    Panel(PanelMessage),
    /// The user came from another page for this.
    Arrive(JumpTo),
    /// The namespaces to show, or none for all.
    Namespaces(Vec<String>),
    Filter(String),
    /// Forget what the list was limited to by a jump.
    ShowAll,
    /// Something about the columns.
    Grid(GridMessage),
    Check(Key, bool),
    CheckAll(bool),
    ClearChecked,

    AskToDelete,
    CancelDelete,
    DeleteChecked,
    Deleted(HashSet<Key>, Result<Vec<FailedDeletion>>),

    OpenCreate,
    CancelCreate,
    Create(String),
    Created(u32, String, Result<Created>),
    InReview(ReviewMessage),

    // From the work in the background.
    Rows(RowDelta),
    RowsFailed(String),
    Metrics(Result<HashMap<Key, Usage>>),
    Warned(HashSet<String>),
}

impl ResourceTable {
    pub fn new(conn: ClusterConn, page: Page, namespaces: Vec<String>, place: Place) -> Self {
        let spec = rows::kind_spec(&page, &conn.discovery);
        let grid = load_grid(&page, &spec);
        Self::with_grid(conn, page, namespaces, place, spec, grid)
    }

    fn with_grid(
        conn: ClusterConn,
        page: Page,
        namespaces: Vec<String>,
        place: Place,
        spec: KindSpec,
        grid: Grid,
    ) -> Self {
        let gvk = actions::gvk_for(&page);
        let has_menu = gvk.is_some();
        let (group, kind) = match gvk {
            Some(gvk) => (gvk.group, gvk.kind),
            None => (String::new(), page.title()),
        };
        Self {
            panel: ObjectPanel::new(conn.clone(), place),
            rows: conn.cache.rows(&page).unwrap_or_default(),
            loaded: conn.cache.has_rows(&page),
            conn,
            page,
            spec,
            group,
            kind,
            has_menu,
            fresh: false,
            error: None,
            metrics: HashMap::new(),
            metrics_loaded: false,
            metrics_error: None,
            warned: HashSet::new(),
            namespaces,
            filter: String::new(),
            only: None,
            shown: Vec::new(),
            insights: None,
            outdated: true,
            checked: HashSet::new(),
            asking_to_delete: false,
            deleting: false,
            creating: None,
            review: None,
            create_session: 0,
            grid,
        }
    }

    // ------------------------------------------------------- what to draw ---

    pub fn title(&self) -> &str {
        &self.spec.title
    }

    pub fn group(&self) -> &str {
        &self.group
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// Whether the rows have a menu.
    pub fn has_menu(&self) -> bool {
        self.has_menu
    }

    pub fn namespaced(&self) -> bool {
        self.spec.namespaced
    }

    /// How many rows are shown.
    pub fn len(&self) -> usize {
        self.shown.len()
    }

    pub fn is_empty(&self) -> bool {
        self.shown.is_empty()
    }

    /// The row at this place of the table.
    pub fn row(&self, place: usize) -> Option<&RowView> {
        self.rows.get(*self.shown.get(place)?)
    }

    /// The row of this object, if it is still there.
    pub fn find(&self, key: &Key) -> Option<&RowView> {
        let mut rows = self.rows.iter();
        rows.find(|row| row.namespace == key.0 && row.name == key.1)
    }

    pub fn shown_rows(&self) -> impl ExactSizeIterator<Item = &RowView> {
        self.shown.iter().map(|index| &self.rows[*index])
    }

    /// How many rows are shown of how many.
    pub fn count_text(&self) -> String {
        count_text(self.shown.len(), self.rows.len())
    }

    /// What the list is limited to.
    pub fn only_text(&self) -> Option<&str> {
        self.only.as_ref().map(|(what, _)| what.as_str())
    }

    /// Says so when the rows are not those of right now.
    pub fn stale_text(&self) -> Option<&'static str> {
        match (self.loaded && !self.fresh, &self.error) {
            (false, _) => None,
            (true, Some(_)) => Some("Showing cached data · Refresh failed"),
            (true, None) => Some("Showing cached data · Refreshing…"),
        }
    }

    pub fn loading_text(&self) -> Option<String> {
        let loading = !self.loaded && self.error.is_none();
        loading.then(|| format!("Loading {}…", self.spec.title))
    }

    pub fn empty_text(&self) -> Option<String> {
        let empty = self.loaded && self.shown.is_empty() && self.error.is_none();
        empty.then(|| format!("No {} found", self.spec.title))
    }

    fn has_metrics(&self) -> bool {
        matches!(self.page, Page::Pods | Page::Nodes)
    }

    /// Why the table has no CPU and memory: whether it is an error, and the text.
    /// A cluster without metrics is normal, so only the heads of the columns
    /// say so, see [`Header::hint`].
    pub fn metrics_text(&self) -> Option<(bool, String)> {
        if !self.has_metrics() {
            return None;
        }
        match &self.metrics_error {
            Some(e) if is_absent(e) => None,
            Some(e) => Some((true, format!("CPU and memory metrics unavailable: {e}"))),
            None if !self.metrics_loaded => {
                Some((false, "Loading CPU and memory metrics…".to_string()))
            }
            None => None,
        }
    }

    /// The bar above the Deployments.
    pub fn insights(&self) -> Option<&Insights> {
        self.insights.as_ref()
    }

    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    /// Why a column has no values, if that is so in the whole cluster.
    pub fn column_hint(&self, name: &str) -> Option<String> {
        let is_usage = self.has_metrics() && matches!(name, "CPU" | "Memory");
        let error = self.metrics_error.as_ref().filter(|_| is_usage)?;
        is_absent(error).then(|| format!("No values: {error}"))
    }

    /// What a column holds: `index` is its place in [`ResourceTable::grid`].
    fn content(&self, index: usize) -> Option<Content<'_>> {
        let names = usize::from(self.spec.namespaced);
        Some(match index {
            0 if self.spec.namespaced => Content::Namespace,
            _ if index == names => Content::Name,
            _ => {
                let name = &self.grid.columns().get(index)?.name;
                let cell = self.spec.columns.iter().position(|column| column == name)?;
                Content::Cell(name, cell)
            }
        })
    }

    /// The cell of a row in the column at this place in [`ResourceTable::grid`].
    pub fn cell_at<'a>(&'a self, row: &'a RowView, index: usize) -> TableCell<'a> {
        let plain = |text: &str, class| TableCell {
            cell: Cow::Owned(CellView {
                text: text.to_string(),
                class,
                dot: None,
            }),
            used: None,
            is_cpu: false,
        };
        match self.content(index) {
            Some(Content::Namespace) => plain(&row.namespace, "dim"),
            Some(Content::Name) => plain(&row.name, ""),
            None => plain("", ""),
            Some(Content::Cell(name, index)) => {
                let usage = self.usage(row);
                let is_node_usage = self.page == Page::Nodes && matches!(name, "CPU" | "Memory");
                let used = usage.filter(|_| is_node_usage);
                match self.cell(row, usage, index) {
                    None => plain("", ""),
                    Some(cell) => TableCell {
                        cell,
                        is_cpu: name == "CPU",
                        used: used.and_then(|usage| node_metric_percent(name, usage, &row.object)),
                    },
                }
            }
        }
    }

    fn usage(&self, row: &RowView) -> Option<Usage> {
        if self.metrics.is_empty() {
            return None;
        }
        self.metrics.get(&key_of(row)).copied()
    }

    /// A cell with the usage in it, which does not come with the object.
    fn cell<'a>(
        &self,
        row: &'a RowView,
        usage: Option<Usage>,
        index: usize,
    ) -> Option<Cow<'a, CellView>> {
        let cell = row.cells.get(index)?;
        let text = usage.and_then(|usage| match self.spec.columns.get(index)?.as_str() {
            "CPU" => Some(metrics::fmt_cpu(usage.cpu_cores)),
            "Memory" => Some(metrics::fmt_mem(usage.mem_bytes)),
            _ => None,
        });
        Some(match text {
            None => Cow::Borrowed(cell),
            Some(text) => Cow::Owned(CellView {
                text,
                class: "",
                dot: cell.dot,
            }),
        })
    }

    /// What the details show of a row besides its object: the cells with the
    /// names of their columns.
    pub fn facts(&self, row: &RowView) -> Vec<(String, String)> {
        let usage = self.usage(row);
        let columns = self.spec.columns.iter().enumerate();
        columns
            .filter(|(_, column)| *column != "Age")
            .filter_map(|(index, column)| {
                let cell = self.cell(row, usage, index)?;
                Some((column.clone(), cell.text.clone()))
            })
            .collect()
    }

    pub fn is_selected(&self, row: &RowView) -> bool {
        let selected = self.panel.selected.as_ref();
        selected.is_some_and(|open| open.name == row.name && open.namespace == row.namespace)
    }

    pub fn is_checked(&self, row: &RowView) -> bool {
        !self.checked.is_empty() && self.checked.contains(&key_of(row))
    }

    pub fn all_checked(&self) -> bool {
        !self.shown.is_empty() && self.shown_rows().all(|row| self.is_checked(row))
    }

    /// The ticked rows that the user can see. Those that a filter hides are left
    /// alone, and are there again without it.
    pub fn checked_rows(&self) -> Vec<&RowView> {
        self.shown_rows()
            .filter(|row| self.is_checked(row))
            .collect()
    }

    pub fn checked_text(&self) -> Option<String> {
        let shown = self.checked_rows().len();
        let all = self.rows.iter().filter(|row| self.is_checked(row)).count();
        match (shown, all.saturating_sub(shown)) {
            (0, _) => None,
            (shown, 0) => Some(format!("{shown} selected")),
            (shown, hidden) => Some(format!(
                "{shown} selected, {hidden} more hidden by the filter"
            )),
        }
    }

    // ------------------------------------------------------------- changes ---

    fn in_scope(&self, row: &RowView) -> bool {
        row_in_namespace_scope(self.spec.namespaced, &row.namespace, &self.namespaces)
    }

    fn matches(&self, row: &RowView, filter: &str) -> bool {
        let has = |text: &str| text.to_lowercase().contains(filter);
        if filter.is_empty() || has(&row.name) || has(&row.namespace) {
            return true;
        }
        let usage = self.usage(row);
        let mut cells = (0..row.cells.len()).filter_map(|index| self.cell(row, usage, index));
        cells.any(|cell| has(&cell.text))
    }

    fn find_shown(&self) -> Vec<usize> {
        let filter = self.filter.to_lowercase();
        let rows = self.rows.iter().enumerate().filter(|(_, row)| {
            let only = self.only.as_ref();
            self.in_scope(row)
                && only.is_none_or(|(_, members)| members.contains(&row.object))
                && self.matches(row, &filter)
        });
        let Some((column, ascending)) = self.grid.sort() else {
            return rows.map(|(index, _)| index).collect();
        };
        let content = self.content(column);
        let usage: Option<fn(Usage) -> f64> = match content {
            Some(Content::Cell("CPU", _)) if self.has_metrics() => Some(|usage| usage.cpu_cores),
            Some(Content::Cell("Memory", _)) if self.has_metrics() => Some(|usage| usage.mem_bytes),
            _ => None,
        };
        // Both sorts are stable: rows that are equal keep their order.
        if let Some(value) = usage {
            let keyed = rows.map(|(index, row)| (self.usage(row).map(value), index));
            let mut keyed: Vec<_> = keyed.collect();
            keyed.sort_by(|a, b| compare_metric_values(a.0, b.0, ascending));
            return keyed.into_iter().map(|(_, index)| index).collect();
        }
        let mut rows: Vec<_> = rows.collect();
        grid::sort_rows(&mut rows, ascending, |(_, row)| match content {
            Some(Content::Namespace) => row.namespace.clone(),
            Some(Content::Name) => row.name.clone(),
            Some(Content::Cell(_, index)) => row
                .cells
                .get(index)
                .map_or_else(String::new, |cell| cell.text.clone()),
            None => String::new(),
        });
        rows.into_iter().map(|(index, _)| index).collect()
    }

    /// Makes the columns wide enough for what is in them.
    fn measure(&mut self) {
        // The columns are also needed to find the cells.
        let mut grid = self.grid.clone();
        for row in self.shown_rows() {
            let cells = (0..grid.columns().len()).map(|index| match self.content(index) {
                Some(Content::Namespace) => (row.namespace.as_str(), false),
                Some(Content::Name) => (row.name.as_str(), false),
                // The usage does not come with the row.
                Some(Content::Cell("CPU" | "Memory", _)) if self.page == Page::Nodes => {
                    (USAGE_AND_BAR, false)
                }
                Some(Content::Cell("CPU" | "Memory", _)) if self.has_metrics() => (USAGE, false),
                Some(Content::Cell(_, index)) => row
                    .cells
                    .get(index)
                    .map_or(("", false), |cell| (cell.text.as_str(), cell.dot.is_some())),
                None => ("", false),
            });
            grid.measure(cells);
        }
        self.grid = grid;
    }

    fn find_insights(&self) -> Option<Insights> {
        if self.page != Page::Deployments || self.rows.is_empty() {
            return None;
        }
        let shown: Vec<&RowView> = self.shown_rows().collect();
        let total = self.rows.iter().filter(|row| self.in_scope(row)).count();
        compute_insights(&shown, total, &self.warned)
    }

    fn take_rows(&mut self, delta: RowDelta) {
        let touched = match &delta {
            RowDelta::Upsert(row) => Some(key_of(row)),
            RowDelta::Delete { namespace, name } => {
                let key = (namespace.clone(), name.clone());
                self.checked.remove(&key);
                Some(key)
            }
            RowDelta::Replace(rows) => {
                self.loaded = true;
                self.fresh = true;
                self.error = None;
                let current: HashSet<Key> = rows.iter().map(key_of).collect();
                self.checked.retain(|key| current.contains(key));
                None
            }
        };
        self.conn.cache.apply(&self.page, delta.clone());
        watch::apply_delta(&mut self.rows, &self.page, delta);
        let open = self.panel.selected.as_ref().map(key_of);
        if open.is_some() && (touched.is_none() || touched == open) {
            self.panel.follow(&self.rows);
        }
    }

    /// Reads the table again. Also the first time.
    fn follow_rows(&self, cx: &mut Context<Self>) {
        let client = self.conn.client.clone();
        let discovery = self.conn.discovery.clone();
        let page = self.page.clone();
        cx.start("rows", move |out| follow(client, discovery, page, out));
    }

    fn delete_checked(&mut self, cx: &mut Context<Self>) {
        self.asking_to_delete = false;
        let targets: Vec<RowView> = self.checked_rows().into_iter().cloned().collect();
        if targets.is_empty() || self.deleting {
            return;
        }
        self.deleting = true;
        let keys: HashSet<Key> = targets.iter().map(key_of).collect();
        let (kind, total) = (self.kind.clone(), keys.len());
        let client = self.conn.client.clone();
        let discovery = self.conn.discovery.clone();
        let page = self.page.clone();
        let work = async move {
            let mut failed = Vec::new();
            for row in targets {
                let deleted =
                    actions::run_action(&client, &page, &discovery, &row.object, Action::Delete);
                if let Err(e) = deleted.await {
                    failed.push((key_of(&row), format!("{e:#}")));
                }
            }
            Ok(failed)
        };
        cx.finish(
            &self.conn.context.name,
            work,
            move |result| describe_deletion(&kind, total, result),
            |result| TableMessage::Deleted(keys, result),
        );
    }

    /// Why the ticked rows cannot be deleted, if that is known.
    pub fn delete_blocked(&self) -> Option<String> {
        if let Some(blocked) = blocked::change(&self.conn) {
            return Some(blocked.reason());
        }
        let need = blocked::delete_need(&self.conn, &self.group, &self.kind);
        let rows = self.checked_rows();
        let refused = |row: &&&RowView| self.conn.access.refuses(&need, &row.namespace, &row.name);
        let row = rows.iter().find(refused)?;
        let reason = Blocked::NotAllowed(need.clone()).reason();
        Some(match row.namespace.as_str() {
            "" => format!("{reason}: {}", row.name),
            namespace => format!("{reason}: {namespace}/{}", row.name),
        })
    }

    /// Why nothing can be created, if so.
    pub fn create_blocked(&self) -> Option<String> {
        blocked::change(&self.conn).map(|blocked| blocked.reason())
    }

    /// Finds out what the user may do with the ticked rows. With many of them,
    /// the cluster tells when they are deleted.
    fn ask_about_checked(&self, cx: &mut Context<Self>) {
        let objects: Vec<(String, String)> = self.checked_rows().into_iter().map(key_of).collect();
        if !(1..=MOST_ASKED).contains(&objects.len()) {
            return;
        }
        let need = blocked::delete_need(&self.conn, &self.group, &self.kind);
        let conn = self.conn.clone();
        cx.start("access of ticked rows", move |out| async move {
            for (namespace, name) in objects {
                let needs = std::slice::from_ref(&need);
                conn.access
                    .ask(&conn.client, needs, &namespace, &name)
                    .await;
            }
            out.send(TableMessage::Panel(PanelMessage::AccessKnown));
        });
    }

    /// A manifest to start a new object of this page from.
    pub fn example(&self) -> Option<String> {
        let kind = crate::actions::gvk_for(&self.page)?;
        let namespace = match &self.namespaces[..] {
            _ if !self.spec.namespaced => None,
            [one] => Some(one.as_str()),
            _ => Some("default"),
        };
        Some(crate::example::manifest(&kind, namespace))
    }

    fn create(&mut self, yaml: String, cx: &mut Context<Self>) {
        let Some(creating) = &mut self.creating else {
            return;
        };
        let replace = creating.replaces.as_ref() == Some(&yaml);
        *creating = Creating {
            busy: true,
            ..Creating::default()
        };
        let namespace = self.default_namespace();
        let client = self.conn.client.clone();
        let session = self.create_session;
        let text = yaml.clone();
        let work = async move {
            if replace {
                let updated = manifest::update(&client, &yaml, namespace.as_deref()).await;
                updated.map(Created::Created)
            } else {
                manifest::create(&client, &yaml, namespace.as_deref()).await
            }
        };
        cx.finish(
            &self.conn.context.name,
            work,
            describe_creation,
            move |result| TableMessage::Created(session, text, result),
        );
    }

    /// A single selected namespace is the default for a new object. Otherwise
    /// the manifest has to say.
    fn default_namespace(&self) -> Option<String> {
        match &self.namespaces[..] {
            [one] => Some(one.clone()),
            _ => None,
        }
    }

    /// Shows what a manifest would do to the object that already has its name.
    fn review_creation(&mut self, yaml: String, cx: &mut Context<Self>) {
        self.create_session += 1;
        let asked = Asked {
            yaml,
            namespace: self.default_namespace(),
            opened: None,
        };
        let review = Reviewing::new(&self.conn, self.create_session, asked);
        self.review = review_dialog::open(review, TableMessage::InReview, cx);
    }

    fn in_review(&mut self, message: ReviewMessage, cx: &mut Context<Self>) {
        let is_open = self.review.is_some();
        match review_dialog::pass(&mut self.review, message, TableMessage::InReview, cx) {
            // Only what was opened from the cluster can be loaded again.
            None | Some(ReviewRequest::LoadAgain) => {}
            Some(ReviewRequest::Back(error)) => {
                if let Some(creating) = &mut self.creating {
                    creating.busy = false;
                    creating.error = error;
                }
            }
            Some(ReviewRequest::Over(ok, text)) => {
                if is_open && self.review.is_none() {
                    self.creating = None;
                }
                self.panel.status = Some((ok, text));
                self.follow_rows(cx);
            }
        }
    }

    fn created(
        &mut self,
        session: u32,
        text: String,
        result: Result<Created>,
        cx: &mut Context<Self>,
    ) {
        let creating = self.creating.as_mut();
        let Some(creating) = creating.filter(|_| self.create_session == session) else {
            self.panel.status = Some(describe_creation(&result));
            self.follow_rows(cx);
            return;
        };
        creating.busy = false;
        match result {
            Ok(Created::Created(message)) => {
                self.creating = None;
                self.panel.status = Some((true, message));
                self.follow_rows(cx);
            }
            Ok(Created::Exists(_)) if self.panel.has_reviews() => {
                creating.busy = true;
                self.review_creation(text, cx);
            }
            Ok(Created::Exists(object)) => {
                creating.error = Some(format!(
                    "{object} already exists and was not changed. Replace overwrites all of it with this text."
                ));
                creating.replaces = Some(text);
            }
            Err(e) => creating.error = Some(format!("{e:#}")),
        }
    }

    fn panel_update(&mut self, message: PanelMessage, cx: &mut Context<Self>) {
        let mut refresh = false;
        cx.part(
            TableMessage::Panel,
            |request| request,
            |inner| {
                self.panel.update(message, inner);
                refresh = inner.take_refresh();
            },
        );
        if refresh {
            self.follow_rows(cx);
        }
    }
}

impl Model for ResourceTable {
    type Message = TableMessage;
    type Request = PanelRequest;

    fn start(&mut self, cx: &mut Context<Self>) {
        self.follow_rows(cx);
        let (group, kind) = (&self.group, &self.kind);
        cx.part(
            TableMessage::Panel,
            |request| request,
            // For all objects of the page at once.
            |inner| {
                self.panel
                    .ask_access(group, kind, vec![Key::default()], inner)
            },
        );
        let client = self.conn.client.clone();
        // The watch of the Deployments does not cover their events.
        if self.page == Page::Deployments {
            let client = client.clone();
            cx.start("warnings", |out| async move {
                while out.send(TableMessage::Warned(
                    cluster_issues::uids_with_warnings(&client).await,
                )) {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                }
            });
        }
        if self.has_metrics() {
            let nodes = self.page == Page::Nodes;
            cx.start("metrics", move |out| async move {
                while out.send(TableMessage::Metrics(fetch_usage(&client, nodes).await)) {
                    tokio::time::sleep(Duration::from_secs(15)).await;
                }
            });
        }
    }

    fn update(&mut self, message: TableMessage, cx: &mut Context<Self>) {
        use TableMessage as M;
        self.outdated |= matches!(
            message,
            M::Rows(_)
                | M::Metrics(_)
                | M::Warned(_)
                | M::Filter(_)
                | M::ShowAll
                | M::Namespaces(_)
                | M::Arrive(_)
        );
        match message {
            M::Panel(message) => self.panel_update(message, cx),
            M::Arrive(JumpTo::Only(what, members)) => {
                self.filter.clear();
                self.panel.selected = None;
                self.only = Some((what, members));
            }
            M::Arrive(jump) => self.panel.want(jump),
            M::Namespaces(namespaces) => self.namespaces = namespaces,
            M::Filter(text) => self.filter = text,
            M::ShowAll => self.only = None,
            // What is being deleted stays ticked until it is known what failed.
            M::Check(..) | M::CheckAll(_) | M::ClearChecked if self.deleting => {}
            M::Check(key, true) => {
                self.checked.insert(key);
                self.ask_about_checked(cx);
            }
            M::Check(key, false) => {
                self.checked.remove(&key);
            }
            M::CheckAll(on) => {
                let keys: Vec<Key> = self.shown_rows().map(key_of).collect();
                if on {
                    self.checked.extend(keys);
                    self.ask_about_checked(cx);
                } else {
                    self.checked.retain(|key| !keys.contains(key));
                }
            }
            M::ClearChecked => self.checked.clear(),
            M::AskToDelete => self.asking_to_delete = true,
            M::CancelDelete => self.asking_to_delete = false,
            M::DeleteChecked => self.delete_checked(cx),
            M::Deleted(keys, result) => {
                if result.as_ref().map_or(true, |failed| !failed.is_empty()) {
                    self.conn.access.forget();
                }
                let status = describe_deletion(&self.kind, keys.len(), &result);
                self.panel.status = Some(status);
                let failed = result.unwrap_or_default();
                let failed: HashSet<Key> = failed.into_iter().map(|(key, _)| key).collect();
                self.checked
                    .retain(|key| !keys.contains(key) || failed.contains(key));
                self.deleting = false;
                self.follow_rows(cx);
            }
            M::OpenCreate => {
                self.panel.status = None;
                self.create_session += 1;
                self.creating = Some(Creating::default());
            }
            M::CancelCreate => {
                self.create_session += 1;
                self.creating = None;
                review_dialog::close(&mut self.review, cx);
            }
            M::Create(yaml) => self.create(yaml, cx),
            M::Created(session, text, result) => self.created(session, text, result, cx),
            M::InReview(message) => self.in_review(message, cx),
            M::Grid(message) => self.outdated |= self.grid.update(message, cx),
            M::Rows(delta) => self.take_rows(delta),
            M::RowsFailed(error) => {
                self.fresh = false;
                self.error = Some(error);
            }
            M::Metrics(result) => {
                self.metrics_loaded = true;
                // Old samples are not kept: they would look like current ones.
                (self.metrics, self.metrics_error) = match result {
                    Ok(usage) => (usage, None),
                    Err(e) => (HashMap::new(), Some(format!("{e:#}"))),
                };
            }
            M::Warned(uids) => self.warned = uids,
        }
    }

    fn settle(&mut self) {
        self.panel.arrive(&self.rows, self.fresh);
        if std::mem::take(&mut self.outdated) {
            self.shown = self.find_shown();
            self.measure();
            self.insights = self.find_insights();
        }
    }
}

/// Keeps the rows of a page as the cluster has them, until it is cancelled.
///
/// Permissions may allow to list but not to watch. The page is then read every
/// five seconds. Any other error passes: it tries again after a while, which
/// gets longer until a watch delivers the full list again.
async fn follow(client: Client, discovery: DiscoveryCache, page: Page, out: Out<TableMessage>) {
    let failed = |e: anyhow::Error| out.send(TableMessage::RowsFailed(format!("{e:#}")));
    let mut pause = Duration::from_secs(1);
    loop {
        let reloaded = Arc::new(AtomicBool::new(false));
        let on_delta = {
            let (out, reloaded) = (out.clone(), reloaded.clone());
            move |delta: RowDelta| {
                if matches!(delta, RowDelta::Replace(_)) {
                    reloaded.store(true, Relaxed);
                }
                out.send(TableMessage::Rows(delta));
            }
        };
        let Err(e) = watch::watch_page(&client, &page, &discovery, on_delta).await else {
            return; // This page has no table.
        };
        if e.downcast_ref::<watch::WatchDenied>().is_some() {
            loop {
                match rows::fetch_rows(&client, &page, &discovery).await {
                    Ok(rows) => out.send(TableMessage::Rows(RowDelta::Replace(rows))),
                    Err(e) => failed(e),
                };
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
        if reloaded.load(Relaxed) {
            pause = Duration::from_secs(1);
        }
        failed(e);
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(Duration::from_secs(30));
    }
}

async fn fetch_usage(client: &Client, nodes: bool) -> Result<HashMap<Key, Usage>> {
    Ok(if nodes {
        let nodes = metrics::fetch_nodes(client).await?.into_iter();
        nodes
            .map(|(name, usage)| ((String::new(), name), usage))
            .collect()
    } else {
        let pods = metrics::fetch_pods(client).await?.into_iter();
        pods.map(|pod| ((pod.namespace, pod.name), pod.usage))
            .collect()
    })
}

fn describe_creation(result: &Result<Created>) -> (bool, String) {
    match result {
        Ok(Created::Created(message)) => (true, message.clone()),
        Ok(Created::Exists(object)) => (
            false,
            format!("{object} already exists and was not changed."),
        ),
        Err(e) => (false, format!("{e:#}")),
    }
}

fn describe_deletion(
    kind: &str,
    total: usize,
    result: &Result<Vec<FailedDeletion>>,
) -> (bool, String) {
    match result {
        Ok(failed) => deletion_result(kind, total, failed),
        Err(e) => (false, format!("{e:#}")),
    }
}

/// The deployments insights bar: a chip set computed over the current
/// (filtered) view, rendered above the deployments table.
#[derive(Clone, Debug, Default)]
pub struct Insights {
    /// Filtered item count + its tooltip text.
    pub items: usize,
    pub items_tooltip: String,
    /// Availability text (e.g. "66.7%", or "n/a" when nothing is wanted).
    pub availability: String,
    /// Status chips, worst first: (status, count).
    pub statuses: Vec<(DeploymentStatus, usize)>,
    /// Distinct namespaces in the view.
    pub namespaces: usize,
    /// Deployments in the view that have at least one warning event.
    pub warnings: usize,
}

/// Compute the insights from the typed deployments behind the visible rows.
/// `total` is the unfiltered (namespace-scoped) count for the Items chip's
/// tooltip; `warn_uids` is the set of involvedObject uids with a Warning
/// event.
fn compute_insights(
    rows: &[&RowView],
    total: usize,
    warn_uids: &HashSet<String>,
) -> Option<Insights> {
    let mut deps: Vec<Deployment> = Vec::new();
    for r in rows {
        match serde_json::from_value::<Deployment>(r.object.clone()) {
            Ok(d) => deps.push(d),
            Err(_) => return None, // not a deployment (or malformed) — hide the bar
        }
    }

    let mut namespaces: Vec<&str> = Vec::new();
    for r in rows {
        if !r.namespace.is_empty() && !namespaces.contains(&r.namespace.as_str()) {
            namespaces.push(r.namespace.as_str());
        }
    }

    let warnings = deps
        .iter()
        .filter(|d| {
            d.metadata
                .uid
                .as_deref()
                .is_some_and(|uid| warn_uids.contains(uid))
        })
        .count();

    Some(Insights {
        items: rows.len(),
        items_tooltip: deployment_status::item_count_text(rows.len(), total),
        availability: deployment_status::availability_text(&deps),
        statuses: deployment_status::count_by_status(deps.iter().map(DeploymentStatus::of)),
        namespaces: namespaces.len(),
        warnings,
    })
}

fn row_in_namespace_scope(namespaced: bool, namespace: &str, selected: &[String]) -> bool {
    !namespaced || selected.is_empty() || selected.iter().any(|name| name == namespace)
}

fn visible_table_columns(
    defaults: &[String],
    saved: Option<Vec<String>>,
    legacy_pods: bool,
) -> Vec<String> {
    let Some(saved) = saved else {
        return defaults.to_vec();
    };
    let mut ordered = Vec::new();
    for column in saved {
        if defaults.contains(&column) && !ordered.contains(&column) {
            ordered.push(column);
        }
    }
    // Old Pod settings predate this column, so show it on migration. New
    // settings use a separate key, allowing the user to hide it permanently.
    if legacy_pods && !ordered.iter().any(|column| column == "Controlled By") {
        ordered.push("Controlled By".to_string());
    }
    ordered
}

fn migrate_table_columns(
    defaults: &[String],
    old: Option<Vec<String>>,
    legacy_pods: bool,
    additions: &[&str],
) -> Vec<String> {
    let columns = visible_table_columns(defaults, old, legacy_pods);
    // Put the new metrics near the name without disturbing the relative
    // ordering or visibility of the user's existing columns.
    let mut ordered: Vec<String> = additions
        .iter()
        .filter(|name| defaults.iter().any(|column| column == **name))
        .map(|name| (*name).to_string())
        .collect();
    ordered.extend(
        columns
            .into_iter()
            .filter(|column| !additions.contains(&column.as_str())),
    );
    ordered
}

fn deletion_result(kind: &str, total: usize, failed: &[FailedDeletion]) -> (bool, String) {
    if failed.is_empty() {
        return (true, format!("Deleted {total} {kind} resource(s)."));
    }
    let some = failed.iter().take(3);
    let some: Vec<String> = some
        .map(|((_, name), error)| format!("{name}: {error}"))
        .collect();
    let message = format!(
        "Deleted {} of {total}; {} failed. {}",
        total - failed.len(),
        failed.len(),
        some.join(" · ")
    );
    (false, message)
}

fn node_metric_percent(column: &str, usage: metrics::Usage, node: &Value) -> Option<f64> {
    type Parser = fn(&str) -> Option<f64>;
    let (value, capacity, parser): (f64, &str, Parser) = if column == "CPU" {
        (usage.cpu_cores, "/status/capacity/cpu", metrics::parse_cpu)
    } else {
        (
            usage.mem_bytes,
            "/status/capacity/memory",
            metrics::parse_bytes,
        )
    };
    let total = node
        .pointer(capacity)
        .and_then(Value::as_str)
        .and_then(parser)
        .filter(|total| *total > 0.0)?;
    Some(value / total * 100.0)
}

fn compare_metric_values(a: Option<f64>, b: Option<f64>, ascending: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (Some(a), Some(b)) => {
            let ord = a.partial_cmp(&b).unwrap_or(Ordering::Equal);
            if ascending {
                ord
            } else {
                ord.reverse()
            }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Namespace and name of an object that was not deleted, and why.
pub type FailedDeletion = ((String, String), String);

#[cfg(test)]
mod column_tests {
    use super::{
        compare_metric_values, migrate_table_columns, node_metric_percent, row_in_namespace_scope,
        visible_table_columns,
    };
    use crate::{page::Page, rows};

    #[test]
    fn namespace_selection_does_not_hide_cluster_scoped_resources() {
        let selected = vec!["default".to_string()];
        let mut node = k8s_openapi::api::core::v1::Node::default();
        node.metadata.name = Some("node-1".to_string());
        let node_row = rows::node_row(&node);
        assert_eq!(node_row.name, "node-1");
        assert!(row_in_namespace_scope(
            rows::kind_spec(&Page::Nodes, &crate::discovery::DiscoveryCache::default()).namespaced,
            &node_row.namespace,
            &selected
        ));
        assert!(row_in_namespace_scope(true, "default", &selected));
        assert!(!row_in_namespace_scope(true, "other", &selected));
        assert!(row_in_namespace_scope(true, "other", &[]));
    }

    #[test]
    fn legacy_pod_columns_gain_controller_but_new_preferences_can_hide_it() {
        let defaults =
            rows::kind_spec(&Page::Pods, &crate::discovery::DiscoveryCache::default()).columns;
        let saved = vec!["Status".to_string(), "Age".to_string()];
        assert_eq!(
            visible_table_columns(&defaults, Some(saved.clone()), true),
            vec!["Status", "Age", "Controlled By"]
        );
        assert_eq!(
            visible_table_columns(&defaults, Some(saved), false),
            vec!["Status", "Age"]
        );
        assert!(visible_table_columns(&defaults, None, true).contains(&"Controlled By".to_string()));
    }

    #[test]
    fn metric_columns_migrate_without_reenabling_old_hidden_columns() {
        let defaults =
            rows::kind_spec(&Page::Pods, &crate::discovery::DiscoveryCache::default()).columns;
        let old = vec!["Age".to_string(), "Status".to_string()];
        assert_eq!(
            migrate_table_columns(
                &defaults,
                Some(old.clone()),
                false,
                &["CPU", "Memory", "QoS"]
            ),
            vec!["CPU", "Memory", "QoS", "Age", "Status"]
        );
        assert_eq!(
            visible_table_columns(&defaults, Some(old), false),
            vec!["Age", "Status"]
        );
    }

    #[test]
    fn numeric_metric_sort_and_node_capacity_do_not_treat_missing_as_zero() {
        use podscope_observability::metrics::Usage;
        use std::cmp::Ordering;
        assert_eq!(
            compare_metric_values(Some(0.1), Some(1.0), true),
            Ordering::Less
        );
        assert_eq!(
            compare_metric_values(Some(0.1), None, false),
            Ordering::Less
        );
        let node = serde_json::json!({"status": {"capacity": {"cpu": "4", "memory": "2Gi"}}});
        let usage = Usage {
            cpu_cores: 2.0,
            mem_bytes: 1024.0 * 1024.0 * 1024.0,
        };
        assert_eq!(node_metric_percent("CPU", usage, &node), Some(50.0));
        assert_eq!(node_metric_percent("Memory", usage, &node), Some(50.0));
        assert_eq!(
            node_metric_percent("CPU", usage, &serde_json::json!({})),
            None
        );
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::model::{Inbox, Runner};
    use crate::object_menu::{Command, DetailTab, What};
    use crate::test_support::{conn, conn_to_one, row};

    fn table(page: Page) -> ResourceTable {
        let conn = conn();
        let spec = rows::kind_spec(&page, &conn.discovery);
        let grid = make_grid(&page, &spec, ("test", "test"), None, HashMap::new());
        ResourceTable::with_grid(conn, page, Vec::new(), Place::native(true), spec, grid)
    }

    fn send(table: &mut ResourceTable, message: TableMessage) -> Context<ResourceTable> {
        let mut cx = Context::default();
        table.update(message, &mut cx);
        table.settle();
        cx
    }

    fn pod(namespace: &str, name: &str, restarts: &str) -> RowView {
        let mut row = row(namespace, name);
        row.object["kind"] = json!("Pod");
        let columns = rows::kind_spec(&Page::Pods, &DiscoveryCache::default()).columns;
        let cells = columns.iter().map(|column| CellView {
            text: if column == "Restarts" { restarts } else { "-" }.to_string(),
            class: "",
            dot: None,
        });
        row.cells = cells.collect();
        row
    }

    /// Three pods: `a/one`, `a/two` and `b/three`.
    fn pods() -> ResourceTable {
        let mut table = table(Page::Pods);
        let rows = vec![
            pod("a", "one", "10"),
            pod("a", "two", "9"),
            pod("b", "three", "0"),
        ];
        send(&mut table, TableMessage::Rows(RowDelta::Replace(rows)));
        table
    }

    fn names(table: &ResourceTable) -> Vec<&str> {
        table.shown_rows().map(|row| row.name.as_str()).collect()
    }

    fn key(namespace: &str, name: &str) -> Key {
        (namespace.to_string(), name.to_string())
    }

    #[test]
    fn a_row_is_found_by_its_object_until_that_is_gone() {
        let mut table = pods();
        send(&mut table, TableMessage::Filter("three".into()));
        let found = |table: &ResourceTable| table.find(&key("a", "two")).is_some();
        assert!(found(&table), "also when it is filtered out");
        assert!(table.find(&key("b", "two")).is_none());
        let rows = vec![pod("a", "one", "10")];
        send(&mut table, TableMessage::Rows(RowDelta::Replace(rows)));
        assert!(!found(&table));
    }

    fn sort(table: &mut ResourceTable, name: &str) {
        send(table, TableMessage::Grid(GridMessage::Sort(name.into())));
    }

    /// The names of the columns, in their order.
    fn columns(table: &ResourceTable) -> Vec<String> {
        let shown = table.grid().layout(1000.0).into_iter();
        shown.map(|column| column.name).collect()
    }

    #[test]
    fn work_depends_on_the_page() {
        let started = |page| {
            let mut cx = Context::default();
            table(page).start(&mut cx);
            cx.started()
        };
        assert_eq!(started(Page::Pods), ["rows", "access", "metrics"]);
        assert_eq!(started(Page::Deployments), ["rows", "access", "warnings"]);
        assert_eq!(started(Page::ConfigMaps), ["rows", "access"]);
    }

    #[test]
    fn filters_namespaces_and_sorting_choose_what_is_shown() {
        let mut table = pods();
        assert_eq!(names(&table), ["one", "two", "three"]);
        sort(&mut table, "Restarts");
        assert_eq!(names(&table), ["three", "two", "one"]);
        sort(&mut table, "Restarts");
        assert_eq!(names(&table), ["one", "two", "three"]);
        sort(&mut table, "Name");
        assert_eq!(names(&table), ["one", "three", "two"]);

        send(&mut table, TableMessage::Namespaces(vec!["a".into()]));
        send(&mut table, TableMessage::Filter("TWO".into()));
        assert_eq!(names(&table), ["two"]);
        assert_eq!(table.count_text(), "1 of 3");
        send(&mut table, TableMessage::Filter("no such pod".into()));
        assert_eq!(table.empty_text().as_deref(), Some("No Pods found"));
    }

    #[test]
    fn columns_are_as_wide_as_their_texts() {
        let mut table = pods();
        let width = |table: &ResourceTable| {
            let shown = table.grid().layout(3000.0);
            shown
                .iter()
                .find(|shown| shown.name == "Node")
                .unwrap()
                .width
        };
        let before = width(&table);
        let at = table.spec.columns.iter().position(|name| name == "Node");
        let no_cell = || CellView {
            text: String::new(),
            class: "",
            dot: None,
        };
        let mut wide = row("shop", "web");
        wide.cells.resize(table.spec.columns.len(), no_cell());
        wide.cells[at.unwrap()].text = "a-node-with-a-long-name.example.com".into();
        send(
            &mut table,
            TableMessage::Rows(RowDelta::Replace(vec![wide])),
        );
        assert!(width(&table) > before + 100.0);
    }

    #[test]
    fn the_usage_of_a_node_has_room_beside_its_bar() {
        let (bar, gap) = (55.0, 7.0);
        let width = |text| grid::text_width(text, false);
        assert!(width(USAGE_AND_BAR) >= width(USAGE) + bar + gap);
    }

    #[test]
    fn usage_is_shown_found_and_sorted_by_value() {
        let mut table = pods();
        assert!(!table.metrics_text().unwrap().0);
        let usage = |cpu_cores| Usage {
            cpu_cores,
            mem_bytes: 1024.0,
        };
        let samples = [
            (key("a", "one"), usage(2.0)),
            (key("b", "three"), usage(0.5)),
        ];
        send(&mut table, TableMessage::Metrics(Ok(samples.into())));
        assert_eq!(table.metrics_text(), None);
        sort(&mut table, "CPU");
        // Without a sample is not zero: it comes last.
        assert_eq!(names(&table), ["three", "one", "two"]);
        let expected = metrics::fmt_cpu(0.5);
        let facts = table.facts(table.row(0).unwrap());
        assert!(facts.contains(&("CPU".to_string(), expected)));

        send(
            &mut table,
            TableMessage::Metrics(Err(anyhow::anyhow!("no server"))),
        );
        assert_eq!(names(&table), ["one", "two", "three"]);
        assert!(table.metrics_text().unwrap().0);
    }

    #[test]
    fn a_cluster_without_metrics_is_not_an_error() {
        let mut table = pods();
        let hints = |table: &ResourceTable| {
            let hint = |name| Some(format!("{name}: {}", table.column_hint(name)?));
            ["Name", "CPU", "Memory", "Age"]
                .into_iter()
                .filter_map(hint)
                .collect::<Vec<_>>()
        };
        assert!(hints(&table).is_empty());
        let absent = Err(anyhow::anyhow!(metrics::NOT_INSTALLED));
        send(&mut table, TableMessage::Metrics(absent));
        assert_eq!(table.metrics_text(), None);
        assert_eq!(
            hints(&table),
            [
                "CPU: No values: this cluster has no metrics-server",
                "Memory: No values: this cluster has no metrics-server"
            ]
        );
        send(&mut table, TableMessage::Metrics(Ok(HashMap::new())));
        assert!(hints(&table).is_empty());
    }

    #[test]
    fn the_details_follow_their_object() {
        let mut table = pods();
        let open = table.row(0).unwrap().clone();
        send(&mut table, TableMessage::Panel(PanelMessage::Open(open)));
        send(
            &mut table,
            TableMessage::Rows(RowDelta::Upsert(pod("a", "one", "11"))),
        );
        let selected = table.panel.selected.clone().unwrap();
        assert!(selected.cells.iter().any(|cell| cell.text == "11"));
        assert!(table.is_selected(table.row(0).unwrap()));
        let gone = RowDelta::Delete {
            namespace: "a".into(),
            name: "one".into(),
        };
        send(&mut table, TableMessage::Rows(gone));
        assert_eq!(table.panel.selected, None);
    }

    #[test]
    fn a_jump_waits_for_current_rows() {
        let object = |name: &str| {
            TableMessage::Arrive(JumpTo::Object {
                kind: "Pod".into(),
                namespace: "a".into(),
                name: name.into(),
                tab: DetailTab::Events,
            })
        };
        let mut table = table(Page::Pods);
        send(&mut table, object("one"));
        assert_eq!((&table.panel.selected, &table.panel.status), (&None, &None));
        let rows = vec![pod("a", "one", "0")];
        send(&mut table, TableMessage::Rows(RowDelta::Replace(rows)));
        assert_eq!(table.panel.selected.as_ref().unwrap().name, "one");
        assert_eq!(table.panel.tab, DetailTab::Events);

        send(&mut table, object("other"));
        let text = "Pod other of namespace a is not in this list.";
        assert_eq!(table.panel.status, Some((false, text.to_string())));

        let only = JumpTo::Only("Pods of web".into(), Members::OwnedBy("uid".into()));
        send(&mut table, TableMessage::Arrive(only));
        assert_eq!((table.only_text(), table.len()), (Some("Pods of web"), 0));
        send(&mut table, TableMessage::ShowAll);
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn only_ticked_rows_in_sight_are_deleted() {
        let mut table = pods();
        send(&mut table, TableMessage::CheckAll(true));
        assert!(table.all_checked());
        send(&mut table, TableMessage::Namespaces(vec!["a".into()]));
        assert_eq!(
            table.checked_text().as_deref(),
            Some("2 selected, 1 more hidden by the filter")
        );
        send(&mut table, TableMessage::AskToDelete);
        assert!(table.asking_to_delete);
        assert_eq!(send(&mut table, TableMessage::DeleteChecked).changes(), 1);
        assert!(table.deleting && !table.asking_to_delete);
        // Not twice, and the ticks stay until it is known what failed.
        assert_eq!(send(&mut table, TableMessage::DeleteChecked).changes(), 0);
        send(&mut table, TableMessage::ClearChecked);
        assert_eq!(table.checked.len(), 3);

        let keys = HashSet::from([key("a", "one"), key("a", "two")]);
        let failed = vec![(key("a", "two"), "denied".to_string())];
        let cx = send(&mut table, TableMessage::Deleted(keys, Ok(failed)));
        assert_eq!(cx.started(), ["rows"]);
        assert_eq!(
            table.checked,
            HashSet::from([key("a", "two"), key("b", "three")])
        );
        assert!(!table.deleting && !table.panel.status.as_ref().unwrap().0);
    }

    #[test]
    fn creating_what_exists_offers_the_web_view_to_replace_it() {
        let mut table = pods();
        table.panel = ObjectPanel::new(conn(), Place::web(true));
        send(&mut table, TableMessage::OpenCreate);
        assert_eq!(
            send(&mut table, TableMessage::Create("a: 1".into())).changes(),
            1
        );
        assert!(table.creating.as_ref().unwrap().busy);
        let session = table.create_session;
        let exists = || Ok(Created::Exists("ConfigMap a".into()));
        send(
            &mut table,
            TableMessage::Created(session, "a: 1".into(), exists()),
        );
        assert_eq!(table.creating.as_ref().unwrap().apply_label(), "Replace");

        // The outcome for a text that was cancelled goes above the table.
        send(&mut table, TableMessage::CancelCreate);
        send(&mut table, TableMessage::OpenCreate);
        send(
            &mut table,
            TableMessage::Created(session, "a: 1".into(), exists()),
        );
        assert_eq!(table.creating, Some(Creating::default()));
        assert!(!table.panel.status.as_ref().unwrap().0);
    }

    /// Does what the work says until something is so.
    fn wait(
        table: &mut ResourceTable,
        runner: &mut Runner<TableMessage>,
        inbox: &mut Inbox<TableMessage>,
        until: fn(&ResourceTable) -> bool,
    ) {
        while !until(table) {
            let batch = futures::executor::block_on(inbox.next_batch()).unwrap();
            runner.step(table, batch);
        }
    }

    #[test]
    fn creating_what_exists_shows_what_replacing_it_would_do() {
        let map = |value: &str| {
            json!({
                "apiVersion": "v1", "kind": "ConfigMap",
                "metadata": {"name": "a", "namespace": "shop"},
                "data": {"key": value},
            })
        };
        let (conn, cluster) = conn_to_one(map("old"));
        let spec = rows::kind_spec(&Page::ConfigMaps, &conn.discovery);
        let grid = make_grid(
            &Page::ConfigMaps,
            &spec,
            ("test", "test"),
            None,
            HashMap::new(),
        );
        let place = Place::native(true);
        let mut table =
            ResourceTable::with_grid(conn, Page::ConfigMaps, Vec::new(), place, spec, grid);
        let (mut runner, mut inbox) = Runner::new();
        let text = serde_yaml_ng::to_string(&map("new")).unwrap();
        runner.step(
            &mut table,
            [TableMessage::OpenCreate, TableMessage::Create(text)],
        );
        let shown = |table: &ResourceTable| {
            let review = table.review.as_ref();
            review.is_some_and(|review| review.shown().is_some())
        };
        wait(&mut table, &mut runner, &mut inbox, shown);
        let review = table.review.as_ref().unwrap();
        assert!(review.can_save());
        assert_eq!(review.shown().unwrap().changes(), "1 change");
        let remark = &review.remarks()[0];
        assert!(remark.contains("ConfigMap a exists already"), "{remark}");
        assert_eq!(cluster.lock().unwrap().changes, ["POST", "PUT dry run"]);

        let mut cx = Context::default();
        table.update(TableMessage::InReview(ReviewMessage::Back), &mut cx);
        assert!(table.review.is_none());
        assert_eq!(table.creating, Some(Creating::default()));

        let text = serde_yaml_ng::to_string(&map("new")).unwrap();
        runner.step(&mut table, [TableMessage::Create(text)]);
        wait(&mut table, &mut runner, &mut inbox, shown);
        runner.step(&mut table, [TableMessage::InReview(ReviewMessage::Save)]);
        wait(&mut table, &mut runner, &mut inbox, |table| {
            table.creating.is_none()
        });
        let status = Some((true, "Updated ConfigMap a".to_string()));
        assert_eq!(table.panel.status, status);
        assert_eq!(cluster.lock().unwrap().object["data"]["key"], "new");
    }

    #[test]
    fn a_reset_brings_back_the_columns_of_the_first_start() {
        for (page, first) in [
            (Page::Pods, ["Namespace", "Name", "CPU", "Memory", "QoS"]),
            (Page::Nodes, ["Name", "CPU", "Memory", "Taints", "Status"]),
        ] {
            let mut table = table(page);
            assert_eq!(columns(&table)[..5], first);
            send(
                &mut table,
                TableMessage::Grid(GridMessage::Show("CPU".into(), false)),
            );
            assert!(!columns(&table).contains(&"CPU".to_string()));
            send(&mut table, TableMessage::Grid(GridMessage::ResetColumns));
            assert_eq!(columns(&table)[..5], first);
        }
    }

    #[test]
    fn choices_of_earlier_versions_are_kept() {
        let spec = rows::kind_spec(&Page::Pods, &DiscoveryCache::default());
        let ready = spec
            .columns
            .iter()
            .position(|name| name == "Ready")
            .unwrap();
        let saved = Some(vec!["Ready".to_string(), "Age".to_string()]);
        let widths = [("name".to_string(), 333), (format!("data:{ready}"), 99)];
        let grid = make_grid(&Page::Pods, &spec, ("k", "k"), saved, widths.into());
        let shown = grid.layout(500.0).into_iter();
        let shown: Vec<_> = shown.map(|column| (column.name, column.width)).collect();
        let names: Vec<&str> = shown.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["Namespace", "Name", "Ready", "Age"]);
        assert_eq!((shown[1].1, shown[2].1), (333.0, 99.0));
    }

    #[test]
    fn a_cell_belongs_to_its_column_wherever_that_is() {
        let mut table = pods();
        let texts = |table: &ResourceTable| {
            let row = table.row(0).unwrap();
            let shown = table.grid().layout(1000.0).into_iter();
            let texts = shown.map(|column| table.cell_at(row, column.index).cell.text.clone());
            texts.collect::<Vec<_>>()
        };
        assert_eq!(texts(&table)[..2], ["a", "one"]);
        let (name, to) = ("Name".to_string(), "Namespace".to_string());
        send(
            &mut table,
            TableMessage::Grid(GridMessage::Move { name, to }),
        );
        assert_eq!(texts(&table)[..2], ["one", "a"]);
    }

    #[test]
    fn a_change_from_the_menu_reads_the_table_again() {
        let mut table = pods();
        let row = table.row(0).unwrap().clone();
        let command = Command::Request(What::Act(Action::Delete));
        let run = PanelMessage::Run {
            group: String::new(),
            kind: "Pod".into(),
            row,
            command,
        };
        send(&mut table, TableMessage::Panel(run));
        let confirm = PanelMessage::Confirm(Action::Delete);
        assert_eq!(send(&mut table, TableMessage::Panel(confirm)).changes(), 1);
        let changed = PanelMessage::Changed(Ok("Deleted.".into()));
        let mut cx = send(&mut table, TableMessage::Panel(changed));
        assert_eq!(cx.started(), ["rows"]);
        assert!(cx.take_requests().is_empty());
    }
}
