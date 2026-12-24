//! The External Secrets section: a dashboard (figures, what needs attention,
//! stores, operator events, managed Secrets) and list pages for the
//! operator's kinds.

use std::time::Duration;

use dioxus::prelude::*;

use crate::app::{AskSeed, Page};
use crate::eso::dashboard::{
    self, Activity, Attention, Dashboard, Figure, ManagedSecret, Snapshot, StoreRow,
};
use crate::eso::{self, EsoView, ListProblem};
use crate::k8s::ClusterConn;
use crate::rows::RowView;
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx};
use crate::ui::dock::DockRequest;
use crate::ui::loading::LoadingIndicator;
use crate::ui::object_details::{detail_facts, ObjectDetails};
use crate::ui::object_menu::{
    row_menu, use_jump_arrival, DetailTab, Jump, MenuTargets, ObjectDialogs,
};
use crate::ui::resource_list::render_cell;
use crate::ui::resource_list::use_main_window;

const GETTING_STARTED: &str = "https://external-secrets.io/latest/introduction/getting-started/";

/// Open a URL in the system browser (no extra dependency: `start` on the
/// empty-title trick). `cmd` interprets the text, so only constants are
/// accepted and never anything read from a cluster.
fn open_url(url: &'static str) {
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

/// Placeholder shown when the cluster has no External Secrets CRDs.
fn not_installed(title: &str) -> Element {
    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "{title}" }
            }
            div { class: "page-body",
                div { class: "page-placeholder",
                    div { class: "placeholder-icon", "☁" }
                    div { "External Secrets Operator is not installed on this cluster" }
                    div {
                        class: "dim",
                        style: "margin-top: 8px; max-width: 520px;",
                        "No external-secrets.io CRDs were found. Install the External \
                         Secrets Operator and this page will populate automatically."
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- list ----

/// One ESO kind list (or all generator kinds): polling list, client-side
/// filter, read-only details drawer (status + YAML).
#[component]
pub fn EsoListPage(
    conn: ClusterConn,
    view: EsoView,
    /// The pane this page is in, to tell which jumps are meant for it.
    pane_key: String,
    ns_filter: Vec<String>,
    on_jump: EventHandler<Jump>,
    on_ask_ai: EventHandler<AskSeed>,
    on_open_dock: EventHandler<DockRequest>,
) -> Element {
    let targets: Vec<eso::ListTarget> = eso::list_targets(view).unwrap_or_default();
    let title = view.title();

    let mut rows = use_signal(Vec::<RowView>::new);
    let mut error = use_signal(|| None::<String>);
    let mut loaded = use_signal(|| false);
    let mut partial = use_signal(|| false);
    let mut crd_missing = use_signal(|| false);
    let mut filter = use_signal(String::new);
    let selected = use_signal(|| None::<RowView>);
    let status = use_signal(|| None::<(bool, String)>);
    let menu = use_menu_ctx();
    let menu_targets = MenuTargets {
        on_jump,
        on_ask_ai,
        on_open_dock,
        request: use_signal(|| None),
        status,
        selected,
        tab: use_signal(DetailTab::default),
        namespaces: None,
        main_window: use_main_window(),
    };
    use_jump_arrival(
        pane_key,
        Page::ExternalSecrets(view),
        rows,
        loaded,
        menu_targets,
        |_, _| {},
    );

    let client = use_signal(|| conn.client.clone());
    let versions = use_signal(|| conn.integration_versions.clone());
    let columns = targets
        .first()
        .map(eso::columns_for_target)
        .unwrap_or(&["Age"]);
    let group = targets.first().map_or("", |target| target.group);
    let poll_targets = targets.clone();
    let mut poll = use_future(move || {
        // FnMut: clone out of the capture rather than moving it.
        let poll_targets = poll_targets.clone();
        async move {
            let client = client.read().clone();
            let versions = versions.read().clone();
            loop {
                let mut all: Vec<RowView> = Vec::new();
                let mut any_ok = false;
                let mut problems: Vec<(&str, ListProblem)> = Vec::new();
                for t in &poll_targets {
                    match eso::list_target(&client, &versions, t).await {
                        Ok(objs) => {
                            any_ok = true;
                            all.extend(eso::rows_for_target(t, &objs));
                        }
                        Err(e) => problems.push((t.kind, ListProblem::from(&e))),
                    }
                }
                // Kinds that are not installed are left out, e.g. on the
                // Generators page. Any other problem is shown next to the kinds
                // that could be listed, so that it does not look like "none".
                let problem = eso::describe_problems(&problems);
                crd_missing.set(!any_ok && problem.is_none());
                if any_ok || problem.is_none() {
                    rows.set(all);
                }
                partial.set(any_ok);
                error.set(problem);
                loaded.set(true);
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    });

    let q = filter.read().to_lowercase();
    let visible: Vec<RowView> = rows
        .read()
        .iter()
        .filter(|r| is_visible(r, &ns_filter, &q))
        .cloned()
        .collect();

    let err = error.read().clone();
    let has_err = err.is_some();
    let is_loaded = *loaded.read();
    let crd_missing_value = *crd_missing.read();
    let filter_value = filter.read().clone();
    let total = rows.read().len();
    let selected_row = selected.read().clone();

    if crd_missing_value {
        return not_installed(title);
    }

    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "{title}" }
                span { class: "toolbar-meta", "{visible.len()} of {total}" }
                div { class: "toolbar-spacer" }
                input {
                    class: "search-box",
                    r#type: "text",
                    placeholder: "Filter…",
                    value: "{filter_value}",
                    oninput: move |ev: FormEvent| filter.set(ev.value()),
                }
            }
            if let Some(e) = err {
                if partial() {
                    div { class: "page-status warn", style: "white-space: pre-wrap;", "{e}" }
                } else {
                    div { class: "page-error", "{e}" }
                }
            }
            if let Some((ok, message)) = status() {
                div { class: if ok { "page-status ok" } else { "page-status err" }, "{message}" }
            }
            div { class: "page-body",
                if !is_loaded {
                    div { class: "page-placeholder",
                        div { class: "spinner" }
                        div { "Loading {title}…" }
                    }
                } else {
                    table { class: "res-table",
                        thead {
                            tr {
                                th { "Namespace" }
                                th { "Name" }
                                for col in columns.iter() {
                                    th { "{col}" }
                                }
                            }
                        }
                        tbody {
                            {visible.iter().map(|row| {
                                let key = row_key(row);
                                let is_sel = selected_row
                                    .as_ref()
                                    .is_some_and(|s| row_key(s) == key);
                                let name = row.name.clone();
                                let cells = row.cells.clone();
                                let onclick = {
                                    let row = row.clone();
                                    move |_| {
                                        menu_targets.open(&row);
                                    }
                                };
                                let oncontextmenu = {
                                    let (row, conn, group) = (row.clone(), conn.clone(), group);
                                    move |ev: MouseEvent| {
                                        let items =
                                            row_menu(&conn, group, kind_of(&row), &row, menu_targets);
                                        ctx_menu_event(ev, menu, items);
                                    }
                                };
                                rsx! {
                                    tr {
                                        key: "{key}",
                                        class: if is_sel { "selected" } else { "" },
                                        onclick,
                                        oncontextmenu,
                                        td { span { class: "dim", "{row.namespace}" } }
                                        td { "{name}" }
                                        {cells.iter().map(render_cell)}
                                    }
                                }
                            })}
                        }
                    }
                    if visible.is_empty() && !has_err {
                        div { class: "page-placeholder",
                            div { class: "placeholder-icon", "☁" }
                            div { "No {title} found" }
                        }
                    }
                }
            }
            ObjectDialogs {
                conn: conn.clone(),
                request: menu_targets.request,
                status,
                on_done: move |()| poll.restart(),
            }
            if let Some(row) = selected_row {
                ObjectDetails {
                    conn: conn.clone(),
                    group,
                    kind: kind_of(&row).to_string(),
                    facts: detail_facts(columns, &row)
                        .into_iter()
                        .chain(eso::status_details(&row.object).into_iter().map(|(k, v)| (k.to_string(), v)))
                        .collect::<Vec<_>>(),
                    row,
                    targets: menu_targets,
                }
            }
        }
    }
}

fn kind_of(row: &RowView) -> &str {
    row.object["kind"].as_str().unwrap_or_default()
}

/// Some pages list several kinds, whose objects can share a name.
fn row_key(row: &RowView) -> String {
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

// ------------------------------------------------------------- dashboard ---

/// Operator events shown, newest first. Busy clusters have one per secret.
const SHOWN_EVENTS: usize = 30;

/// Figures by health, what needs attention, the stores and their use, recent
/// operator events and the managed Secrets.
#[component]
pub fn EsoDashboardPage(conn: ClusterConn, on_navigate: EventHandler<EsoView>) -> Element {
    let mut snapshot = use_signal(|| None::<Snapshot>);
    let mut refresh_error = use_signal(|| None::<String>);

    let client = use_signal(|| conn.client.clone());
    let versions = use_signal(|| conn.integration_versions.clone());
    use_future(move || async move {
        let client = client.read().clone();
        let versions = versions.read().clone();
        loop {
            match dashboard::snapshot(&client, &versions).await {
                // Older figures say more than none.
                Snapshot::Unreachable(error) => refresh_error.set(Some(error)),
                current => {
                    snapshot.set(Some(current));
                    refresh_error.set(None);
                }
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    });

    let error = refresh_error();
    let content = match &*snapshot.read() {
        Some(Snapshot::NotInstalled) => return not_installed(EsoView::Dashboard.title()),
        Some(Snapshot::NotAllowed) => not_allowed(),
        Some(Snapshot::Empty) => nothing_created(),
        Some(Snapshot::Figures(dashboard)) => figures_view(dashboard, on_navigate),
        None | Some(Snapshot::Unreachable(_)) if error.is_some() => rsx! {
            div { class: "page-placeholder", "The status of External Secrets could not be loaded" }
        },
        None | Some(Snapshot::Unreachable(_)) => rsx! {
            LoadingIndicator { message: "Loading External Secrets status…".to_string() }
        },
    };
    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { {EsoView::Dashboard.title()} }
                if error.is_some() && snapshot.read().is_some() {
                    span { class: "toolbar-meta", role: "status", "Refresh failed · Showing earlier status" }
                }
            }
            if let Some(error) = error {
                div { class: "page-error", "{error}" }
            }
            div { class: "page-body", {content} }
        }
    }
}

fn not_allowed() -> Element {
    rsx! {
        div { class: "page-placeholder",
            div { "Not allowed to list External Secrets resources" }
            div { class: "dim", style: "margin: 8px auto 0; max-width: 520px;",
                "This page needs permission to list at least one of externalsecrets, \
                 secretstores, clustersecretstores and clusterexternalsecrets \
                 (API group external-secrets.io) in all namespaces."
            }
        }
    }
}

fn nothing_created() -> Element {
    rsx! {
        div { class: "page-placeholder",
            div { "No external secrets or stores yet" }
            div { class: "dim", style: "margin: 8px auto 12px; max-width: 520px;",
                "The operator is installed. It copies values from a secret provider into \
                 Kubernetes Secrets and keeps them up to date. Create a SecretStore that \
                 says how to reach the provider, then an ExternalSecret that says what to copy."
            }
            button { class: "btn-link", onclick: move |_| open_url(GETTING_STARTED),
                "Open the getting started guide"
            }
        }
    }
}

fn figures_view(dashboard: &Dashboard, on_navigate: EventHandler<EsoView>) -> Element {
    let attention_count = dashboard.attention.len();
    rsx! {
        if let Some(incomplete) = &dashboard.incomplete {
            div { class: "page-status warn", style: "white-space: pre-wrap;", "{incomplete}" }
        }
        div { class: "ov-cards", style: "margin: 16px 0; grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));",
            for figure in &dashboard.figures {
                {figure_card(figure, on_navigate)}
            }
        }

        div { class: "ov-section-title",
            "Needs attention"
            if attention_count > 0 {
                span { class: "ov-warn-badge", "{attention_count}" }
            }
        }
        if attention_count > 0 {
            {attention_table(&dashboard.attention, on_navigate)}
        } else if dashboard.incomplete.is_some() {
            {note("Nothing among the resources that could be listed")}
        } else {
            {note("Nothing needs attention")}
        }

        div { class: "ov-section-title", "Stores" }
        match &dashboard.stores {
            Err(problem) => note(&problem_text("stores", problem)),
            Ok(stores) if stores.is_empty() && dashboard.incomplete.is_some() => {
                note("No stores among the resources that could be listed")
            }
            Ok(stores) if stores.is_empty() => note("No stores"),
            Ok(stores) => stores_table(stores, on_navigate),
        }

        div { class: "ov-section-title", "Recent operator events" }
        match &dashboard.activity {
            Err(problem) => note(problem),
            Ok(activity) if activity.is_empty() => note("No recent events"),
            Ok(activity) => activity_table(activity, on_navigate),
        }

        div { class: "ov-section-title", "Managed Kubernetes Secrets" }
        match &dashboard.managed_secrets {
            Err(problem) => note(&problem_text("external secrets", problem)),
            Ok(secrets) if secrets.is_empty() => note("The operator has not written any Secrets"),
            Ok(secrets) => rsx! {
                {note(&usage_text(secrets, dashboard.pods_problem.as_deref()))}
                {managed_secrets_table(secrets, on_navigate)}
            },
        }
    }
}

fn note(text: &str) -> Element {
    rsx! {
        div { class: "dim", style: "margin: 0 16px 8px; font-size: 13px;", "{text}" }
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

fn figure_card(figure: &Figure, on_navigate: EventHandler<EsoView>) -> Element {
    let view = figure.view;
    let (total, detail) = figure_text(figure);
    rsx! {
        button {
            key: "{figure.title}",
            class: "ov-card",
            title: "Open {view.title()}",
            onclick: move |_| on_navigate.call(view),
            span { class: "ov-count", "{total}" }
            span { class: "ov-label", "{figure.title}" }
            span { class: "ov-warn-state-hint", "{detail}" }
        }
    }
}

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

fn attention_table(rows: &[Attention], on_navigate: EventHandler<EsoView>) -> Element {
    rsx! {
        table { class: "res-table",
            thead {
                tr {
                    th { "Status" }
                    th { "Kind" }
                    th { "Namespace" }
                    th { "Name" }
                    th { "Message" }
                }
            }
            tbody {
                for row in rows {
                    tr {
                        key: "{row.kind}/{row.namespace}/{row.name}",
                        onclick: {
                            let view = EsoView::of_kind(row.kind);
                            move |_| on_navigate.call(view)
                        },
                        {render_cell(&row.status)}
                        td { "{row.kind}" }
                        td { span { class: "dim", "{row.namespace}" } }
                        td { "{row.name}" }
                        td { style: "white-space: normal; max-width: 640px;",
                            span { class: "dim", "{row.message}" }
                        }
                    }
                }
            }
        }
    }
}

fn stores_table(rows: &[StoreRow], on_navigate: EventHandler<EsoView>) -> Element {
    rsx! {
        table { class: "res-table",
            thead {
                tr {
                    th { "Status" }
                    th { "Kind" }
                    th { "Namespace" }
                    th { "Name" }
                    th { "Provider" }
                    th { "External secrets" }
                }
            }
            tbody {
                for row in rows {
                    tr {
                        key: "{row.store.kind}/{row.store.namespace}/{row.store.name}",
                        onclick: move |_| on_navigate.call(EsoView::SecretStores),
                        {render_cell(&row.status)}
                        td { "{row.store.kind}" }
                        td { span { class: "dim", "{row.store.namespace}" } }
                        td { "{row.store.name}" }
                        td { span { class: "dim", "{row.provider}" } }
                        td { {row.used_by.map_or("Unknown".to_string(), |n| n.to_string())} }
                    }
                }
            }
        }
    }
}

fn activity_table(rows: &[Activity], on_navigate: EventHandler<EsoView>) -> Element {
    let hidden = rows.len().saturating_sub(SHOWN_EVENTS);
    rsx! {
        table { class: "res-table",
            thead {
                tr {
                    th { "Reason" }
                    th { "Object" }
                    th { "Namespace" }
                    th { "Count" }
                    th { "Last seen" }
                    th { "Message" }
                }
            }
            tbody {
                for row in rows.iter().take(SHOWN_EVENTS) {
                    tr {
                        key: "{row.kind}/{row.namespace}/{row.name}/{row.reason}",
                        onclick: {
                            let view = EsoView::of_kind(&row.kind);
                            move |_| on_navigate.call(view)
                        },
                        td {
                            div { class: "cell-status",
                                span { class: if row.warning { "status-dot warning" } else { "status-dot ok" } }
                                span { "{row.reason}" }
                            }
                        }
                        td { "{row.kind}/{row.name}" }
                        td { span { class: "dim", "{row.namespace}" } }
                        td { "{row.count}" }
                        td { span { class: "dim", {crate::rows::format_age(row.last_seen)} } }
                        td { style: "white-space: normal; max-width: 640px;",
                            span { class: "dim", "{row.message}" }
                        }
                    }
                }
            }
        }
        if hidden > 0 {
            {note(&format!("{hidden} older entries are not shown"))}
        }
    }
}

fn managed_secrets_table(rows: &[ManagedSecret], on_navigate: EventHandler<EsoView>) -> Element {
    rsx! {
        table { class: "res-table",
            thead {
                tr {
                    th { "Referenced by a pod" }
                    th { "Namespace" }
                    th { "Secret" }
                    th { "External secret" }
                }
            }
            tbody {
                for row in rows {
                    tr {
                        key: "{row.namespace}/{row.name}",
                        onclick: move |_| on_navigate.call(EsoView::ExternalSecrets),
                        td {
                            match row.used {
                                Some(true) => "Yes",
                                Some(false) => "No",
                                None => "Unknown",
                            }
                        }
                        td { span { class: "dim", "{row.namespace}" } }
                        td { "{row.name}" }
                        td { span { class: "dim", {row.external_secrets.join(", ")} } }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eso::dashboard::Counts;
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
}
