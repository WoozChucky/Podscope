//! Generic resource list page: one table UI shared by every resource kind,
//! plus the detail drawer (summary + YAML) opened by clicking a row.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use dioxus::prelude::*;
use k8s_openapi::api::apps::v1::Deployment;
use serde_json::Value;

use crate::actions::{self, Action};
use crate::app::{AskSeed, Page};
use crate::cluster_issues;
use crate::deployment_status::{self, DeploymentStatus};
use crate::k8s::ClusterConn;
use crate::manifest::{self, Created};
use crate::metrics;
use crate::related::Members;
use crate::rows::{self, CellView, RowView};
use crate::settings;
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx};
use crate::ui::dock::DockRequest;
use crate::ui::loading::LoadingIndicator;
use crate::ui::notice::run_to_end;
use crate::ui::object_details::{detail_facts, ObjectDetails};
use crate::ui::object_menu::{
    row_menu, use_jump_arrival, DetailTab, Jump, MenuTargets, NamespacePicker, ObjectDialogs,
    ObjectRequest,
};
use crate::ui::yaml_editor::YamlEditorModal;
use crate::watch;

#[derive(Clone, Debug, PartialEq)]
struct ColumnResizeDrag {
    key: String,
    start_x: f64,
    start_width: u16,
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

/// Marks a window with a single view. The dock and Ask AI are only in the main
/// window, so what opens them is left out.
#[derive(Clone, Copy)]
pub struct SeparateWindow;

pub fn use_main_window() -> bool {
    use_hook(|| try_consume_context::<SeparateWindow>().is_none())
}

/// The deployments insights bar: a chip set computed over the current
/// (filtered) view, rendered above the deployments table.
#[derive(Clone, Debug, Default)]
struct Insights {
    /// Filtered item count + its tooltip text.
    items: usize,
    items_tooltip: String,
    /// Availability text (e.g. "66.7%", or "n/a" when nothing is wanted).
    availability: String,
    /// Status chips, worst first: (status, count).
    statuses: Vec<(DeploymentStatus, usize)>,
    /// Distinct namespaces in the view.
    namespaces: usize,
    /// Deployments in the view that have at least one warning event.
    warnings: usize,
}

/// Compute the insights from the typed deployments behind the visible rows.
/// `total` is the unfiltered (namespace-scoped) count for the Items chip's
/// tooltip; `warn_uids` is the set of involvedObject uids with a Warning
/// event.
fn compute_insights(
    rows: &[RowView],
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

#[component]
pub fn ResourceListPage(
    conn: ClusterConn,
    page: Page,
    /// The pane this page is in, to tell which jumps are meant for it.
    pane_key: String,
    ns_filter: Vec<String>,
    on_jump: EventHandler<Jump>,
    on_ask_ai: EventHandler<AskSeed>,
    on_open_dock: EventHandler<DockRequest>,
) -> Element {
    let main_window = use_main_window();
    let spec = rows::kind_spec(&page, &conn.discovery);
    let columns_key = match &page {
        Page::Generic(id) => format!("generic:{id}"),
        _ => format!("page:{}", page.title()),
    };
    let column_visibility_key = match page {
        Page::Pods => "page:Pods:v3".to_string(),
        Page::Nodes => "page:Nodes:v2".to_string(),
        _ => columns_key.clone(),
    };
    let default_columns = spec.columns.clone();
    let mut visible_columns = use_signal({
        let key = column_visibility_key.clone();
        let defaults = default_columns.clone();
        let target_page = page.clone();
        move || {
            let saved = settings::load_table_columns(&key);
            if saved.is_some() {
                return visible_table_columns(&defaults, saved, false);
            }
            let (old, legacy_pods, additions): (Option<Vec<String>>, bool, &[&str]) =
                match target_page {
                    Page::Pods => {
                        let v2 = settings::load_table_columns("page:Pods:v2");
                        let legacy = v2.is_none();
                        (
                            v2.or_else(|| settings::load_table_columns("page:Pods")),
                            legacy,
                            &["CPU", "Memory", "QoS"],
                        )
                    }
                    Page::Nodes => (
                        settings::load_table_columns("page:Nodes"),
                        false,
                        &["CPU", "Memory", "Taints"],
                    ),
                    _ => (None, false, &[]),
                };
            migrate_table_columns(&defaults, old, legacy_pods, additions)
        }
    });
    let mut columns_open = use_signal(|| false);
    let mut column_widths = use_signal({
        let key = columns_key.clone();
        move || settings::load_table_column_widths(&key)
    });
    let mut resize_drag = use_signal(|| None::<ColumnResizeDrag>);

    let cache = conn.cache.clone();
    let mut data = use_signal(|| cache.rows(&page).unwrap_or_default());
    let mut loaded = use_signal(|| cache.has_rows(&page));
    let mut fresh = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut filter = use_signal(String::new);
    let mut selected = use_signal(|| None::<RowView>);
    let mut checked_rows = use_signal(HashSet::<(String, String)>::new);
    let mut bulk_delete_open = use_signal(|| false);
    let mut bulk_delete_busy = use_signal(|| false);
    // Column sorting: (column index, ascending). Clicking a header toggles
    // asc/desc; the initial (unsorted) order is whatever the API returned.
    let sort = use_signal(|| None::<(usize, bool)>);
    // "Create from YAML" editor + the outcome of the last create (ok, msg).
    let mut show_create = use_signal(|| false);
    let mut status = use_signal(|| None::<(bool, String)>);

    // Shared context-menu overlay + the dialog that the row menu or the detail
    // drawer asked for.
    let menu = use_menu_ctx();
    let request = use_signal(|| None::<ObjectRequest>);
    let menu_targets = MenuTargets {
        on_jump,
        on_ask_ai,
        on_open_dock,
        request,
        status,
        selected,
        tab: use_signal(DetailTab::default),
        namespaces: use_hook(try_consume_context::<NamespacePicker>),
        main_window,
    };

    // What the menu of another page sent the user here for: a part of the
    // list, or one object, whose details open once it is loaded.
    let mut only = use_signal(|| None::<(String, Members)>);
    use_jump_arrival(
        pane_key,
        page.clone(),
        data,
        fresh,
        menu_targets,
        move |what, members| {
            filter.set(String::new());
            selected.set(None);
            only.set(Some((what, members)));
        },
    );

    // Deployments insights bar: the involvedObject uids that have at least
    // one Warning event (refreshed with the list on the deployments page).
    let mut warn_uids = use_signal(HashSet::<String>::new);
    // Metrics are independent of the object watch: unavailable samples are
    // never represented as zero or retained after a failed poll.
    let mut table_metrics = use_signal(HashMap::<(String, String), metrics::Usage>::new);
    let mut table_metrics_error = use_signal(|| None::<String>);
    let mut table_metrics_loaded = use_signal(|| false);

    // Hold the client in a signal so the polling closure captures only a
    // Copy handle (use_future closures must be FnMut).
    let client = use_signal(|| conn.client.clone());

    // Live watch: the table follows the API server's watch stream, so
    // creates/updates/deletes show up without waiting for a poll. The task
    // is cancelled automatically on unmount. The handle is handed to the
    // drawer so actions can force a refresh: restart() re-runs this future
    // and the new watcher re-lists (one Replace delta replaces the table).
    //
    // Fallbacks: RBAC may allow list but deny watch (401/403) — then fall
    // back to the old 5s polling loop. Any other failure is transient:
    // retry with exponential backoff (1s, doubling, capped at 30s), reset
    // whenever the watcher delivers a fresh full list (Replace). The outer
    // closure is `FnMut`, so it clones `poll_page` into the async block.
    let poll_page = page.clone();
    let poll_discovery = conn.discovery.clone();
    let poll = use_future(move || {
        let poll_page = poll_page.clone();
        let discovery = poll_discovery.clone();
        let cache = cache.clone();
        async move {
            let client = client.read().clone();
            let mut checked_rows = checked_rows;
            let mut backoff = Duration::from_secs(1);
            loop {
                // Set by the delta callback when the watcher delivers a full
                // (RV-consistent) re-list; read after watch_page returns to
                // decide whether the backoff resets. Arc+Atomic because the
                // future runs on the multi-threaded runtime.
                let reloaded = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

                let delta_page = poll_page.clone();
                let delta_cache = cache.clone();
                let reloaded_cb = reloaded.clone();
                let on_delta = move |delta: watch::RowDelta| {
                    if matches!(delta, watch::RowDelta::Replace(_)) {
                        reloaded_cb.store(true, std::sync::atomic::Ordering::Relaxed);
                        loaded.set(true);
                        fresh.set(true);
                        error.set(None);
                    }
                    delta_cache.apply(&delta_page, delta.clone());
                    match &delta {
                        watch::RowDelta::Delete { namespace, name } => {
                            checked_rows
                                .write()
                                .remove(&(namespace.clone(), name.clone()));
                        }
                        watch::RowDelta::Replace(rows) => {
                            let current: HashSet<(String, String)> = rows
                                .iter()
                                .map(|row| (row.namespace.clone(), row.name.clone()))
                                .collect();
                            checked_rows.write().retain(|key| current.contains(key));
                        }
                        watch::RowDelta::Upsert(_) => {}
                    }
                    // Which row (if any) the delta touches — the drawer must
                    // refresh in place, or close when its row disappears.
                    let affected = match &delta {
                        watch::RowDelta::Upsert(r) => Some((r.namespace.clone(), r.name.clone())),
                        watch::RowDelta::Delete { namespace, name } => {
                            Some((namespace.clone(), name.clone()))
                        }
                        watch::RowDelta::Replace(_) => None,
                    };
                    {
                        let mut rows = data.write();
                        watch::apply_delta(&mut rows, &delta_page, delta);
                    }
                    let Some(sel) = selected.read().clone() else {
                        return;
                    };
                    let keep = match &affected {
                        Some((ns, name)) => {
                            (sel.namespace.as_str(), sel.name.as_str())
                                == (ns.as_str(), name.as_str())
                        }
                        // Replace: re-sync the drawer against the fresh table.
                        None => true,
                    };
                    if keep {
                        let fresh = data
                            .read()
                            .iter()
                            .find(|x| x.name == sel.name && x.namespace == sel.namespace)
                            .cloned();
                        selected.set(fresh);
                    }
                };

                match watch::watch_page(&client, &poll_page, &discovery, on_delta).await {
                    Ok(()) => return, // Page has no table: nothing to watch.
                    Err(e) => {
                        if e.downcast_ref::<watch::WatchDenied>().is_some() {
                            // RBAC denies the watch but the list works: poll.
                            loop {
                                match rows::fetch_rows(&client, &poll_page, &discovery).await {
                                    Ok(r) => {
                                        // Keep the drawer's row in sync with fresh
                                        // data; close it if the resource vanished.
                                        let sel = selected.read().clone();
                                        if let Some(sel) = sel {
                                            match r.iter().find(|x| {
                                                x.name == sel.name && x.namespace == sel.namespace
                                            }) {
                                                Some(fresh) => selected.set(Some(fresh.clone())),
                                                None => selected.set(None),
                                            }
                                        }
                                        let current: HashSet<(String, String)> = r
                                            .iter()
                                            .map(|row| (row.namespace.clone(), row.name.clone()))
                                            .collect();
                                        checked_rows.write().retain(|key| current.contains(key));
                                        cache
                                            .apply(&poll_page, watch::RowDelta::Replace(r.clone()));
                                        data.set(r);
                                        loaded.set(true);
                                        fresh.set(true);
                                        error.set(None);
                                    }
                                    Err(e) => {
                                        fresh.set(false);
                                        error.set(Some(format!("{e:#}")));
                                    }
                                }
                                tokio::time::sleep(Duration::from_secs(5)).await;
                            }
                        }
                        if reloaded.load(std::sync::atomic::Ordering::Relaxed) {
                            backoff = Duration::from_secs(1);
                        }
                        fresh.set(false);
                        error.set(Some(format!("{e:#}")));
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(Duration::from_secs(30));
                    }
                }
            }
        }
    });

    // Deployments insights bar: the involvedObject uids with Warning events,
    // refreshed on their own 30s cadence (the resource watch does not cover
    // the events cross-check). Created unconditionally (hook order must be
    // stable); only the Deployments page pays for the extra events list.
    let warn_page = page.clone();
    let _warn = use_future(move || {
        let warn_page = warn_page.clone();
        async move {
            let client = client.read().clone();
            loop {
                if warn_page == Page::Deployments {
                    let uids = cluster_issues::uids_with_warnings(&client).await;
                    warn_uids.set(uids);
                }
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        }
    });

    let metric_page = page.clone();
    use_future(move || {
        let metric_page = metric_page.clone();
        async move {
            if !matches!(metric_page, Page::Pods | Page::Nodes) {
                return;
            }
            let client = client.read().clone();
            loop {
                let result = match metric_page {
                    Page::Pods => metrics::fetch_pods(&client).await.map(|pods| {
                        pods.into_iter()
                            .map(|pod| ((pod.namespace, pod.name), pod.usage))
                            .collect()
                    }),
                    Page::Nodes => metrics::fetch_nodes(&client).await.map(|nodes| {
                        nodes
                            .into_iter()
                            .map(|(name, usage)| ((String::new(), name), usage))
                            .collect()
                    }),
                    _ => unreachable!(),
                };
                match result {
                    Ok(values) => {
                        table_metrics.set(values);
                        table_metrics_error.set(None);
                    }
                    Err(e) => {
                        table_metrics.set(HashMap::new());
                        table_metrics_error.set(Some(format!("{e:#}")));
                    }
                }
                table_metrics_loaded.set(true);
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        }
    });

    let metric_values = table_metrics.read().clone();
    let only_value = only.read().clone();
    let q = filter.read().to_lowercase();
    let mut visible: Vec<RowView> = data
        .read()
        .iter()
        .cloned()
        .map(|mut row| {
            if let Some(usage) = metric_values.get(&(row.namespace.clone(), row.name.clone())) {
                for (column, value) in [
                    ("CPU", metrics::fmt_cpu(usage.cpu_cores)),
                    ("Memory", metrics::fmt_mem(usage.mem_bytes)),
                ] {
                    if let Some(index) = spec.columns.iter().position(|name| name == column) {
                        if let Some(cell) = row.cells.get_mut(index) {
                            cell.text = value;
                            cell.class = "";
                        }
                    }
                }
            }
            row
        })
        .filter(|r| {
            // Namespace scoping (client-side; one fetch covers all): an
            // empty selection shows every namespace.
            if !row_in_namespace_scope(spec.namespaced, &r.namespace, &ns_filter) {
                return false;
            }
            if let Some((_, members)) = &only_value {
                if !members.contains(&r.object) {
                    return false;
                }
            }
            if q.is_empty() {
                return true;
            }
            r.name.to_lowercase().contains(&q)
                || r.namespace.to_lowercase().contains(&q)
                || r.cells.iter().any(|c| c.text.to_lowercase().contains(&q))
        })
        .collect();

    // Apply the active column sort (stable: ties keep the API order).
    let sort_value = *sort.read();
    if let Some((col, asc)) = sort_value {
        let first_data = if spec.namespaced { 2 } else { 1 };
        let metric_column = col
            .checked_sub(first_data)
            .and_then(|index| spec.columns.get(index))
            .filter(|name| {
                matches!(name.as_str(), "CPU" | "Memory")
                    && matches!(page, Page::Pods | Page::Nodes)
            });
        visible.sort_by(|a, b| {
            if let Some(column) = metric_column {
                let value = |row: &RowView| {
                    metric_values
                        .get(&(row.namespace.clone(), row.name.clone()))
                        .map(|usage| {
                            if column == "CPU" {
                                usage.cpu_cores
                            } else {
                                usage.mem_bytes
                            }
                        })
                };
                return compare_metric_values(value(a), value(b), asc);
            }
            let ta = sort_text(a, col, spec.namespaced);
            let tb = sort_text(b, col, spec.namespaced);
            let ord = cell_cmp(&ta, &tb);
            if asc {
                ord
            } else {
                ord.reverse()
            }
        });
    }

    let filter_value = filter.read().clone();
    let total = data.read().len();
    let checked_rows_value = checked_rows.read().clone();
    // Only what the user can see. Ticked rows that a filter hides are left
    // alone, and are there again without it.
    let selected_targets: Vec<RowView> = visible
        .iter()
        .filter(|row| checked_rows_value.contains(&(row.namespace.clone(), row.name.clone())))
        .cloned()
        .collect();
    let hidden_count = data
        .read()
        .iter()
        .filter(|row| checked_rows_value.contains(&(row.namespace.clone(), row.name.clone())))
        .count()
        .saturating_sub(selected_targets.len());
    let visible_keys: Vec<(String, String)> = visible
        .iter()
        .map(|row| (row.namespace.clone(), row.name.clone()))
        .collect();
    let all_visible_checked = !visible_keys.is_empty()
        && visible_keys
            .iter()
            .all(|key| checked_rows_value.contains(key));

    // Insights bar for the deployments page: computed over the current
    // (filtered) view. The Items chip's "total" is the namespace-scoped count
    // before the text filter, so the tooltip can say when rows are hidden.
    let insights: Option<Insights> = if page == Page::Deployments && !data.read().is_empty() {
        let scoped_total = data
            .read()
            .iter()
            .filter(|r| ns_filter.is_empty() || ns_filter.iter().any(|n| n == &r.namespace))
            .count();
        let warn = warn_uids.read().clone();
        compute_insights(&visible, scoped_total, &warn)
    } else {
        None
    };

    let error_text = error.read().clone();
    let has_error = error_text.is_some();
    let is_loading = !loaded() && !has_error;
    // Owned by the row-menu closures (each 'static handler needs its own);
    // the original `page` moves into the detail drawer below.
    let menu_page = page.clone();
    let menu_gvk = actions::gvk_for(&page);
    let (detail_group, detail_kind) = match &menu_gvk {
        Some(gvk) => (gvk.group.clone(), gvk.kind.clone()),
        None => (String::new(), page.title()),
    };
    let selected_row = selected.read().clone();
    let selected_key = selected_row
        .as_ref()
        .map(|s| format!("{}/{}", s.namespace, s.name));

    let mut create_error = use_signal(|| None::<String>);
    let mut create_busy = use_signal(|| false);
    // Counts the times the editor was opened or cancelled, to tell the outcome
    // for the text in it from that for an earlier one.
    let mut create_session = use_signal(|| 0u32);
    // The manifest that turned out to exist already. Applying the same text
    // again replaces the object.
    let mut create_replaces = use_signal(|| None::<String>);
    // Opening the editor clears any previous result banner.
    let open_create = move |_| {
        status.set(None);
        create_error.set(None);
        create_replaces.set(None);
        create_busy.set(false);
        create_session += 1;
        show_create.set(true);
    };
    // Apply creates the object in a spawned task, then reports the outcome
    // and forces an immediate list refresh.
    let on_create_apply = {
        let client = conn.client.clone();
        let cluster = conn.context.name.clone();
        // A single selected namespace is the create default; multi/all leave
        // it to the manifest's own metadata.
        let ns = if ns_filter.len() == 1 {
            Some(ns_filter[0].clone())
        } else {
            None
        };
        move |yaml: String| {
            let client = client.clone();
            let ns = ns.clone();
            let mut poll = poll;
            let replace = create_replaces.read().as_ref() == Some(&yaml);
            create_error.set(None);
            create_replaces.set(None);
            create_busy.set(true);
            let session = create_session();
            let text = yaml.clone();
            let work = async move {
                if replace {
                    let updated = manifest::update(&client, &yaml, ns.as_deref()).await;
                    updated.map(Created::Created)
                } else {
                    manifest::create(&client, &yaml, ns.as_deref()).await
                }
            };
            let describe = |result: &anyhow::Result<Created>| match result {
                Ok(Created::Created(msg)) => (true, msg.clone()),
                Ok(Created::Exists(object)) => (
                    false,
                    format!("{object} already exists and was not changed."),
                ),
                Err(e) => (false, format!("{e:#}")),
            };
            run_to_end(
                &cluster,
                status,
                work,
                move |result| Some(describe(result)),
                move |result| {
                    if create_session() != session {
                        status.set(Some(describe(&result)));
                        poll.restart();
                        return;
                    }
                    create_busy.set(false);
                    match result {
                        Ok(Created::Created(msg)) => {
                            show_create.set(false);
                            status.set(Some((true, msg)));
                            poll.restart();
                        }
                        Ok(Created::Exists(object)) => {
                            create_error.set(Some(format!(
                                "{object} already exists and was not changed. Replace overwrites all of it with this text."
                            )));
                            create_replaces.set(Some(text));
                        }
                        Err(e) => create_error.set(Some(format!("{e:#}"))),
                    }
                },
            );
        }
    };
    let create_apply_label = if create_replaces.read().is_some() {
        "Replace"
    } else {
        "Create"
    };
    let show_create_value = show_create();
    let status_value = status.read().clone();

    // Header labels with their sort column indices: [Namespace] Name cells…
    // Hidden columns keep their original data index so sort behavior remains
    // stable when a user changes the visible column set.
    let visible_column_names = visible_columns.read().clone();
    let saved_widths = column_widths.read().clone();
    let name_idx = if spec.namespaced { 1 } else { 0 };
    let mut header_defs: Vec<(String, usize, String)> = Vec::new();
    if spec.namespaced {
        header_defs.push(("Namespace".to_string(), 0, "namespace".to_string()));
    }
    header_defs.push(("Name".to_string(), name_idx, "name".to_string()));
    for col in &visible_column_names {
        if let Some(ci) = spec.columns.iter().position(|candidate| candidate == col) {
            header_defs.push((col.clone(), ci + name_idx + 1, format!("data:{ci}")));
        }
    }
    let headers: Vec<(String, usize, String, u16)> = header_defs
        .into_iter()
        .map(|(label, index, key)| {
            let width = saved_widths
                .get(&key)
                .copied()
                .map(|width| width.clamp(MIN_COLUMN_WIDTH as u16, MAX_COLUMN_WIDTH as u16))
                .unwrap_or_else(|| default_column_width(&key, &label));
            (label, index, key, width)
        })
        .collect();
    let table_width = 34u32
        + headers
            .iter()
            .map(|(_, _, _, width)| u32::from(*width))
            .sum::<u32>();

    let columns_toggle = move |_| columns_open.set(!columns_open());
    let reset_columns = {
        let defaults = default_columns.clone();
        let key = column_visibility_key.clone();
        move |_| {
            visible_columns.set(defaults.clone());
            settings::save_table_columns(&key, &defaults);
        }
    };
    let reset_column_widths = {
        let key = columns_key.clone();
        move |_| {
            let defaults = std::collections::HashMap::new();
            column_widths.set(defaults.clone());
            settings::save_table_column_widths(&key, &defaults);
        }
    };
    let on_resize_move = move |ev: MouseEvent| {
        if let Some(drag) = resize_drag.read().clone() {
            let delta = ev.client_coordinates().x - drag.start_x;
            let width = clamp_column_width((f64::from(drag.start_width) + delta).round() as i32);
            let mut next = column_widths.read().clone();
            next.insert(drag.key, width);
            column_widths.set(next);
        }
    };
    let on_resize_end = {
        let key = columns_key.clone();
        move |_| {
            settings::save_table_column_widths(&key, &column_widths.read().clone());
            resize_drag.set(None);
        }
    };
    let clear_selection = move |_| checked_rows.set(HashSet::new());
    let cancel_bulk_delete = move |_| bulk_delete_open.set(false);
    let bulk_kind = actions::gvk_for(&page)
        .map(|gvk| gvk.kind)
        .unwrap_or_else(|| page.title());
    let bulk_delete_count = selected_targets.len();
    let confirm_bulk_delete = {
        let targets = selected_targets.clone();
        let client = conn.client.clone();
        let discovery = conn.discovery.clone();
        let page = page.clone();
        let kind_for_action = bulk_kind.clone();
        let cluster = conn.context.name.clone();
        move |_| {
            bulk_delete_open.set(false);
            bulk_delete_busy.set(true);
            let targets = targets.clone();
            let client = client.clone();
            let discovery = discovery.clone();
            let page = page.clone();
            let mut poll = poll;
            let keys: HashSet<(String, String)> = targets
                .iter()
                .map(|row| (row.namespace.clone(), row.name.clone()))
                .collect();
            let work = async move {
                let mut failed = Vec::new();
                for row in targets {
                    let deleted = actions::run_action(
                        &client,
                        &page,
                        &discovery,
                        &row.object,
                        Action::Delete,
                    );
                    if let Err(e) = deleted.await {
                        failed.push(((row.namespace, row.name), format!("{e:#}")));
                    }
                }
                Ok(failed)
            };
            let kind = kind_for_action.clone();
            let total = keys.len();
            let describe = move |result: &anyhow::Result<Vec<FailedDeletion>>| match result {
                Ok(failed) => deletion_result(&kind, total, failed),
                Err(e) => (false, format!("{e:#}")),
            };
            let describe_here = describe.clone();
            run_to_end(
                &cluster,
                status,
                work,
                move |result| Some(describe(result)),
                move |result| {
                    status.set(Some(describe_here(&result)));
                    let failed = result.unwrap_or_default();
                    checked_rows
                        .write()
                        .retain(|key| !keys.contains(key) || failed.iter().any(|(k, _)| k == key));
                    bulk_delete_busy.set(false);
                    poll.restart();
                },
            );
        }
    };

    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "{spec.title}" }
                if loaded() {
                    span { class: "toolbar-meta", "{visible.len()} of {total}" }
                    if let Some((what, _)) = only.read().clone() {
                        button {
                            class: "btn only-chip",
                            title: "{what}. Click to show all.",
                            onclick: move |_| only.set(None),
                            "{what} ✕"
                        }
                    }
                    if !fresh() {
                        span { class: "toolbar-meta", role: "status",
                            if has_error { "Showing cached data · Refresh failed" } else { "Showing cached data · Refreshing…" }
                        }
                    }
                }
                if !selected_targets.is_empty() {
                    span { class: "toolbar-meta selection-count",
                        "{selected_targets.len()} selected"
                        if hidden_count > 0 { ", {hidden_count} more hidden by the filter" }
                    }
                    button {
                        class: "btn danger",
                        disabled: bulk_delete_busy(),
                        onclick: move |_| bulk_delete_open.set(true),
                        if bulk_delete_busy() { "Deleting…" } else { "Delete selected" }
                    }
                    button {
                        class: "btn-link",
                        disabled: bulk_delete_busy(),
                        onclick: clear_selection,
                        "Clear"
                    }
                }
                div { class: "toolbar-spacer" }
                input {
                    class: "search-box",
                    r#type: "text",
                    placeholder: "Filter…",
                    value: "{filter_value}",
                    oninput: move |ev: FormEvent| filter.set(ev.value()),
                }
                div { class: "column-chooser",
                    button {
                        class: "btn column-chooser-button",
                        title: "Choose visible columns",
                        aria_label: "Choose visible columns",
                        onclick: columns_toggle,
                        "Columns ▾"
                    }
                    if columns_open() {
                        div {
                            class: "column-chooser-backdrop",
                            onclick: move |_| columns_open.set(false),
                        }
                        div {
                            class: "column-chooser-panel",
                            onkeydown: move |ev: KeyboardEvent| {
                                if ev.key() == keyboard_types::Key::Escape {
                                    columns_open.set(false);
                                }
                            },
                            div { class: "column-chooser-title", "Visible columns" }
                            for column in default_columns.clone() {
                                {
                                    let checked = visible_column_names.contains(&column);
                                    let column_name = column.clone();
                                    let key = column_visibility_key.clone();
                                    let defaults = default_columns.clone();
                                    let position = visible_column_names
                                        .iter()
                                        .position(|name| name == &column);
                                    let can_move_up = position.is_some_and(|index| index > 0);
                                    let can_move_down = position
                                        .is_some_and(|index| index + 1 < visible_column_names.len());
                                    let move_up = {
                                        let column_name = column.clone();
                                        let key = column_visibility_key.clone();
                                        move |_| {
                                            let mut order = visible_columns.read().clone();
                                            if let Some(index) = order.iter().position(|name| name == &column_name) {
                                                if index > 0 {
                                                    order.swap(index, index - 1);
                                                    visible_columns.set(order.clone());
                                                    settings::save_table_columns(&key, &order);
                                                }
                                            }
                                        }
                                    };
                                    let move_down = {
                                        let column_name = column.clone();
                                        let key = column_visibility_key.clone();
                                        move |_| {
                                            let mut order = visible_columns.read().clone();
                                            if let Some(index) = order.iter().position(|name| name == &column_name) {
                                                if index + 1 < order.len() {
                                                    order.swap(index, index + 1);
                                                    visible_columns.set(order.clone());
                                                    settings::save_table_columns(&key, &order);
                                                }
                                            }
                                        }
                                    };
                                    rsx! {
                                        div { key: "{column}", class: "column-chooser-entry",
                                            label {
                                                class: "column-chooser-row",
                                                input {
                                                    r#type: "checkbox",
                                                    checked,
                                                    onchange: move |ev: FormEvent| {
                                                        let mut chosen = visible_columns.read().clone();
                                                        if ev.checked() {
                                                            if !chosen.contains(&column_name) {
                                                                chosen.push(column_name.clone());
                                                            }
                                                        } else {
                                                            chosen.retain(|name| name != &column_name);
                                                        }
                                                        let ordered: Vec<String> = chosen
                                                            .into_iter()
                                                            .filter(|name| defaults.contains(name))
                                                            .collect();
                                                        visible_columns.set(ordered.clone());
                                                        settings::save_table_columns(&key, &ordered);
                                                    },
                                                }
                                                span { "{column}" }
                                            }
                                            div { class: "column-reorder-buttons",
                                                button {
                                                    class: "column-reorder-button",
                                                    title: "Move column earlier",
                                                    disabled: !can_move_up,
                                                    onclick: move_up,
                                                    "↑"
                                                }
                                                button {
                                                    class: "column-reorder-button",
                                                    title: "Move column later",
                                                    disabled: !can_move_down,
                                                    onclick: move_down,
                                                    "↓"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            button {
                                class: "column-chooser-reset",
                                onclick: reset_columns,
                                "Reset visible columns"
                            }
                            button {
                                class: "column-chooser-reset",
                                onclick: reset_column_widths,
                                "Reset column widths"
                            }
                        }
                    }
                }
                button {
                    class: "btn primary",
                    title: "Create a resource from a YAML manifest",
                    onclick: open_create,
                    "+ Create"
                }
            }
            if let Some(err) = error_text {
                div { class: "page-error", "{err}" }
            }
            if matches!(menu_page, Page::Pods | Page::Nodes) {
                if let Some(err) = table_metrics_error() {
                    div { class: "page-error", "CPU and memory metrics unavailable: {err}" }
                } else if !table_metrics_loaded() {
                    div { class: "toolbar-meta dim", role: "status", "Loading CPU and memory metrics…" }
                }
            }
            if let Some((ok, msg)) = status_value.clone() {
                div {
                    class: if ok { "page-status ok" } else { "page-status err" },
                    "{msg}"
                }
            }
            div { class: "page-body",
                // Deployments insights bar: a thin chip strip
                // above the table summarising the current view.
                if let Some(ins) = insights {
                    div { class: "insights-bar",
                        div { class: "insight",
                            span { class: "insight-label", "Items:" }
                            span {
                                class: "insight-value",
                                title: "{ins.items_tooltip}",
                                "{ins.items}"
                            }
                        }
                        div { class: "insight",
                            span { class: "insight-label", "Availability:" }
                            span {
                                class: "insight-value",
                                title: "Availability = total available ÷ total desired (current view). If total desired is 0, shows n/a",
                                "{ins.availability}"
                            }
                        }
                        div { class: "insight",
                            span { class: "insight-label", "Status:" }
                            for (status, count) in ins.statuses.iter() {
                                {
                                    let label = status.label();
                                    let tooltip = status.description();
                                    rsx! {
                                        span {
                                            key: "{label}",
                                            class: "insight-value insight-status",
                                            title: "{tooltip}",
                                            "{label}: {count}"
                                        }
                                    }
                                }
                            }
                        }
                        div { class: "insight",
                            span { class: "insight-label", "Namespaces:" }
                            span {
                                class: "insight-value",
                                title: "Number of unique namespaces that have at least one deployment in the currently filtered list",
                                "{ins.namespaces}"
                            }
                        }
                        div { class: "insight",
                            span { class: "insight-label", "Warnings:" }
                            span {
                                class: "insight-value",
                                title: "Number of deployments in this view that have warnings",
                                "{ins.warnings}"
                            }
                        }
                    }
                }
                table {
                    class: "res-table res-table-resizable",
                    style: "width: 100%; min-width: {table_width}px; table-layout: fixed;",
                    colgroup {
                        col { style: "width: 34px;" }
                        for (_, _, _, width) in headers.iter() {
                            col { style: "width: {width}px;" }
                        }
                        col {}
                    }
                    thead {
                        tr {
                            th { class: "select-col",
                                input {
                                    r#type: "checkbox",
                                    title: "Select all visible resources",
                                    checked: all_visible_checked,
                                    disabled: bulk_delete_busy(),
                                    onchange: {
                                        let keys = visible_keys.clone();
                                        move |ev: FormEvent| {
                                            let mut next = checked_rows.read().clone();
                                            if ev.checked() {
                                                next.extend(keys.iter().cloned());
                                            } else {
                                                for key in &keys {
                                                    next.remove(key);
                                                }
                                            }
                                            checked_rows.set(next);
                                        }
                                    },
                                }
                            }
                            for (label, idx, column_key, width) in headers.iter() {
                                {
                                    let key = column_key.clone();
                                    let start_width = *width;
                                    let label_for_handle = label.clone();
                                    let resize_key = column_key.clone();
                                    let page_key = columns_key.clone();
                                    let on_resize_key = move |ev: KeyboardEvent| {
                                        let delta = match ev.key() {
                                            keyboard_types::Key::ArrowLeft => -16i32,
                                            keyboard_types::Key::ArrowRight => 16i32,
                                            _ => return,
                                        };
                                        ev.prevent_default();
                                        let current = column_widths
                                            .read()
                                            .get(&resize_key)
                                            .copied()
                                            .unwrap_or(start_width);
                                        let next_width = clamp_column_width(i32::from(current) + delta);
                                        let mut next = column_widths.read().clone();
                                        next.insert(resize_key.clone(), next_width);
                                        column_widths.set(next.clone());
                                        settings::save_table_column_widths(&page_key, &next);
                                    };
                                    rsx! {
                                        th {
                                            class: "sortable resizable-column",
                                            style: "width: {width}px;",
                                            onclick: {
                                                let idx = *idx;
                                                move |_| toggle_sort(sort, idx)
                                            },
                                            "{sort_label(label, sort_value, *idx)}"
                                            button {
                                                r#type: "button",
                                                class: "column-resizer",
                                                title: "Resize {label_for_handle} column",
                                                aria_label: "Resize {label_for_handle} column",
                                                onmousedown: {
                                                    let key = key.clone();
                                                    move |ev: MouseEvent| {
                                                        ev.stop_propagation();
                                                        resize_drag.set(Some(ColumnResizeDrag {
                                                            key: key.clone(),
                                                            start_x: ev.client_coordinates().x,
                                                            start_width,
                                                        }));
                                                    }
                                                },
                                                onclick: move |ev: MouseEvent| ev.stop_propagation(),
                                                onkeydown: on_resize_key,
                                            }
                                        }
                                    }
                                }
                            }
                            th { class: "table-fill-column" }
                        }
                    }
                    tbody {
                        {visible.iter().map(|row| {
                            let key = format!("{}/{}", row.namespace, row.name);
                            let is_sel = Some(&key) == selected_key.as_ref();
                            let selection_key = (row.namespace.clone(), row.name.clone());
                            let is_checked = checked_rows_value.contains(&selection_key);
                            let ns_cell = if spec.namespaced {
                                Some(row.namespace.clone())
                            } else {
                                None
                            };
                            let name = row.name.clone();
                            let cells = row.cells.clone();
                            let is_node_row = menu_page == Page::Nodes;
                            let node_usage = metric_values.get(&(row.namespace.clone(), row.name.clone())).copied();
                            let node_object = row.object.clone();
                            let onclick = {
                                let row = row.clone();
                                move |_| {
                                    status.set(None);
                                    menu_targets.open(&row);
                                }
                            };
                            let oncontextmenu = {
                                let row = row.clone();
                                let conn = conn.clone();
                                let gvk = menu_gvk.clone();
                                move |ev: MouseEvent| {
                                    let Some(gvk) = &gvk else { return };
                                    let items =
                                        row_menu(&conn, &gvk.group, &gvk.kind, &row, menu_targets);
                                    ctx_menu_event(ev, menu, items);
                                }
                            };
                            rsx! {
                                tr {
                                    key: "{key}",
                                    class: if is_sel { "selected" } else { "" },
                                    onclick,
                                    oncontextmenu,
                                    td { class: "select-col",
                                        input {
                                            r#type: "checkbox",
                                            checked: is_checked,
                                            disabled: bulk_delete_busy(),
                                            onclick: move |ev: MouseEvent| ev.stop_propagation(),
                                            onchange: {
                                                let selection_key = selection_key.clone();
                                                move |ev: FormEvent| {
                                                    let mut next = checked_rows.read().clone();
                                                    if ev.checked() {
                                                        next.insert(selection_key.clone());
                                                    } else {
                                                        next.remove(&selection_key);
                                                    }
                                                    checked_rows.set(next);
                                                }
                                            },
                                        }
                                    }
                                    if let Some(ns) = ns_cell {
                                        td { span { class: "dim", "{ns}" } }
                                    }
                                    td { "{name}" }
                                    {visible_column_names.iter().filter_map(|column| {
                                        spec.columns.iter().position(|candidate| candidate == column)
                                            .and_then(|index| cells.get(index).map(|cell| (column, cell)))
                                    }).map(|(column, cell)| {
                                        if is_node_row && matches!(column.as_str(), "CPU" | "Memory") {
                                            render_node_metric_cell(column, cell, node_usage, &node_object)
                                        } else {
                                            render_cell(cell)
                                        }
                                    })}
                                    td { class: "table-fill-column" }
                                }
                            }
                        })}
                    }
                }
                if is_loading {
                    LoadingIndicator { message: format!("Loading {}…", spec.title) }
                } else if visible.is_empty() && !has_error {
                    div { class: "page-placeholder",
                        div { class: "placeholder-icon", "▤" }
                        div { "No {spec.title} found" }
                    }
                }
            }
            if let Some(row) = selected_row {
                ObjectDetails {
                    conn: conn.clone(),
                    group: detail_group,
                    kind: detail_kind,
                    facts: detail_facts(&spec.columns, &row),
                    row,
                    targets: menu_targets,
                }
            }
            ObjectDialogs {
                conn: conn.clone(),
                request,
                status,
                on_done: move |()| {
                    let mut poll = poll;
                    poll.restart();
                },
            }
            if show_create_value {
                YamlEditorModal {
                    title: "Create resource from YAML".to_string(),
                    initial: String::new(),
                    error: create_error(),
                    busy: create_busy(),
                    apply_label: create_apply_label,
                    on_apply: on_create_apply,
                    on_cancel: move |_| {
                        create_session += 1;
                        show_create.set(false);
                    },
                }
            }
            if bulk_delete_open() {
                div { class: "modal-backdrop", onclick: cancel_bulk_delete }
                div { class: "modal",
                    div { class: "modal-title", "Delete {bulk_delete_count} {bulk_kind} resource(s)?" }
                    div { class: "modal-text",
                        "This permanently deletes the resources below. Resources managed by a controller may be recreated. This cannot be undone."
                    }
                    div { class: "delete-list", tabindex: "0",
                        for row in &selected_targets {
                            div { key: "{row.namespace}/{row.name}",
                                if !row.namespace.is_empty() {
                                    span { class: "dim", "{row.namespace} / " }
                                }
                                "{row.name}"
                                if let Some(more) = actions::also_deleted(&row.object) {
                                    div { class: "dialog-warning", "{more}" }
                                }
                            }
                        }
                    }
                    div { class: "modal-buttons",
                        button { class: "btn", onclick: cancel_bulk_delete, "Cancel" }
                        button { class: "btn danger", onclick: confirm_bulk_delete, "Delete selected" }
                    }
                }
            }
            if resize_drag().is_some() {
                div {
                    class: "table-resize-overlay",
                    onmousemove: on_resize_move,
                    onmouseup: on_resize_end,
                }
            }
        }
    }
}

/// Namespace and name of an object that was not deleted, and why.
type FailedDeletion = ((String, String), String);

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

fn render_node_metric_cell(
    column: &str,
    cell: &CellView,
    usage: Option<metrics::Usage>,
    node: &Value,
) -> Element {
    let Some(percent) = usage.and_then(|usage| node_metric_percent(column, usage, node)) else {
        return render_cell(cell);
    };
    let width = percent.clamp(0.0, 100.0);
    let label = format!(
        "{} · {:.1}% of node capacity (metrics-server)",
        cell.text, percent
    );
    let color = if column == "CPU" {
        "node-usage-cpu"
    } else {
        "node-usage-memory"
    };
    rsx! {
        td {
            title: "{label}",
            div { class: "node-usage-cell",
                span { class: "node-usage-track", span { class: "node-usage-fill {color}", style: "width: {width}%;" } }
                span { "{cell.text}" }
            }
        }
    }
}

/// Render one table cell (optionally with a leading status dot).
pub fn render_cell(c: &CellView) -> Element {
    match c.dot {
        Some(dot) => rsx! {
            td {
                div { class: "cell-status",
                    span { class: "status-dot {dot}" }
                    span { class: "{c.class}", "{c.text}" }
                }
            }
        },
        None => rsx! {
            td { span { class: "{c.class}", "{c.text}" } }
        },
    }
}

/// Toggle the sort column (asc → desc → asc …).
fn toggle_sort(sort: Signal<Option<(usize, bool)>>, idx: usize) {
    let cur = *sort.read_unchecked();
    let next = if cur == Some((idx, true)) {
        Some((idx, false))
    } else {
        Some((idx, true))
    };
    *sort.write_unchecked() = next;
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

/// Cell comparator: fractions ("3/3") compare component-wise, duration-like
/// values ("5m32s", "2d") and plain numbers numerically; the rest
/// lexicographically.
fn cell_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    if let (Some(x), Some(y)) = (parse_frac(a), parse_frac(b)) {
        return x.cmp(&y);
    }
    if let (Some(x), Some(y)) = (parse_duration_secs(a), parse_duration_secs(b)) {
        return x.partial_cmp(&y).unwrap_or(Ordering::Equal);
    }
    if let (Ok(x), Ok(y)) = (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
        return x.partial_cmp(&y).unwrap_or(Ordering::Equal);
    }
    a.cmp(b)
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

#[cfg(test)]
mod column_width_tests {
    use super::{
        clamp_column_width, compare_metric_values, default_column_width, migrate_table_columns,
        node_metric_percent, row_in_namespace_scope, visible_table_columns,
    };
    use crate::{app::Page, rows};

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
        use crate::metrics::Usage;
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
