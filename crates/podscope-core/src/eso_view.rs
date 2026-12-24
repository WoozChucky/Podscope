//! What the External Secrets pages show.

use std::time::Duration;

use kube::Client;
use podscope_integrations::eso::{
    self,
    dashboard::{self, Activity, Attention, Dashboard, Figure, ManagedSecret, Snapshot, StoreRow},
    EsoView, ListProblem, ListTarget,
};
use podscope_integrations::VersionCache;

use crate::dashboard::{jump, Board, Card, Section};
use crate::grid::{Cell, GridMessage};
use crate::k8s::ClusterConn;
use crate::model::{Context, Model};
use crate::object_menu::{DetailTab, Jump};
use crate::page::Page;
use crate::rows::{format_age, RowView};

/// Stands for External Secrets on pages without anything to list.
pub const ICON: &str = "☁";

/// Shown instead of a page when the cluster has no External Secrets CRDs.
pub const NOT_INSTALLED: &str = "External Secrets Operator is not installed on this cluster";
pub const NOT_INSTALLED_HINT: &str =
    "No external-secrets.io CRDs were found. Install the External \
     Secrets Operator and this page will populate automatically.";

/// Shown when nothing the dashboard needs may be listed.
pub const NOT_ALLOWED: &str = "Not allowed to list External Secrets resources";
pub const NOT_ALLOWED_HINT: &str =
    "This page needs permission to list at least one of externalsecrets, \
     secretstores, clustersecretstores and clusterexternalsecrets \
     (API group external-secrets.io) in all namespaces.";

/// Shown when the operator is installed but has nothing to do.
pub const NOTHING_CREATED: &str = "No external secrets or stores yet";
pub const NOTHING_CREATED_HINT: &str =
    "The operator is installed. It copies values from a secret provider into \
     Kubernetes Secrets and keeps them up to date. Create a SecretStore that \
     says how to reach the provider, then an ExternalSecret that says what to copy.";

/// The guide of the operator.
pub const GETTING_STARTED: &str =
    "https://external-secrets.io/latest/introduction/getting-started/";
pub const OPEN_GUIDE: &str = "Open the getting started guide";

/// Open a URL in the system browser (no extra dependency: `start` on the
/// empty-title trick). `cmd` interprets the text, so only constants are
/// accepted and never anything read from a cluster.
pub fn open_url(url: &'static str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .spawn();
    }
    #[cfg(not(windows))]
    let _ = url;
}

// ---------------------------------------------------------------- list ----

/// The columns after namespace and name of a page that lists `targets`.
pub fn columns(targets: &[ListTarget]) -> &'static [&'static str] {
    targets
        .first()
        .map(eso::columns_for_target)
        .unwrap_or(&["Age"])
}

/// What one attempt to list the kinds of a page led to.
#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    /// `None` when it is unknown what there is, so that earlier rows can stay.
    pub rows: Option<Vec<RowView>>,
    /// Whether at least one kind could be listed.
    pub any_listed: bool,
    /// The cluster has none of the kinds.
    pub not_installed: bool,
    pub problem: Option<String>,
}

impl Listing {
    /// From the rows of each kind, or why there are none.
    fn new(results: Vec<(&str, Result<Vec<RowView>, ListProblem>)>) -> Self {
        let mut all: Vec<RowView> = Vec::new();
        let mut any_ok = false;
        let mut problems: Vec<(&str, ListProblem)> = Vec::new();
        for (kind, result) in results {
            match result {
                Ok(rows) => {
                    any_ok = true;
                    all.extend(rows);
                }
                Err(problem) => problems.push((kind, problem)),
            }
        }
        // Kinds that are not installed are left out, e.g. on the
        // Generators page. Any other problem is shown next to the kinds
        // that could be listed, so that it does not look like "none".
        let problem = eso::describe_problems(&problems);
        Self {
            rows: (any_ok || problem.is_none()).then_some(all),
            any_listed: any_ok,
            not_installed: !any_ok && problem.is_none(),
            problem,
        }
    }
}

/// Lists the objects of all `targets`, one kind after the other.
pub async fn list(client: &Client, versions: &VersionCache, targets: &[ListTarget]) -> Listing {
    let mut results = Vec::new();
    for t in targets {
        let result = match eso::list_target(client, versions, t).await {
            Ok(objs) => Ok(eso::rows_for_target(t, &objs)),
            Err(e) => Err(ListProblem::from(&e)),
        };
        results.push((t.kind, result));
    }
    Listing::new(results)
}

/// The kind of the object. Some pages list several.
pub fn kind_of(row: &RowView) -> &str {
    row.object["kind"].as_str().unwrap_or_default()
}

/// Tells rows apart. Some pages list several kinds, whose objects can share a name.
pub fn row_key(row: &RowView) -> String {
    format!("{}/{}/{}", kind_of(row), row.namespace, row.name)
}

/// `query` must be lowercase.
fn is_visible(row: &RowView, namespaces: &[String], query: &str) -> bool {
    // Cluster-scoped objects belong to no namespace, so choosing some does not
    // rule them out.
    let in_scope =
        namespaces.is_empty() || row.namespace.is_empty() || namespaces.contains(&row.namespace);
    let matches = |text: &str| text.to_lowercase().contains(query);
    in_scope
        && (matches(&row.name)
            || matches(&row.namespace)
            || row.cells.iter().any(|cell| matches(&cell.text)))
}

/// The rows in the chosen namespaces, or in all if none is chosen, that contain
/// `filter` in any column.
pub fn visible_rows(rows: &[RowView], namespaces: &[String], filter: &str) -> Vec<RowView> {
    let q = filter.to_lowercase();
    rows.iter()
        .filter(|r| is_visible(r, namespaces, &q))
        .cloned()
        .collect()
}

// ------------------------------------------------------------- dashboard ---

pub const LOADING: &str = "Loading External Secrets status…";
pub const NOT_LOADED: &str = "The status of External Secrets could not be loaded";

pub const ATTENTION_COLUMNS: [&str; 5] = ["Status", "Kind", "Namespace", "Name", "Message"];
pub const STORE_COLUMNS: [&str; 6] = [
    "Status",
    "Kind",
    "Namespace",
    "Name",
    "Provider",
    "External secrets",
];
pub const EVENT_COLUMNS: [&str; 6] = [
    "Reason",
    "Object",
    "Namespace",
    "Count",
    "Last seen",
    "Message",
];
pub const SECRET_COLUMNS: [&str; 4] = [
    "Referenced by a pod",
    "Namespace",
    "Secret",
    "External secret",
];

/// How the operator does: figures by health, what needs attention, the stores
/// and their use, recent operator events and the managed Secrets.
pub struct EsoDashboard {
    conn: ClusterConn,
    snapshot: Option<Snapshot>,
    board: Board,
    /// Why the last attempt failed.
    pub error: Option<String>,
}

/// What the dashboard has to show.
pub enum EsoStatus<'a> {
    Loading,
    /// Nothing could be read yet. [`EsoDashboard::error`] says why.
    Failed,
    NotInstalled,
    NotAllowed,
    /// The operator is there, but has nothing to do.
    Unused,
    Known(&'a Board),
}

impl EsoDashboard {
    pub fn new(conn: ClusterConn) -> Self {
        Self {
            conn,
            snapshot: None,
            board: Board {
                sections: vec![
                    Section::new(
                        "Needs attention",
                        "external-secrets:attention",
                        &ATTENTION_COLUMNS,
                    ),
                    Section::new("Stores", "external-secrets:stores", &STORE_COLUMNS),
                    Section::new(
                        "Recent operator events",
                        "external-secrets:events",
                        &EVENT_COLUMNS,
                    ),
                    Section::new(
                        "Managed Kubernetes Secrets",
                        "external-secrets:managed",
                        &SECRET_COLUMNS,
                    ),
                ],
                ..Board::default()
            },
            error: None,
        }
    }

    pub fn status(&self) -> EsoStatus<'_> {
        match &self.snapshot {
            Some(Snapshot::NotInstalled) => EsoStatus::NotInstalled,
            Some(Snapshot::NotAllowed) => EsoStatus::NotAllowed,
            Some(Snapshot::Empty) => EsoStatus::Unused,
            Some(Snapshot::Figures(_)) => EsoStatus::Known(&self.board),
            None | Some(Snapshot::Unreachable(_)) if self.error.is_some() => EsoStatus::Failed,
            None | Some(Snapshot::Unreachable(_)) => EsoStatus::Loading,
        }
    }

    fn show(&mut self, dashboard: &Dashboard) {
        let board = &mut self.board;
        board.warning = dashboard.incomplete.clone();
        board.cards = dashboard.figures.iter().map(card).collect();
        board.sections[0].badge = dashboard.attention.len();
        let rows = dashboard.attention.iter().map(attention_row);
        board.fill(0, attention_note(dashboard), rows);
        let stores = dashboard.stores.iter().flatten().map(store_row);
        board.fill(1, stores_note(dashboard), stores);
        let events = dashboard.activity.as_deref().unwrap_or_default();
        let rows = events.iter().take(SHOWN_EVENTS).map(event_row);
        board.fill(2, activity_note(dashboard), rows);
        board.sections[2].more = hidden_events_text(events.len());
        let secrets = dashboard.managed_secrets.iter().flatten();
        let note = Some(managed_secrets_note(dashboard));
        board.fill(3, note, secrets.map(secret_row));
    }

    /// Says so when the status is not that of right now.
    pub fn stale_text(&self) -> Option<&'static str> {
        let is_stale = self.error.is_some() && self.snapshot.is_some();
        is_stale.then_some("Refresh failed · Showing earlier status")
    }
}

pub enum EsoMessage {
    Read(Snapshot),
    /// Something about the columns of a section.
    Grid(usize, GridMessage),
}

impl Model for EsoDashboard {
    type Message = EsoMessage;
    type Request = ();

    /// Looks now and every ten seconds from then on.
    fn start(&mut self, cx: &mut Context<Self>) {
        let client = self.conn.client.clone();
        let versions = self.conn.integration_versions.clone();
        cx.start("status", move |out| async move {
            while out.send(EsoMessage::Read(
                dashboard::snapshot(&client, &versions).await,
            )) {
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });
    }

    fn update(&mut self, message: EsoMessage, cx: &mut Context<Self>) {
        match message {
            EsoMessage::Grid(section, message) => self.board.update(section, message, cx),
            // Older figures say more than none.
            EsoMessage::Read(Snapshot::Unreachable(error)) => self.error = Some(error),
            EsoMessage::Read(current) => {
                if let Snapshot::Figures(dashboard) = &current {
                    self.show(dashboard);
                }
                self.snapshot = Some(current);
                self.error = None;
            }
        }
    }
}

/// Operator events shown, newest first. Busy clusters have one per secret.
const SHOWN_EVENTS: usize = 30;

/// What to say about the events beyond [`SHOWN_EVENTS`], if there are any.
fn hidden_events_text(total: usize) -> Option<String> {
    let hidden = total.saturating_sub(SHOWN_EVENTS);
    (hidden > 0).then(|| format!("{hidden} older entries are not shown"))
}

/// What to say instead of the list of what needs attention.
fn attention_note(dashboard: &Dashboard) -> Option<String> {
    let text = if !dashboard.attention.is_empty() {
        return None;
    } else if dashboard.incomplete.is_some() {
        "Nothing among the resources that could be listed"
    } else {
        "Nothing needs attention"
    };
    Some(text.to_string())
}

/// What to say instead of the stores.
fn stores_note(dashboard: &Dashboard) -> Option<String> {
    match &dashboard.stores {
        Err(problem) => Some(problem_text("stores", problem)),
        Ok(stores) if stores.is_empty() && dashboard.incomplete.is_some() => {
            Some("No stores among the resources that could be listed".to_string())
        }
        Ok(stores) if stores.is_empty() => Some("No stores".to_string()),
        Ok(_) => None,
    }
}

/// What to say instead of the operator events.
fn activity_note(dashboard: &Dashboard) -> Option<String> {
    match &dashboard.activity {
        Err(problem) => Some(problem.clone()),
        Ok(activity) if activity.is_empty() => Some("No recent events".to_string()),
        Ok(_) => None,
    }
}

/// What to say above the managed Secrets, or instead of them.
fn managed_secrets_note(dashboard: &Dashboard) -> String {
    match &dashboard.managed_secrets {
        Err(problem) => problem_text("external secrets", problem),
        Ok(secrets) if secrets.is_empty() => "The operator has not written any Secrets".to_string(),
        Ok(secrets) => usage_text(secrets, dashboard.pods_problem.as_deref()),
    }
}

fn problem_text(what: &str, problem: &ListProblem) -> String {
    eso::describe_problems(&[(what, problem.clone())])
        .unwrap_or_else(|| "Not installed on this cluster".to_string())
}

fn usage_text(secrets: &[ManagedSecret], pods_problem: Option<&str>) -> String {
    if let Some(problem) = pods_problem {
        return format!("{problem}, so it is unknown which Secrets are used");
    }
    let used = secrets.iter().filter(|s| s.used == Some(true)).count();
    let unused = secrets.len() - used;
    format!(
        "{used} referenced by a pod in the same namespace, {unused} not. \
         Those may still be used in other ways, for example by an Ingress."
    )
}

/// Whether a pod refers to a managed Secret, in a word.
fn used_text(used: Option<bool>) -> &'static str {
    match used {
        Some(true) => "Yes",
        Some(false) => "No",
        None => "Unknown",
    }
}

/// How many external secrets read from a store.
fn used_by_text(used_by: Option<usize>) -> String {
    used_by.map_or("Unknown".to_string(), |n| n.to_string())
}

/// The number on a card and what it says below its title.
fn figure_text(figure: &Figure) -> (String, String) {
    match &figure.counts {
        Ok(counts) if counts.total == 0 => ("0".to_string(), "None exist".to_string()),
        Ok(counts) => {
            let parts: Vec<String> = counts
                .by_health
                .iter()
                .map(|(label, count)| format!("{label}: {count}"))
                .collect();
            (counts.total.to_string(), parts.join(" · "))
        }
        Err(problem) => {
            let reason = match problem {
                ListProblem::NotInstalled => "Not installed",
                ListProblem::NotAllowed => "Not allowed to list",
                ListProblem::Failed(_) => "Could not be listed",
            };
            ("–".to_string(), reason.to_string())
        }
    }
}

fn card(figure: &Figure) -> Card {
    let (count, detail) = figure_text(figure);
    let counts = figure.counts.as_ref().ok();
    // The most serious one comes first.
    let worst = counts.and_then(|counts| counts.by_health.first());
    Card {
        count,
        label: figure.title,
        detail,
        state: worst.map(|(health, _)| match *health {
            "Ready" => "ok",
            "Not ready" => "error",
            _ => "warning",
        }),
        page: Page::ExternalSecrets(figure.view),
    }
}

fn page_of(kind: &str) -> Page {
    Page::ExternalSecrets(EsoView::of_kind(kind))
}

fn attention_row(object: &Attention) -> (Jump, Vec<Cell>) {
    let Attention {
        status,
        kind,
        namespace,
        name,
        message,
    } = object;
    let cells = vec![
        Cell::from(status.clone()),
        Cell::text(*kind),
        Cell::dim(namespace),
        Cell::text(name),
        Cell::dim(message),
    ];
    let to = jump(page_of(kind), kind, namespace, name, DetailTab::Summary);
    (to, cells)
}

fn store_row(row: &StoreRow) -> (Jump, Vec<Cell>) {
    let (kind, store) = (row.store.kind, &row.store);
    let cells = vec![
        Cell::from(row.status.clone()),
        Cell::text(kind),
        Cell::dim(&store.namespace),
        Cell::text(&store.name),
        Cell::dim(&row.provider),
        Cell::text(used_by_text(row.used_by)),
    ];
    let page = Page::ExternalSecrets(EsoView::SecretStores);
    let to = jump(
        page,
        kind,
        &store.namespace,
        &store.name,
        DetailTab::Summary,
    );
    (to, cells)
}

fn event_row(event: &Activity) -> (Jump, Vec<Cell>) {
    let Activity {
        kind,
        namespace,
        name,
        reason,
        ..
    } = event;
    let cells = vec![
        Cell::state(reason, if event.warning { "warning" } else { "ok" }),
        Cell::text(format!("{kind}/{name}")),
        Cell::dim(namespace),
        Cell::text(event.count.to_string()),
        Cell::dim(format_age(event.last_seen)),
        Cell::dim(&event.message),
    ];
    let to = jump(page_of(kind), kind, namespace, name, DetailTab::Events);
    (to, cells)
}

fn secret_row(secret: &ManagedSecret) -> (Jump, Vec<Cell>) {
    let (namespace, name) = (&secret.namespace, &secret.name);
    let cells = vec![
        Cell::text(used_text(secret.used)),
        Cell::dim(namespace),
        Cell::text(name),
        Cell::dim(secret.external_secrets.join(", ")),
    ];
    let to = jump(Page::Secrets, "Secret", namespace, name, DetailTab::Summary);
    (to, cells)
}

#[cfg(test)]
mod tests {
    use super::*;
    use podscope_integrations::eso::dashboard::Counts;
    use serde_json::json;

    fn row(kind: &str, namespace: &str, name: &str) -> RowView {
        RowView {
            namespace: namespace.into(),
            name: name.into(),
            cells: Vec::new(),
            object: json!({ "kind": kind }),
            ts: 0,
        }
    }

    #[test]
    fn namespace_filter_keeps_cluster_scoped_objects() {
        let shop = ["shop".to_string()];
        assert!(is_visible(&row("SecretStore", "shop", "a"), &shop, ""));
        assert!(!is_visible(&row("SecretStore", "other", "a"), &shop, ""));
        assert!(is_visible(&row("ClusterSecretStore", "", "a"), &shop, ""));
        assert!(!is_visible(&row("ClusterSecretStore", "", "a"), &shop, "b"));
    }

    #[test]
    fn objects_of_different_kinds_are_different_rows() {
        assert_ne!(
            row_key(&row("Password", "shop", "db")),
            row_key(&row("UUID", "shop", "db"))
        );
    }

    #[test]
    fn figure_tells_none_from_unknown() {
        let text = |counts| {
            figure_text(&Figure {
                title: "Secret Stores",
                view: EsoView::SecretStores,
                counts,
            })
        };
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        let none = Counts {
            total: 0,
            by_health: vec![],
        };
        let some = Counts {
            total: 3,
            by_health: vec![("Not ready", 1), ("Ready", 2)],
        };
        assert_eq!(text(Ok(none)), pair("0", "None exist"));
        assert_eq!(text(Ok(some)), pair("3", "Not ready: 1 · Ready: 2"));
        assert_eq!(
            text(Err(ListProblem::NotAllowed)),
            pair("–", "Not allowed to list")
        );
        assert_eq!(
            text(Err(ListProblem::NotInstalled)),
            pair("–", "Not installed")
        );
    }

    #[test]
    fn usage_is_not_guessed_without_pods() {
        let secret = |used| ManagedSecret {
            namespace: "shop".into(),
            name: "db".into(),
            external_secrets: vec!["db".into()],
            used,
        };
        let known = [secret(Some(false)), secret(Some(true)), secret(Some(true))];
        assert!(usage_text(&known, None).starts_with("2 referenced by a pod"));
        let text = usage_text(&[secret(None)], Some("Not allowed to list pods"));
        assert!(text.contains("Not allowed to list pods") && text.contains("unknown"));
    }

    #[test]
    fn kinds_that_are_not_installed_are_left_out() {
        let list = |name| Ok(vec![row("UUID", "shop", name)]);
        let failed = || Err(ListProblem::Failed("timeout".into()));

        let some = Listing::new(vec![
            ("UUID", list("a")),
            ("Password", Err(ListProblem::NotInstalled)),
        ]);
        assert_eq!(some.rows.unwrap().len(), 1);
        assert!(some.any_listed && some.problem.is_none() && !some.not_installed);

        let partial = Listing::new(vec![("UUID", list("a")), ("Password", failed())]);
        assert_eq!(partial.rows.unwrap().len(), 1);
        assert!(partial.any_listed && !partial.not_installed);
        assert_eq!(partial.problem.unwrap(), "Could not list Password: timeout");

        let none = Listing::new(vec![("UUID", Err(ListProblem::NotInstalled))]);
        assert_eq!(none.rows, Some(vec![]));
        assert!(none.not_installed && !none.any_listed);

        let unknown = Listing::new(vec![("UUID", failed())]);
        assert_eq!(unknown.rows, None);
        assert!(!unknown.not_installed && !unknown.any_listed);
    }

    fn no_figures() -> Dashboard {
        Dashboard {
            figures: vec![],
            incomplete: None,
            attention: vec![],
            stores: Ok(vec![]),
            managed_secrets: Ok(vec![]),
            pods_problem: None,
            activity: Ok(vec![]),
        }
    }

    #[test]
    fn earlier_figures_stay_when_the_cluster_cannot_be_reached() {
        let mut page = EsoDashboard::new(crate::test_support::conn());
        let send = |page: &mut EsoDashboard, message| {
            page.update(EsoMessage::Read(message), &mut Context::default());
        };
        assert!(matches!(page.status(), EsoStatus::Loading));
        send(&mut page, Snapshot::Unreachable("timeout".into()));
        assert!(matches!(page.status(), EsoStatus::Failed));
        assert_eq!(page.stale_text(), None);

        send(&mut page, Snapshot::Figures(no_figures()));
        assert_eq!(page.error, None);
        send(&mut page, Snapshot::Unreachable("timeout".into()));
        assert!(matches!(page.status(), EsoStatus::Known(_)));
        assert!(page.stale_text().is_some());

        send(&mut page, Snapshot::Empty);
        assert!(matches!(page.status(), EsoStatus::Unused));
        assert_eq!(page.stale_text(), None);
    }

    #[test]
    fn empty_parts_of_the_dashboard_say_why() {
        let mut dashboard = no_figures();
        let notes = |d: &Dashboard| {
            [
                attention_note(d).unwrap(),
                stores_note(d).unwrap(),
                activity_note(d).unwrap(),
                managed_secrets_note(d),
            ]
        };
        assert_eq!(
            notes(&dashboard),
            [
                "Nothing needs attention",
                "No stores",
                "No recent events",
                "The operator has not written any Secrets",
            ]
        );
        dashboard.incomplete = Some("Not allowed to list some".into());
        dashboard.activity = Err("Not allowed to list events".into());
        dashboard.managed_secrets = Err(ListProblem::NotInstalled);
        assert_eq!(
            notes(&dashboard),
            [
                "Nothing among the resources that could be listed",
                "No stores among the resources that could be listed",
                "Not allowed to list events",
                "Not installed on this cluster",
            ]
        );
    }

    #[test]
    fn events_left_out_are_counted() {
        assert_eq!(hidden_events_text(SHOWN_EVENTS), None);
        assert_eq!(
            hidden_events_text(SHOWN_EVENTS + 2).unwrap(),
            "2 older entries are not shown"
        );
    }
}
