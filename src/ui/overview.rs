//! Cluster overview dashboard: connection info, cluster-wide resource
//! counts (clicking a card opens the matching page) and the cluster
//! issues (Warnings) card — node problems plus the warning events that
//! still matter.

use std::time::Duration;

use dioxus::prelude::*;
use k8s_openapi::api::core::v1::Event;
use kube::{Api, Client};
use podscope_observability::capacity::{self, NodeCapacity};

use crate::app::{ConnState, Page};
use crate::cluster_issues::{self, IssueRow};
use crate::rows;
use crate::ui::capacity::CapacitySection;
use crate::ui::loading::LoadingIndicator;
use crate::ui::object_menu::Jump;

#[derive(Clone, Default)]
pub(crate) struct Snapshot {
    pods_running: usize,
    pods_pending: usize,
    pods_failed: usize,
    pods_other: usize,
    nodes_total: usize,
    nodes_ready: usize,
    capacity: Vec<NodeCapacity>,
    counts: Vec<(Page, usize)>,
    /// The cluster's issues; `None` until the first snapshot lands (the
    /// card then shows its loading state).
    issues: Option<Vec<IssueRow>>,
    /// Whether the events/nodes sources failed.
    issues_failed: bool,
}

#[component]
pub fn OverviewPage(
    conn: ConnState,
    context: Option<String>,
    on_navigate: EventHandler<Page>,
    on_jump: EventHandler<Jump>,
) -> Element {
    let cache = match &conn {
        ConnState::Connected { conn } => Some(conn.cache.clone()),
        _ => None,
    };
    let issue_discovery = match &conn {
        ConnState::Connected { conn } => conn.discovery.clone(),
        _ => crate::discovery::DiscoveryCache::default(),
    };
    let initial_cache = cache.clone();
    let mut snapshot = use_signal(move || initial_cache.and_then(|cache| cache.overview()));
    let mut fresh = use_signal(|| false);
    let mut warnings = use_signal(|| None::<std::rc::Rc<MountedData>>);
    let mut error = use_signal(|| None::<String>);

    // Hold the client in a signal so the polling closure captures only a
    // Copy handle (use_future closures must be FnMut).
    let client = use_signal(|| connected_client(&conn));

    // Refresh the snapshot every 10s while the page is mounted.
    use_future(move || {
        let cache = cache.clone();
        async move {
            let Some(client) = client.read().clone() else {
                return;
            };
            loop {
                match fetch_snapshot(&client).await {
                    Ok(s) => {
                        if let Some(cache) = &cache {
                            cache.set_overview(s.clone());
                        }
                        snapshot.set(Some(s));
                        fresh.set(true);
                        error.set(None);
                    }
                    Err(e) => {
                        fresh.set(false);
                        error.set(Some(format!("{e:#}")));
                    }
                }
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    });

    let version = match &conn {
        ConnState::Connected { conn } => conn.version.clone(),
        _ => None,
    }
    .unwrap_or_else(|| "-".into());
    let server = match &conn {
        ConnState::Connected { conn } => conn.server.clone(),
        _ => "-".into(),
    };
    let context_label = context.unwrap_or_else(|| "-".into());
    let error_text = error.read().clone();
    let has_error = error_text.is_some();
    let has_snapshot = snapshot.read().is_some();
    let s = snapshot.read().clone().unwrap_or_default();
    let show_cached = has_snapshot && !fresh();
    let control_plane = s.capacity.iter().filter(|n| n.is_control_plane).count();

    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "Overview" }
                if show_cached {
                    span { class: "toolbar-meta", role: "status",
                        if has_error { "Showing cached data · Refresh failed" } else { "Showing cached data · Refreshing…" }
                    }
                }
            }
            if let Some(err) = error_text {
                div { class: "page-error", "{err}" }
            }

            // Status chips: a critical
            // "Warnings" chip with the count while issues exist, otherwise
            // a success "No issues" chip. Hidden until the first snapshot.
            if let Some(issues) = &s.issues {
                div { class: "ov-chips",
                    if issues.is_empty() {
                        span {
                            class: "chip chip-success",
                            span { class: "chip-label", "No issues" }
                        }
                    } else {
                        button {
                            class: "chip chip-critical",
                            title: "Show the warnings",
                            onclick: move |_| async move {
                                let card = warnings.peek().clone();
                                if let Some(card) = card {
                                    let _ = card.scroll_to(ScrollBehavior::Smooth).await;
                                }
                            },
                            span { class: "chip-label", "Warnings" }
                            span { class: "chip-value", "{issues.len()}" }
                        }
                    }
                }
            }

            div { class: "page-body",
                if let ConnState::Connected { conn } = &conn {
                    if !s.capacity.is_empty() {
                        CapacitySection { conn: conn.clone(), nodes: s.capacity.clone() }
                    }
                }
                div { class: "overview-grid",
                    div { class: "overview-card",
                        h3 { "Cluster" }
                        div { class: "kv",
                            span { class: "k", "Context" }
                            span { class: "v", "{context_label}" }
                        }
                        div { class: "kv",
                            span { class: "k", "API server" }
                            span { class: "v", "{server}" }
                        }
                        div { class: "kv",
                            span { class: "k", "Version" }
                            span { class: "v", "{version}" }
                        }
                    }
                    div { class: "overview-card",
                        h3 { "Pods" }
                        if has_snapshot {
                            div { class: "kv",
                                span { class: "k", "Running" }
                                span { class: "v", "{s.pods_running}" }
                            }
                            div { class: "kv",
                                span { class: "k", "Pending" }
                                span { class: "v", "{s.pods_pending}" }
                            }
                            div { class: "kv",
                                span { class: "k", "Failed" }
                                span { class: "v", "{s.pods_failed}" }
                            }
                            div { class: "kv",
                                span { class: "k", "Other" }
                                span { class: "v", "{s.pods_other}" }
                            }
                        } else if has_error {
                            div { class: "dim", "Unavailable" }
                        } else {
                            LoadingIndicator { message: "Loading pods…".to_string() }
                        }
                    }
                    div { class: "overview-card",
                        h3 { "Nodes" }
                        if has_snapshot {
                            div { class: "kv",
                                span { class: "k", "Total" }
                                span { class: "v", "{s.nodes_total}" }
                            }
                            div { class: "kv",
                                span { class: "k", "Ready" }
                                span { class: "v", "{s.nodes_ready}" }
                            }
                            if control_plane > 0 {
                                div { class: "kv",
                                    span { class: "k", "Control plane" }
                                    span { class: "v", "{control_plane}" }
                                }
                                div { class: "kv",
                                    span { class: "k", "Workers" }
                                    span { class: "v", "{s.nodes_total - control_plane}" }
                                }
                            }
                        } else if has_error {
                            div { class: "dim", "Unavailable" }
                        } else {
                            LoadingIndicator { message: "Loading nodes…".to_string() }
                        }
                    }
                }

                div { class: "ov-section-title", "Resources" }
                if !has_snapshot && !has_error {
                    LoadingIndicator { message: "Loading resource counts…".to_string() }
                } else if !has_snapshot {
                    div { class: "dim", "Resource counts unavailable" }
                }
                div { class: "ov-cards",
                    for (page, count) in s.counts {
                        {
                            let title = page.title();
                            rsx! {
                                button {
                                    key: "{title}",
                                    class: "ov-card",
                                    title: "Open {title}",
                                    onclick: move |_| on_navigate.call(page.clone()),
                                    span { class: "ov-count", "{count}" }
                                    span { class: "ov-label", "{title}" }
                                }
                            }
                        }
                    }
                }

                // The Warnings card: the
                // cluster's current issues with Message/Object/Type/Age
                // columns; clicking a row opens the involved object.
                div {
                    class: "ov-section-title",
                    onmounted: move |ev| warnings.set(Some(ev.data())),
                    "Warnings"
                    if let Some(issues) = &s.issues {
                        if !issues.is_empty() {
                            span { class: "ov-warn-badge", "{issues.len()}" }
                        }
                    }
                }
                div { class: "ov-warnings",
                    match &s.issues {
                        None if has_error => rsx! {
                            div { class: "ov-warn-empty", "Could not check for warnings" }
                        },
                        None => rsx! {
                            LoadingIndicator { message: "Checking for warnings…".to_string() }
                        },
                        Some(issues) if issues.is_empty() && s.issues_failed => rsx! {
                            div { class: "ov-warn-empty",
                                div { class: "ov-warn-state err", "Could not check for warnings" }
                                div {
                                    class: "ov-warn-state-hint",
                                    "The events or the nodes of the cluster could not be loaded"
                                }
                            }
                        },
                        Some(issues) if issues.is_empty() => rsx! {
                            div { class: "ov-warn-empty",
                                div { class: "ov-warn-state ok", "✓ No issues found" }
                                div { class: "ov-warn-state-hint", "Everything is fine in the Cluster" }
                            }
                        },
                        Some(issues) => rsx! {
                            table { class: "ev-table ov-issues",
                                thead {
                                    tr {
                                        th { class: "wi-msg", "Message" }
                                        th { class: "wi-obj", "Object" }
                                        th { class: "wi-type", "Type" }
                                        th { class: "wi-age", "Age" }
                                    }
                                }
                                tbody {
                                    for issue in issues {
                                        {
                                            let msg = if issue.message.is_empty() {
                                                "<unknown>".to_string()
                                            } else {
                                                issue.message.clone()
                                            };
                                            let age = issue.age();
                                            let obj_kind = issue.object_kind.clone();
                                            let obj_name = issue.name.clone();
                                            let obj_ns = issue.namespace.clone();
                                            let type_ = issue.kind.clone();
                                            // Kinds that no page lists cannot be opened.
                                            let jump = Jump::to_object(
                                                &issue.object_group,
                                                &obj_kind,
                                                &obj_ns,
                                                &obj_name,
                                                &issue_discovery,
                                            );
                                            rsx! {
                                                tr {
                                                    key: "{type_}/{obj_kind}/{obj_ns}/{obj_name}/{msg}",
                                                    class: if jump.is_some() { "clickable" },
                                                    title: if jump.is_some() { "Open {obj_kind} {obj_name}" } else { "{obj_kind} {obj_name}" },
                                                    onclick: move |_| {
                                                        if let Some(jump) = jump.clone() {
                                                            on_jump.call(jump.with_events());
                                                        }
                                                    },
                                                    td { class: "wi-msg", "{msg}" }
                                                    td { class: "wi-obj", "{obj_name}" }
                                                    td { class: "wi-type", "{type_}" }
                                                    td { class: "wi-age", "{age}" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        },
                    }
                }
            }
        }
    }
}

fn connected_client(conn: &ConnState) -> Option<Client> {
    match conn {
        ConnState::Connected { conn } => Some(conn.client.clone()),
        _ => None,
    }
}

async fn fetch_snapshot(client: &Client) -> anyhow::Result<Snapshot> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view_cache::ViewCache;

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
