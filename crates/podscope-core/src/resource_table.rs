//! The table of one kind of resource: its rows, how they are filtered, sorted
//! and ticked, its columns, and what is created or deleted from it.

use std::borrow::Cow;
use std::cmp::Ordering;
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
use crate::cluster_issues;
use crate::discovery::DiscoveryCache;
use crate::k8s::ClusterConn;
use crate::model::{Context, Model, Out};
use crate::object_menu::JumpTo;
use crate::object_panel::{ObjectPanel, PanelMessage, PanelRequest};
use crate::page::Page;
use crate::rows::{self, CellView, KindSpec, RowView};
use crate::settings;
use crate::watch::{self, RowDelta};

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

/// The columns of a table that the user can choose, order and resize.
struct Columns {
    /// Where the choice is kept in the settings, and where the widths are.
    chosen_key: String,
    widths_key: String,
    chosen: Vec<String>,
    widths: HashMap<String, u16>,
}

impl Columns {
    fn keys(page: &Page) -> (String, String) {
        let widths = match page {
            Page::Generic(id) => format!("generic:{id}"),
            _ => format!("page:{}", page.title()),
        };
        let chosen = match page {
            Page::Pods => "page:Pods:v3".to_string(),
            Page::Nodes => "page:Nodes:v2".to_string(),
            _ => widths.clone(),
        };
        (chosen, widths)
    }

    /// The columns that a later version added next to the name.
    fn added(page: &Page) -> &'static [&'static str] {
        match page {
            Page::Pods => &["CPU", "Memory", "QoS"],
            Page::Nodes => &["CPU", "Memory", "Taints"],
            _ => &[],
        }
    }

    /// The columns of a new user, which are also those after a reset.
    fn first(page: &Page, defaults: &[String]) -> Vec<String> {
        migrate_table_columns(defaults, None, false, Self::added(page))
    }

    fn load(page: &Page, defaults: &[String]) -> Self {
        let (chosen_key, widths_key) = Self::keys(page);
        let saved = settings::load_table_columns(&chosen_key);
        let chosen = if saved.is_some() {
            visible_table_columns(defaults, saved, false)
        } else {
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
            match old {
                Some(_) => migrate_table_columns(defaults, old, legacy_pods, Self::added(page)),
                None => Self::first(page, defaults),
            }
        };
        Self {
            widths: settings::load_table_column_widths(&widths_key),
            chosen_key,
            widths_key,
            chosen,
        }
    }
}

/// The head of a column.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    /// The name, with an arrow if the table is sorted by it.
    pub text: String,
    pub label: String,
    /// What [`TableMessage::Sort`] takes.
    pub sort: usize,
    /// What the messages about widths take.
    pub key: String,
    pub width: u16,
    /// Why the column has no values, if that is so in the whole cluster.
    pub hint: Option<String>,
}

/// A cell of a column that the user chose.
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

/// An entry of the list of columns to choose from.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnChoice {
    pub name: String,
    pub shown: bool,
    pub can_move_up: bool,
    pub can_move_down: bool,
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
    /// The column and whether it is ascending.
    sort: Option<(usize, bool)>,
    /// The rows to show, in order: indices into `rows`.
    shown: Vec<usize>,
    insights: Option<Insights>,
    outdated: bool,

    checked: HashSet<Key>,
    pub asking_to_delete: bool,
    pub deleting: bool,
    pub creating: Option<Creating>,
    /// Counts the times the editor was opened or cancelled, to tell the outcome
    /// for the text in it from that for an earlier one.
    create_session: u32,
    columns: Columns,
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
    Sort(usize),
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

    ShowColumn(String, bool),
    /// Move a column one place earlier or later.
    MoveColumn {
        name: String,
        later: bool,
    },
    ResetColumns,
    /// While dragging. [`TableMessage::SaveWidths`] ends it.
    SetWidth(String, i32),
    SaveWidths,
    /// Change a width with the keyboard.
    ChangeWidth(String, i32),
    ResetWidths,

    // From the work in the background.
    Rows(RowDelta),
    RowsFailed(String),
    Metrics(Result<HashMap<Key, Usage>>),
    Warned(HashSet<String>),
}

impl ResourceTable {
    pub fn new(conn: ClusterConn, page: Page, namespaces: Vec<String>, main_window: bool) -> Self {
        let spec = rows::kind_spec(&page, &conn.discovery);
        let columns = Columns::load(&page, &spec.columns);
        Self::with_columns(conn, page, namespaces, main_window, spec, columns)
    }

    fn with_columns(
        conn: ClusterConn,
        page: Page,
        namespaces: Vec<String>,
        main_window: bool,
        spec: KindSpec,
        columns: Columns,
    ) -> Self {
        let gvk = actions::gvk_for(&page);
        let has_menu = gvk.is_some();
        let (group, kind) = match gvk {
            Some(gvk) => (gvk.group, gvk.kind),
            None => (String::new(), page.title()),
        };
        Self {
            panel: ObjectPanel::new(conn.clone(), main_window),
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
            sort: None,
            shown: Vec::new(),
            insights: None,
            outdated: true,
            checked: HashSet::new(),
            asking_to_delete: false,
            deleting: false,
            creating: None,
            create_session: 0,
            columns,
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
        format!("{} of {}", self.shown.len(), self.rows.len())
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

    pub fn headers(&self) -> Vec<Header> {
        let first = usize::from(self.spec.namespaced);
        let mut headers = Vec::new();
        if self.spec.namespaced {
            headers.push(("Namespace", 0, "namespace".to_string()));
        }
        headers.push(("Name", first, "name".to_string()));
        headers.extend(self.shown_columns().map(|(name, index)| {
            // Hidden columns keep their place, so that sorting stays the same
            // when the user changes what is shown.
            (name, first + 1 + index, format!("data:{index}"))
        }));
        let headers = headers.into_iter().map(|(label, sort, key)| {
            let saved = self.columns.widths.get(&key);
            Header {
                text: sort_label(label, self.sort, sort),
                label: label.to_string(),
                sort,
                width: match saved {
                    Some(width) => clamp_column_width((*width).into()),
                    None => default_column_width(&key, label),
                },
                hint: self.column_hint(label),
                key,
            }
        });
        headers.collect()
    }

    fn column_hint(&self, label: &str) -> Option<String> {
        let is_usage = self.has_metrics() && matches!(label, "CPU" | "Memory");
        let error = self.metrics_error.as_ref().filter(|_| is_usage)?;
        is_absent(error).then(|| format!("No values: {error}"))
    }

    /// The chosen columns with their place in the cells of a row.
    fn shown_columns(&self) -> impl Iterator<Item = (&str, usize)> {
        self.columns.chosen.iter().filter_map(|name| {
            let index = self.spec.columns.iter().position(|column| column == name)?;
            Some((name.as_str(), index))
        })
    }

    /// The cells of a row after its name.
    pub fn cells<'a>(&'a self, row: &'a RowView) -> impl Iterator<Item = TableCell<'a>> {
        let usage = self.usage(row);
        self.shown_columns().filter_map(move |(name, index)| {
            let used =
                usage.filter(|_| self.page == Page::Nodes && matches!(name, "CPU" | "Memory"));
            Some(TableCell {
                cell: self.cell(row, usage, index)?,
                is_cpu: name == "CPU",
                used: used.and_then(|usage| node_metric_percent(name, usage, &row.object)),
            })
        })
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

    pub fn column_choices(&self) -> Vec<ColumnChoice> {
        let chosen = &self.columns.chosen;
        let choices = self.spec.columns.iter().map(|name| {
            let place = chosen.iter().position(|column| column == name);
            ColumnChoice {
                name: name.clone(),
                shown: place.is_some(),
                can_move_up: place.is_some_and(|place| place > 0),
                can_move_down: place.is_some_and(|place| place + 1 < chosen.len()),
            }
        });
        choices.collect()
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
        let Some((column, ascending)) = self.sort else {
            return rows.map(|(index, _)| index).collect();
        };
        let first = usize::from(self.spec.namespaced) + 1;
        let name = column.checked_sub(first);
        let name = name.and_then(|index| self.spec.columns.get(index));
        let usage: Option<fn(Usage) -> f64> = match name.map(String::as_str) {
            Some("CPU") if self.has_metrics() => Some(|usage| usage.cpu_cores),
            Some("Memory") if self.has_metrics() => Some(|usage| usage.mem_bytes),
            _ => None,
        };
        // Both sorts are stable: rows that are equal keep their order.
        if let Some(value) = usage {
            let keyed = rows.map(|(index, row)| (self.usage(row).map(value), index));
            let mut keyed: Vec<_> = keyed.collect();
            keyed.sort_by(|a, b| compare_metric_values(a.0, b.0, ascending));
            return keyed.into_iter().map(|(_, index)| index).collect();
        }
        let namespaced = self.spec.namespaced;
        let keyed =
            rows.map(|(index, row)| (SortKey::of(sort_text(row, column, namespaced)), index));
        let mut keyed: Vec<_> = keyed.collect();
        keyed.sort_by(|a, b| {
            let order = a.0.compare(&b.0);
            if ascending {
                order
            } else {
                order.reverse()
            }
        });
        keyed.into_iter().map(|(_, index)| index).collect()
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

    fn create(&mut self, yaml: String, cx: &mut Context<Self>) {
        let Some(creating) = &mut self.creating else {
            return;
        };
        let replace = creating.replaces.as_ref() == Some(&yaml);
        *creating = Creating {
            busy: true,
            ..Creating::default()
        };
        // A single selected namespace is the default for the object. Otherwise
        // the manifest has to say.
        let namespace = match &self.namespaces[..] {
            [one] => Some(one.clone()),
            _ => None,
        };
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
            Ok(Created::Exists(object)) => {
                creating.error = Some(format!(
                    "{object} already exists and was not changed. Replace overwrites all of it with this text."
                ));
                creating.replaces = Some(text);
            }
            Err(e) => creating.error = Some(format!("{e:#}")),
        }
    }

    fn save_columns(&self, cx: &mut Context<Self>) {
        let (key, chosen) = (self.columns.chosen_key.clone(), self.columns.chosen.clone());
        cx.save(move || settings::save_table_columns(&key, &chosen));
    }

    fn save_widths(&self, cx: &mut Context<Self>) {
        let (key, widths) = (self.columns.widths_key.clone(), self.columns.widths.clone());
        cx.save(move || settings::save_table_column_widths(&key, &widths));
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
                | M::Sort(_)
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
            M::Sort(column) => {
                let ascending = self.sort != Some((column, true));
                self.sort = Some((column, ascending));
            }
            // What is being deleted stays ticked until it is known what failed.
            M::Check(..) | M::CheckAll(_) | M::ClearChecked if self.deleting => {}
            M::Check(key, true) => {
                self.checked.insert(key);
            }
            M::Check(key, false) => {
                self.checked.remove(&key);
            }
            M::CheckAll(on) => {
                let keys: Vec<Key> = self.shown_rows().map(key_of).collect();
                if on {
                    self.checked.extend(keys);
                } else {
                    self.checked.retain(|key| !keys.contains(key));
                }
            }
            M::ClearChecked => self.checked.clear(),
            M::AskToDelete => self.asking_to_delete = true,
            M::CancelDelete => self.asking_to_delete = false,
            M::DeleteChecked => self.delete_checked(cx),
            M::Deleted(keys, result) => {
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
            }
            M::Create(yaml) => self.create(yaml, cx),
            M::Created(session, text, result) => self.created(session, text, result, cx),
            M::ShowColumn(name, on) => {
                let chosen = &mut self.columns.chosen;
                chosen.retain(|column| self.spec.columns.contains(column));
                if !on {
                    chosen.retain(|column| *column != name);
                } else if self.spec.columns.contains(&name) && !chosen.contains(&name) {
                    chosen.push(name);
                }
                self.save_columns(cx);
            }
            M::MoveColumn { name, later } => {
                let chosen = &mut self.columns.chosen;
                let from = chosen.iter().position(|column| *column == name);
                let to = from.and_then(|from| match later {
                    true => Some(from + 1).filter(|to| *to < chosen.len()),
                    false => from.checked_sub(1),
                });
                if let (Some(from), Some(to)) = (from, to) {
                    chosen.swap(from, to);
                    self.save_columns(cx);
                }
            }
            M::ResetColumns => {
                self.columns.chosen = Columns::first(&self.page, &self.spec.columns);
                self.save_columns(cx);
            }
            M::SetWidth(key, width) => {
                self.columns.widths.insert(key, clamp_column_width(width));
            }
            M::SaveWidths => self.save_widths(cx),
            M::ChangeWidth(key, by) => {
                let header = self.headers().into_iter().find(|header| header.key == key);
                if let Some(header) = header {
                    let width = clamp_column_width(i32::from(header.width) + by);
                    self.columns.widths.insert(key, width);
                    self.save_widths(cx);
                }
            }
            M::ResetWidths => {
                self.columns.widths.clear();
                self.save_widths(cx);
            }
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

/// The text of a cell, for sorting. Texts of different sorts are kept apart,
/// so that a column with a mix of them has one order.
enum SortKey {
    Fraction((i64, i64)),
    Duration(f64),
    Number(f64),
    Text(String),
}

impl SortKey {
    fn of(text: String) -> Self {
        if let Some(fraction) = parse_frac(&text) {
            Self::Fraction(fraction)
        } else if let Some(seconds) = parse_duration_secs(&text) {
            Self::Duration(seconds)
        } else if let Ok(number) = text.trim().parse() {
            Self::Number(number)
        } else {
            Self::Text(text)
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Fraction(_) => 0,
            Self::Duration(_) => 1,
            Self::Number(_) => 2,
            Self::Text(_) => 3,
        }
    }

    fn compare(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Fraction(a), Self::Fraction(b)) => a.cmp(b),
            (Self::Duration(a), Self::Duration(b)) | (Self::Number(a), Self::Number(b)) => {
                a.total_cmp(b)
            }
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        }
    }
}

const MIN_COLUMN_WIDTH: i32 = 72;
const MAX_COLUMN_WIDTH: i32 = 720;

fn clamp_column_width(width: i32) -> u16 {
    width.clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH) as u16
}

fn default_column_width(key: &str, label: &str) -> u16 {
    match key {
        "namespace" => 180,
        "name" => 240,
        _ => match label.to_ascii_lowercase().as_str() {
            "age" => 110,
            "status" | "type" | "ready" | "replicas" => 130,
            "message" => 360,
            "node" | "hosts" | "url" => 220,
            _ => 160,
        },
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

/// Header label with the sort indicator for the active column.
fn sort_label(label: &str, sort: Option<(usize, bool)>, idx: usize) -> String {
    match sort {
        Some((c, true)) if c == idx => format!("{label} ▲"),
        Some((c, false)) if c == idx => format!("{label} ▼"),
        _ => label.to_string(),
    }
}

/// Display text of sort column `col` for a row: 0 = namespace (namespaced
/// kinds only), then name, then the kind's cells in order.
fn sort_text(row: &RowView, col: usize, namespaced: bool) -> String {
    let name_col = if namespaced { 1 } else { 0 };
    if col < name_col {
        return row.namespace.clone();
    }
    if col == name_col {
        return row.name.clone();
    }
    row.cells
        .get(col - name_col - 1)
        .map(|c| c.text.clone())
        .unwrap_or_default()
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

/// "3/3" → (3, 3).
fn parse_frac(s: &str) -> Option<(i64, i64)> {
    let (a, b) = s.split_once('/')?;
    let a: i64 = a.trim().parse().ok()?;
    let b: i64 = b.trim().parse().ok()?;
    Some((a, b))
}

/// "5m32s" / "2d4h" / "1w" → total seconds; `None` unless the whole string
/// is a pure duration.
fn parse_duration_secs(s: &str) -> Option<f64> {
    let mut total = 0f64;
    let mut num = String::new();
    let mut any = false;
    for ch in s.trim().chars() {
        if ch.is_ascii_digit() || ch == '.' {
            num.push(ch);
        } else if matches!(ch, 'w' | 'd' | 'h' | 'm' | 's') {
            let mult = match ch {
                'w' => 604_800.0,
                'd' => 86_400.0,
                'h' => 3_600.0,
                'm' => 60.0,
                _ => 1.0,
            };
            total += num.parse::<f64>().ok()? * mult;
            num.clear();
            any = true;
        } else {
            return None;
        }
    }
    if any && num.is_empty() {
        Some(total)
    } else {
        None
    }
}

/// Namespace and name of an object that was not deleted, and why.
pub type FailedDeletion = ((String, String), String);

#[cfg(test)]
mod column_tests {
    use super::{
        clamp_column_width, compare_metric_values, default_column_width, migrate_table_columns,
        node_metric_percent, row_in_namespace_scope, visible_table_columns,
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

    #[test]
    fn column_widths_stay_within_resizer_bounds() {
        assert_eq!(clamp_column_width(-20), 72);
        assert_eq!(clamp_column_width(240), 240);
        assert_eq!(clamp_column_width(900), 720);
    }

    #[test]
    fn default_widths_keep_name_columns_wide_and_age_compact() {
        assert_eq!(default_column_width("name", "Name"), 240);
        assert_eq!(default_column_width("namespace", "Namespace"), 180);
        assert_eq!(default_column_width("data:4", "Age"), 110);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::object_menu::{Command, DetailTab, What};
    use crate::test_support::{conn, row};

    fn table(page: Page) -> ResourceTable {
        let conn = conn();
        let spec = rows::kind_spec(&page, &conn.discovery);
        let (chosen_key, widths_key) = Columns::keys(&page);
        let columns = Columns {
            chosen_key,
            widths_key,
            chosen: spec.columns.clone(),
            widths: HashMap::new(),
        };
        ResourceTable::with_columns(conn, page, Vec::new(), true, spec, columns)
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

    fn sort_index(table: &ResourceTable, label: &str) -> usize {
        let headers = table.headers();
        headers
            .iter()
            .find(|head| head.label == label)
            .unwrap()
            .sort
    }

    #[test]
    fn work_depends_on_the_page() {
        let started = |page| {
            let mut cx = Context::default();
            table(page).start(&mut cx);
            cx.started()
        };
        assert_eq!(started(Page::Pods), ["rows", "metrics"]);
        assert_eq!(started(Page::Deployments), ["rows", "warnings"]);
        assert_eq!(started(Page::ConfigMaps), ["rows"]);
    }

    #[test]
    fn filters_namespaces_and_sorting_choose_what_is_shown() {
        let mut table = pods();
        assert_eq!(names(&table), ["one", "two", "three"]);
        let restarts = sort_index(&table, "Restarts");
        send(&mut table, TableMessage::Sort(restarts));
        assert_eq!(names(&table), ["three", "two", "one"]);
        send(&mut table, TableMessage::Sort(restarts));
        assert_eq!(names(&table), ["one", "two", "three"]);
        assert!(table.headers().iter().any(|head| head.text == "Restarts ▼"));

        send(&mut table, TableMessage::Namespaces(vec!["a".into()]));
        send(&mut table, TableMessage::Filter("TWO".into()));
        assert_eq!(names(&table), ["two"]);
        assert_eq!(table.count_text(), "1 of 3");
        send(&mut table, TableMessage::Filter("no such pod".into()));
        assert_eq!(table.empty_text().as_deref(), Some("No Pods found"));
    }

    #[test]
    fn a_mixed_column_has_one_order() {
        let mut keys: Vec<String> = ["1x", "10", "5", "2d", "1/2", "3h", "a"]
            .map(String::from)
            .to_vec();
        keys.sort_by(|a, b| SortKey::of(a.clone()).compare(&SortKey::of(b.clone())));
        assert_eq!(keys, ["1/2", "3h", "2d", "5", "10", "1x", "a"]);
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
        let cpu = sort_index(&table, "CPU");
        send(&mut table, TableMessage::Sort(cpu));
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
            let headers = table.headers().into_iter();
            let hints = headers.filter_map(|h| Some(format!("{}: {}", h.label, h.hint?)));
            hints.collect::<Vec<_>>()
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
    fn creating_what_exists_offers_to_replace_the_same_text() {
        let mut table = pods();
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

    #[test]
    fn a_reset_brings_back_the_columns_of_the_first_start() {
        for (page, ahead) in [(Page::Pods, "QoS"), (Page::Nodes, "Taints")] {
            let mut table = table(page.clone());
            let first = Columns::first(&page, &table.spec.columns);
            assert_eq!(first[..3], ["CPU", "Memory", ahead]);
            send(&mut table, TableMessage::ShowColumn("CPU".into(), false));
            send(&mut table, TableMessage::ResetColumns);
            assert_eq!(table.columns.chosen, first);
        }
    }

    #[test]
    fn columns_can_be_hidden_moved_and_resized() {
        let mut table = table(Page::Pods);
        let first = table.spec.columns[0].clone();
        let second = table.spec.columns[1].clone();
        let move_first = |later| TableMessage::MoveColumn {
            name: first.clone(),
            later,
        };
        send(&mut table, move_first(false));
        assert_eq!(table.columns.chosen[0], first);
        send(&mut table, move_first(true));
        assert_eq!(table.columns.chosen[..2], [second.clone(), first.clone()]);
        send(&mut table, TableMessage::ShowColumn(first.clone(), false));
        assert!(!table.headers().iter().any(|head| head.label == first));
        send(&mut table, TableMessage::ShowColumn("made up".into(), true));
        assert!(!table.columns.chosen.contains(&"made up".to_string()));

        let width = |table: &ResourceTable| table.headers()[1].width;
        let before = width(&table);
        send(&mut table, TableMessage::ChangeWidth("name".into(), 16));
        assert_eq!(width(&table), before + 16);
        send(&mut table, TableMessage::SetWidth("name".into(), 5));
        assert_eq!(width(&table), 72);
        send(&mut table, TableMessage::ResetWidths);
        assert_eq!(width(&table), before);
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
