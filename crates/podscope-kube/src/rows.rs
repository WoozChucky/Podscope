//! Row extraction: turns typed k8s-openapi objects into generic table rows
//! so every resource page can share one list/drawer UI.

use anyhow::Result;
use k8s_openapi::api::apps::v1::{DaemonSet, Deployment, ReplicaSet, StatefulSet};
use k8s_openapi::api::autoscaling::v2::{
    CrossVersionObjectReference, HorizontalPodAutoscaler, MetricIdentifier, MetricSpec,
    MetricStatus, MetricTarget, MetricValueStatus,
};
use k8s_openapi::api::batch::v1::{CronJob, Job};
use k8s_openapi::api::core::v1::{
    ConfigMap, Event, Namespace, Node, PersistentVolume, PersistentVolumeClaim, Pod, Secret,
    Service,
};
use k8s_openapi::api::networking::v1::Ingress;
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
use kube::{Api, Client};
use serde::Serialize;
use serde_json::Value;

use crate::ResourceKind;

/// One table cell: text, optional leading status dot, optional CSS class.
#[derive(Clone, Debug, PartialEq)]
pub struct CellView {
    pub text: String,
    pub class: &'static str,
    pub dot: Option<&'static str>,
}

/// One row of a resource table.
#[derive(Clone, Debug, PartialEq)]
pub struct RowView {
    pub namespace: String,
    pub name: String,
    /// Cells, in the order of [`KindSpec::columns`].
    pub cells: Vec<CellView>,
    /// The full object as JSON (managedFields stripped), for the YAML view.
    pub object: Value,
    /// Most recent occurrence timestamp (unix seconds); orders the Events
    /// page newest-first. Zero for every other kind.
    pub ts: i64,
}

/// Column layout for one resource kind.
pub struct KindSpec {
    pub title: String,
    /// Whether rows carry a namespace (false for cluster-scoped kinds).
    pub namespaced: bool,
    pub columns: Vec<String>,
}

/// Column spec per page. Generic (discovery-driven) pages take their
/// columns from the CRD's printer columns via the discovery cache.
pub fn kind_spec(page: &ResourceKind, discovery: &crate::discovery::DiscoveryCache) -> KindSpec {
    use ResourceKind::*;
    let mk = |title: &'static str, namespaced: bool, columns: &[&'static str]| KindSpec {
        title: title.to_string(),
        namespaced,
        columns: columns.iter().map(|s| s.to_string()).collect(),
    };

    match page {
        Pods => mk(
            "Pods",
            true,
            &[
                "Status",
                "Ready",
                "Restarts",
                "Node",
                "Age",
                "Controlled By",
                "CPU",
                "Memory",
                "QoS",
            ],
        ),
        Deployments => mk(
            "Deployments",
            true,
            &["Ready", "Up-to-date", "Available", "Age"],
        ),
        StatefulSets => mk("StatefulSets", true, &["Ready", "Age"]),
        DaemonSets => mk("DaemonSets", true, &["Desired", "Current", "Ready", "Age"]),
        ReplicaSets => mk("ReplicaSets", true, &["Ready", "Age"]),
        Jobs => mk("Jobs", true, &["Completions", "Age"]),
        CronJobs => mk("CronJobs", true, &["Schedule", "Suspend", "Active", "Age"]),
        HPAs => mk(
            "HPAs",
            true,
            &[
                "Metrics", "Min Pods", "Max Pods", "Replicas", "Age", "Status",
            ],
        ),
        ConfigMaps => mk("ConfigMaps", true, &["Data", "Age"]),
        Secrets => mk("Secrets", true, &["Type", "Data", "Age"]),
        Services => mk("Services", true, &["Type", "Cluster IP", "Ports", "Age"]),
        Ingresses => mk("Ingresses", true, &["Hosts", "Address", "Age"]),
        PersistentVolumes => mk(
            "PersistentVolumes",
            false,
            &["Capacity", "Access Modes", "Status", "Claim", "Age"],
        ),
        PersistentVolumeClaims => mk(
            "PersistentVolumeClaims",
            true,
            &["Status", "Volume", "Capacity", "Age"],
        ),
        Nodes => mk(
            "Nodes",
            false,
            &[
                "Status", "Roles", "Version", "Age", "CPU", "Memory", "Taints",
            ],
        ),
        Events => mk(
            "Events",
            true,
            &["Type", "Reason", "Object", "Message", "Age"],
        ),
        // Generic pages are titled and columned by the discovery cache.
        Generic(id) => generic_spec(id, discovery),
    }
}

/// The column layout of a generic (discovery-driven) page, including the
/// synthetic Age column when the kind has no printer columns.
fn generic_spec(id: &str, discovery: &crate::discovery::DiscoveryCache) -> KindSpec {
    match discovery.entry_for_id(id) {
        Some(e) => KindSpec {
            title: crate::discovery::plural(&e.kind),
            namespaced: e.namespaced,
            columns: effective_columns(&e)
                .iter()
                .map(|c| c.name.clone())
                .collect(),
        },
        None => KindSpec {
            title: crate::discovery::plural(&crate::discovery::parse_gvk(id).2),
            namespaced: true,
            columns: vec!["Age".to_string()],
        },
    }
}

/// Fetch rows for the given page (all namespaces).
pub async fn fetch_rows(
    client: &Client,
    page: &ResourceKind,
    discovery: &crate::discovery::DiscoveryCache,
) -> Result<Vec<RowView>> {
    match page {
        ResourceKind::Pods => pods(client).await,
        ResourceKind::Deployments => deployments(client).await,
        ResourceKind::StatefulSets => stateful_sets(client).await,
        ResourceKind::DaemonSets => daemon_sets(client).await,
        ResourceKind::ReplicaSets => replica_sets(client).await,
        ResourceKind::Jobs => jobs(client).await,
        ResourceKind::CronJobs => cron_jobs(client).await,
        ResourceKind::HPAs => hpas(client).await,
        ResourceKind::ConfigMaps => config_maps(client).await,
        ResourceKind::Secrets => secrets(client).await,
        ResourceKind::Services => services(client).await,
        ResourceKind::Ingresses => ingresses(client).await,
        ResourceKind::PersistentVolumes => persistent_volumes(client).await,
        ResourceKind::PersistentVolumeClaims => persistent_volume_claims(client).await,
        ResourceKind::Nodes => nodes(client).await,
        ResourceKind::Events => events(client).await,
        ResourceKind::Generic(id) => generic_rows(client, id, discovery).await,
    }
}

/// List namespace names (sorted), for the namespace selector.
pub async fn list_namespaces(client: &Client) -> Result<Vec<String>> {
    let api: Api<Namespace> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut names: Vec<String> = list
        .items
        .iter()
        .filter_map(|n| n.metadata.name.clone())
        .collect();
    names.sort();
    Ok(names)
}

// ---------- generic (discovery-driven) rows ----------

/// The columns of a discovery entry, with the synthetic Age column when the
/// kind (a built-in without printer columns, or a CRD without any) declares
/// none.
pub fn effective_columns(
    entry: &crate::discovery::NavEntry,
) -> Vec<crate::discovery::PrinterColumn> {
    if entry.columns.is_empty() {
        vec![crate::discovery::PrinterColumn {
            name: "Age".to_string(),
            json_path: "{.metadata.creationTimestamp}".to_string(),
            col_type: "date".to_string(),
        }]
    } else {
        entry.columns.clone()
    }
}

/// List any discovered kind via its exact `ApiResource` (correct plural,
/// including irregular CRD plurals) and render printer-column cells.
async fn generic_rows(
    client: &Client,
    id: &str,
    discovery: &crate::discovery::DiscoveryCache,
) -> Result<Vec<RowView>> {
    let entry = discovery
        .entry_for_id(id)
        .ok_or_else(|| anyhow::anyhow!("no discovery entry for {id}"))?;
    let api: Api<kube::api::DynamicObject> = Api::all_with(client.clone(), &entry.api_resource());
    let list = api.list(&Default::default()).await?;
    let columns = effective_columns(&entry);
    let mut rows: Vec<RowView> = list
        .items
        .iter()
        .map(|obj| generic_row(obj, &entry, &columns))
        .collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One row of a discovered kind: printer-column cells over the object JSON.
pub fn generic_row(
    obj: &kube::api::DynamicObject,
    entry: &crate::discovery::NavEntry,
    columns: &[crate::discovery::PrinterColumn],
) -> RowView {
    let md = &obj.metadata;
    // The API server may leave the type out of list items.
    let mut typed = obj.clone();
    typed.types.get_or_insert_with(|| {
        let resource = entry.api_resource();
        kube::core::TypeMeta {
            api_version: resource.api_version,
            kind: resource.kind,
        }
    });
    let object = object_json(&typed);
    let cells = columns.iter().map(|c| printer_cell(&object, c)).collect();
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells,
        object,
        ts: 0,
    }
}

/// One printer-column cell: `date` columns render as a relative age,
/// everything else as the resolved value's text.
fn printer_cell(object: &Value, col: &crate::discovery::PrinterColumn) -> CellView {
    let Some(v) = crate::discovery::eval_json_path(object, &col.json_path) else {
        return cell("-", "dim");
    };
    if col.col_type == "date" {
        if let Some(s) = v.as_str() {
            if let Ok(ts) = s.parse::<k8s_openapi::jiff::Timestamp>() {
                return cell(format_age(Some(ts.as_second())), "dim");
            }
        }
    }
    cell(crate::discovery::value_to_text(&v), "")
}

// ---------- autoscaling (HorizontalPodAutoscaler) ----------

/// HorizontalPodAutoscalers in all namespaces. Uses autoscaling/v2 when the
/// server serves it and falls back to autoscaling/v1 on clusters that predate
/// it (k8s < 1.23). Columns: Metrics (current/target per
/// metric), Min Pods, Max Pods, Replicas (current), Age and a Status cell
/// listing the Ready conditions.
async fn hpas(client: &Client) -> Result<Vec<RowView>> {
    match hpas_v2(client).await {
        Ok(rows) => Ok(rows),
        // v2 group not served (pre-1.23 cluster): retry with v1.
        Err(kube::Error::Api(e)) if e.code == 404 => hpas_v1(client).await,
        Err(e) => Err(e.into()),
    }
}

async fn hpas_v2(client: &Client) -> std::result::Result<Vec<RowView>, kube::Error> {
    let api: Api<HorizontalPodAutoscaler> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(hpa_v2_row).collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One autoscaling/v2 HPA row: metrics, min/max replicas, current replicas,
/// age and the status conditions.
pub fn hpa_v2_row(hpa: &HorizontalPodAutoscaler) -> RowView {
    let md = &hpa.metadata;
    let object = object_json(hpa);
    let cells = vec![
        hpa_metrics_v2_cell(hpa),
        cell(hpa.spec.min_replicas.unwrap_or(0).to_string(), "dim"),
        cell(hpa.spec.max_replicas.to_string(), ""),
        cell(
            hpa.status
                .as_ref()
                .and_then(|s| s.current_replicas)
                .unwrap_or(0)
                .to_string(),
            "",
        ),
        created_of(md),
        hpa_status_cell(hpa),
    ];
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells,
        object,
        ts: 0,
    }
}

/// autoscaling/v1 HPAs: a single CPU-utilization metric instead of a metric
/// list, and no status conditions.
async fn hpas_v1(client: &Client) -> Result<Vec<RowView>> {
    use k8s_openapi::api::autoscaling::v1::HorizontalPodAutoscaler;
    let api: Api<HorizontalPodAutoscaler> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(hpa_v1_row).collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One autoscaling/v1 HPA row: the single CPU-utilization metric, min/max,
/// current replicas and age.
pub fn hpa_v1_row(hpa: &k8s_openapi::api::autoscaling::v1::HorizontalPodAutoscaler) -> RowView {
    let md = &hpa.metadata;
    let object = object_json(hpa);
    let target = hpa
        .spec
        .target_cpu_utilization_percentage
        .map(|n| format!("{n}%"));
    let current = hpa
        .status
        .as_ref()
        .and_then(|s| s.current_cpu_utilization_percentage)
        .map(|n| format!("{n}%"));
    let metrics = match (current, target) {
        (Some(c), Some(t)) => cell(format!("cpu {c} / {t}"), ""),
        _ => cell("--", "dim"),
    };
    let cells = vec![
        metrics,
        cell(
            hpa.spec
                .min_replicas
                .map(|n| n.to_string())
                .unwrap_or_else(|| "-".into()),
            "dim",
        ),
        cell(hpa.spec.max_replicas.to_string(), ""),
        cell(
            hpa.status
                .as_ref()
                .map(|s| s.current_replicas.to_string())
                .unwrap_or_else(|| "0".into()),
            "",
        ),
        created_of(md),
        cell("Unknown", "dim"),
    ];
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells,
        object,
        ts: 0,
    }
}

/// Whether the autoscaler works, from its conditions. True is good for
/// AbleToScale and ScalingActive only; the other types just describe the
/// current state.
///
/// <https://kubernetes.io/docs/tasks/run-application/horizontal-pod-autoscale-walkthrough/#appendix-horizontal-pod-autoscaler-status-conditions>
fn hpa_status_cell(hpa: &HorizontalPodAutoscaler) -> CellView {
    let conditions = hpa
        .status
        .as_ref()
        .and_then(|s| s.conditions.as_deref())
        .unwrap_or_default();
    if conditions.is_empty() {
        return cell("Unknown", "dim");
    }
    let find = |kind: &str| conditions.iter().find(|c| c.type_ == kind);
    for kind in ["AbleToScale", "ScalingActive"] {
        let Some(condition) = find(kind).filter(|c| c.status != "True") else {
            continue;
        };
        return match condition.reason.as_deref() {
            Some("ScalingDisabled") => cell("Paused", "dim"),
            Some(reason) if !reason.is_empty() => dot_cell(reason, "error", ""),
            _ => dot_cell("Not working", "error", ""),
        };
    }
    let limit = find("ScalingLimited")
        .filter(|c| c.status == "True")
        .and_then(|c| c.reason.as_deref());
    match limit {
        Some("TooManyReplicas") => dot_cell("At maximum", "warning", ""),
        Some("TooFewReplicas") => dot_cell("At minimum", "ok", ""),
        _ => dot_cell("Active", "ok", ""),
    }
}

/// What an autoscaling/v2 metric measures. A spec metric and its status entry
/// describe the same thing in different types; this is what they share.
#[derive(PartialEq)]
enum MetricId<'a> {
    Resource(&'a str),
    ContainerResource(&'a str, &'a str),
    Pods(&'a MetricIdentifier),
    Object(&'a MetricIdentifier, &'a CrossVersionObjectReference),
    External(&'a MetricIdentifier),
}

impl MetricId<'_> {
    fn label(&self) -> String {
        match self {
            Self::Resource(name) => name.to_string(),
            Self::ContainerResource(container, name) => format!("{container}/{name}"),
            Self::Pods(metric) | Self::Object(metric, _) | Self::External(metric) => {
                metric.name.clone()
            }
        }
    }
}

/// Exactly one source is set, the one `type` names.
fn metric_target(m: &MetricSpec) -> Option<(MetricId<'_>, &MetricTarget)> {
    if let Some(r) = &m.resource {
        Some((MetricId::Resource(&r.name), &r.target))
    } else if let Some(c) = &m.container_resource {
        Some((
            MetricId::ContainerResource(&c.container, &c.name),
            &c.target,
        ))
    } else if let Some(p) = &m.pods {
        Some((MetricId::Pods(&p.metric), &p.target))
    } else if let Some(o) = &m.object {
        Some((MetricId::Object(&o.metric, &o.described_object), &o.target))
    } else {
        let e = m.external.as_ref()?;
        Some((MetricId::External(&e.metric), &e.target))
    }
}

fn metric_current(m: &MetricStatus) -> Option<(MetricId<'_>, &MetricValueStatus)> {
    if let Some(r) = &m.resource {
        Some((MetricId::Resource(&r.name), &r.current))
    } else if let Some(c) = &m.container_resource {
        Some((
            MetricId::ContainerResource(&c.container, &c.name),
            &c.current,
        ))
    } else if let Some(p) = &m.pods {
        Some((MetricId::Pods(&p.metric), &p.current))
    } else if let Some(o) = &m.object {
        Some((MetricId::Object(&o.metric, &o.described_object), &o.current))
    } else {
        let e = m.external.as_ref()?;
        Some((MetricId::External(&e.metric), &e.current))
    }
}

/// Every metric as "name current/target", e.g. "cpu 42%/80%". The target's
/// type decides which of the current figures it is compared with.
fn hpa_metrics_v2_cell(hpa: &HorizontalPodAutoscaler) -> CellView {
    let status = hpa.status.as_ref().and_then(|s| s.current_metrics.as_ref());
    let current: Vec<_> = status
        .into_iter()
        .flatten()
        .filter_map(metric_current)
        .collect();
    let metrics = hpa.spec.metrics.iter().flatten();
    let texts: Vec<String> = metrics
        .filter_map(metric_target)
        .map(|(id, target)| {
            let now = current.iter().find(|(c, _)| *c == id).map(|(_, v)| *v);
            let percent = |n: i32| format!("{n}%");
            let amount = |q: &Quantity| q.0.clone();
            let (now, wanted) = match target.type_.as_str() {
                "Utilization" => (
                    now.and_then(|v| v.average_utilization).map(percent),
                    target.average_utilization.map(percent),
                ),
                "AverageValue" => (
                    now.and_then(|v| v.average_value.as_ref()).map(amount),
                    target
                        .average_value
                        .as_ref()
                        .map(|q| format!("{} per pod", q.0)),
                ),
                _ => (
                    now.and_then(|v| v.value.as_ref()).map(amount),
                    target.value.as_ref().map(amount),
                ),
            };
            let or_unknown = |text: Option<String>| text.unwrap_or_else(|| "?".to_string());
            format!("{} {}/{}", id.label(), or_unknown(now), or_unknown(wanted))
        })
        .collect();
    if texts.is_empty() {
        return cell("-", "dim");
    }
    cell(texts.join(", "), "")
}

/// Kinds shown as count cards on the overview dashboard, in display order.
const COUNTED: [ResourceKind; 14] = [
    ResourceKind::Pods,
    ResourceKind::Deployments,
    ResourceKind::StatefulSets,
    ResourceKind::DaemonSets,
    ResourceKind::ReplicaSets,
    ResourceKind::Jobs,
    ResourceKind::CronJobs,
    ResourceKind::ConfigMaps,
    ResourceKind::Secrets,
    ResourceKind::Services,
    ResourceKind::Ingresses,
    ResourceKind::PersistentVolumes,
    ResourceKind::PersistentVolumeClaims,
    ResourceKind::Nodes,
];

/// Cluster-wide object counts per kind, for the overview dashboard.
///
/// All kinds are listed concurrently; a kind that fails (e.g. restricted
/// RBAC) is omitted rather than failing the whole snapshot.
pub async fn count_kinds(client: &Client) -> Vec<(ResourceKind, usize)> {
    let discovery = crate::discovery::DiscoveryCache::default();
    let results =
        futures::future::join_all(COUNTED.iter().map(|p| fetch_rows(client, p, &discovery))).await;
    COUNTED
        .iter()
        .zip(results)
        .filter_map(|(page, rows)| rows.ok().map(|r| (page.clone(), r.len())))
        .collect()
}

// ---------- helpers ----------

fn cell(text: impl Into<String>, class: &'static str) -> CellView {
    CellView {
        text: text.into(),
        class,
        dot: None,
    }
}

fn dot_cell(text: impl Into<String>, dot: &'static str, class: &'static str) -> CellView {
    CellView {
        text: text.into(),
        class,
        dot: Some(dot),
    }
}

/// Serialize a k8s object for the YAML view, dropping managedFields noise.
fn object_json<T: Serialize>(obj: &T) -> Value {
    let mut v = serde_json::to_value(obj).unwrap_or(Value::Null);
    if let Some(map) = v.get_mut("metadata").and_then(Value::as_object_mut) {
        map.remove("managedFields");
    }
    if v["kind"] == "Secret" && v["apiVersion"] == "v1" {
        remove_secret_values(&mut v);
    }
    v
}

/// Leave out what a Secret keeps secret. `kubectl apply` stores a copy of the
/// values in an annotation.
fn remove_secret_values(secret: &mut Value) {
    if let Some(map) = secret.as_object_mut() {
        map.remove("data");
        map.remove("stringData");
    }
    if let Some(annotations) = secret
        .pointer_mut("/metadata/annotations")
        .and_then(Value::as_object_mut)
    {
        annotations.remove("kubectl.kubernetes.io/last-applied-configuration");
    }
}

fn namespace_of(md: &k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta) -> String {
    md.namespace.clone().unwrap_or_default()
}

fn created_of(md: &k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta) -> CellView {
    cell(
        format_age(md.creation_timestamp.as_ref().map(|t| t.0.as_second())),
        "dim",
    )
}

/// Human-friendly relative age ("37s", "14m", "3h", "6d").
pub fn format_age(created_unix: Option<i64>) -> String {
    let Some(created) = created_unix else {
        return "-".into();
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default();
    let secs = (now - created).max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86400)
    }
}

/// Ready-count cell ("2/3"), colored by health.
fn ratio_cell(ready: i32, total: i32) -> CellView {
    let text = format!("{ready}/{total}");
    let (class, dot) = if total == 0 {
        ("dim", None)
    } else if ready == total {
        ("phase-running", Some("ok"))
    } else if ready > 0 {
        ("phase-pending", Some("warning"))
    } else {
        ("phase-failed", Some("error"))
    };
    match dot {
        Some(d) => dot_cell(text, d, class),
        None => cell(text, class),
    }
}

fn phase_dot(phase: Option<&str>) -> (&'static str, &'static str) {
    match phase {
        Some("Running") | Some("Active") | Some("Bound") | Some("Available") => {
            ("ok", "phase-running")
        }
        Some("Pending") | Some("ContainerCreating") => ("warning", "phase-pending"),
        Some("Failed") | Some("Lost") => ("error", "phase-failed"),
        Some("Succeeded") => ("ok", "phase-succeeded"),
        _ => ("unknown", "phase-unknown"),
    }
}

// ---------- per-kind fetchers ----------

async fn pods(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<Pod> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(pod_row).collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One Pod row: status phase, ready ratio, restarts, node, age, and direct controller.
pub fn pod_row(pod: &Pod) -> RowView {
    let md = &pod.metadata;
    let status = pod.status.as_ref();
    let phase = status.and_then(|s| s.phase.as_deref()).unwrap_or("Unknown");
    let container_statuses = status
        .and_then(|s| s.container_statuses.as_deref())
        .unwrap_or_default();
    let ready = container_statuses.iter().filter(|c| c.ready).count() as i32;
    let total = pod
        .spec
        .as_ref()
        .map(|s| s.containers.len() as i32)
        .unwrap_or(0);
    let restarts: i32 = container_statuses.iter().map(|c| c.restart_count).sum();
    let node = pod.spec.as_ref().and_then(|s| s.node_name.clone());

    let (dot, cls) = phase_dot(Some(phase));
    let status_cell = dot_cell(phase.to_string(), dot, cls);
    // The containers of a Pod that has done its work are not ready, as they should.
    let ready_cell = match phase {
        "Succeeded" => cell(format!("{ready}/{total}"), "dim"),
        _ => ratio_cell(ready, total),
    };
    let restarts_cell = if restarts > 0 {
        cell(restarts.to_string(), "phase-pending")
    } else {
        cell("0", "dim")
    };
    let node_cell = cell(node.unwrap_or_else(|| "-".into()), "dim");
    // Pod owner references identify the direct controller (e.g. Job or
    // ReplicaSet). Do not infer a grandparent such as CronJob or Deployment.
    let controller = md
        .owner_references
        .as_deref()
        .unwrap_or_default()
        .iter()
        .find(|owner| owner.controller == Some(true))
        .map(|owner| format!("{}/{}", owner.kind, owner.name))
        .unwrap_or_else(|| "-".to_string());

    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![
            status_cell,
            ready_cell,
            restarts_cell,
            node_cell,
            created_of(md),
            cell(controller, "dim"),
            cell("N/A", "dim"),
            cell("N/A", "dim"),
            cell(
                status
                    .and_then(|s| s.qos_class.clone())
                    .unwrap_or_else(|| "—".to_string()),
                "dim",
            ),
        ],
        object: object_json(pod),
        ts: 0,
    }
}

async fn deployments(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<Deployment> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(deployment_row).collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One Deployment row: ready ratio, up-to-date, available, age.
pub fn deployment_row(d: &Deployment) -> RowView {
    let md = &d.metadata;
    let st = d.status.as_ref();
    let desired = d.spec.replicas.unwrap_or(0);
    let ready = st.and_then(|s| s.ready_replicas).unwrap_or(0);
    let updated = st.and_then(|s| s.updated_replicas).unwrap_or(0);
    let available = st.and_then(|s| s.available_replicas).unwrap_or(0);
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![
            ratio_cell(ready, desired),
            cell(
                updated.to_string(),
                if updated == desired {
                    "phase-running"
                } else {
                    "phase-pending"
                },
            ),
            cell(
                available.to_string(),
                if available == desired {
                    "phase-running"
                } else {
                    "phase-pending"
                },
            ),
            created_of(md),
        ],
        object: object_json(d),
        ts: 0,
    }
}

async fn stateful_sets(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<StatefulSet> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(stateful_set_row).collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One StatefulSet row: ready ratio, age.
pub fn stateful_set_row(s: &StatefulSet) -> RowView {
    let md = &s.metadata;
    let desired = s.spec.replicas.unwrap_or(0);
    let ready = s
        .status
        .as_ref()
        .and_then(|st| st.ready_replicas)
        .unwrap_or(0);
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![ratio_cell(ready, desired), created_of(md)],
        object: object_json(s),
        ts: 0,
    }
}

async fn daemon_sets(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<DaemonSet> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(daemon_set_row).collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One DaemonSet row: desired/current/ready scheduled counts, age.
pub fn daemon_set_row(d: &DaemonSet) -> RowView {
    let md = &d.metadata;
    let st = d.status.as_ref();
    let desired = st.map(|s| s.desired_number_scheduled).unwrap_or(0);
    let current = st.map(|s| s.current_number_scheduled).unwrap_or(0);
    let ready = st.map(|s| s.number_ready).unwrap_or(0);
    let num_cell = |v: i32, want: i32| {
        cell(
            v.to_string(),
            if v == want {
                "phase-running"
            } else {
                "phase-pending"
            },
        )
    };
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![
            num_cell(desired, desired),
            num_cell(current, desired),
            num_cell(ready, desired),
            created_of(md),
        ],
        object: object_json(d),
        ts: 0,
    }
}

async fn replica_sets(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<ReplicaSet> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(replica_set_row).collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One ReplicaSet row: ready ratio, age.
pub fn replica_set_row(rs: &ReplicaSet) -> RowView {
    let md = &rs.metadata;
    let desired = rs.spec.replicas.unwrap_or(0);
    let st = rs.status.as_ref();
    // The API leaves the number out if it is zero.
    let ready = st.and_then(|s| s.ready_replicas).unwrap_or(0);
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![ratio_cell(ready, desired), created_of(md)],
        object: object_json(rs),
        ts: 0,
    }
}

async fn jobs(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<Job> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(job_row).collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One Job row: completions (succeeded/total when a target is set), age.
pub fn job_row(j: &Job) -> RowView {
    let md = &j.metadata;
    let succeeded = j.status.as_ref().and_then(|s| s.succeeded).unwrap_or(0);
    let total = j
        .spec
        .as_ref()
        .and_then(|s| s.completions.or(s.parallelism))
        .unwrap_or(0);
    let completions = if total > 0 {
        ratio_cell(succeeded, total)
    } else if succeeded > 0 {
        cell(succeeded.to_string(), "phase-running")
    } else {
        cell("-", "dim")
    };
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![completions, created_of(md)],
        object: object_json(j),
        ts: 0,
    }
}

async fn cron_jobs(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<CronJob> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(cron_job_row).collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One CronJob row: schedule, suspend flag, active count, age.
pub fn cron_job_row(cj: &CronJob) -> RowView {
    let md = &cj.metadata;
    let schedule = cj.spec.schedule.clone();
    let suspended = cj.spec.suspend.unwrap_or(false);
    let active = cj
        .status
        .as_ref()
        .and_then(|s| s.active.as_deref())
        .map(|a| a.len() as i64)
        .unwrap_or(0);
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![
            cell(schedule, ""),
            cell(
                if suspended { "Yes" } else { "No" },
                if suspended { "phase-pending" } else { "dim" },
            ),
            cell(
                active.to_string(),
                if active > 0 { "phase-running" } else { "dim" },
            ),
            created_of(md),
        ],
        object: object_json(cj),
        ts: 0,
    }
}

async fn config_maps(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<ConfigMap> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(config_map_row).collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One ConfigMap row: key count, age.
pub fn config_map_row(cm: &ConfigMap) -> RowView {
    let md = &cm.metadata;
    let keys = cm.data.as_ref().map(|d| d.len()).unwrap_or(0);
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![
            cell(
                match keys {
                    0 => "-".into(),
                    1 => "1 key".into(),
                    _ => format!("{keys} keys"),
                },
                if keys == 0 { "dim" } else { "" },
            ),
            created_of(md),
        ],
        object: object_json(cm),
        ts: 0,
    }
}

async fn secrets(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<Secret> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(secret_row).collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One Secret row: type, key count, age. Values stay masked: the YAML view
/// shows the object without data/string_data.
pub fn secret_row(s: &Secret) -> RowView {
    let md = &s.metadata;
    let keys = s.data.as_ref().map(|d| d.len()).unwrap_or(0)
        + s.string_data.as_ref().map(|d| d.len()).unwrap_or(0);
    let object = object_json(s);
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![
            cell(s.type_.clone().unwrap_or_else(|| "Opaque".into()), "dim"),
            // values are never shown (masked), only the key count
            cell(
                match keys {
                    0 => "-".into(),
                    1 => "1 key".into(),
                    _ => format!("{keys} keys"),
                },
                if keys == 0 { "dim" } else { "" },
            ),
            created_of(md),
        ],
        object,
        ts: 0,
    }
}

async fn services(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<Service> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(service_row).collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One Service row: type, cluster IP, ports, age.
pub fn service_row(s: &Service) -> RowView {
    let md = &s.metadata;
    let spec = s.spec.as_ref();
    let ports: Vec<String> = spec
        .and_then(|sp| sp.ports.as_deref())
        .unwrap_or_default()
        .iter()
        .map(|p| {
            let proto = p.protocol.as_deref().unwrap_or("TCP");
            match p.node_port {
                Some(np) => format!("{np}:{}.{proto}", p.port),
                None => format!("{}.{proto}", p.port),
            }
        })
        .collect();
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![
            cell(
                spec.and_then(|sp| sp.type_.clone())
                    .unwrap_or_else(|| "ClusterIP".into()),
                "dim",
            ),
            cell(
                spec.and_then(|sp| sp.cluster_ip.clone())
                    .filter(|ip| ip != "None")
                    .unwrap_or_else(|| "-".into()),
                "dim",
            ),
            cell(ports.join(", "), ""),
            created_of(md),
        ],
        object: object_json(s),
        ts: 0,
    }
}

async fn ingresses(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<Ingress> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(ingress_row).collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One Ingress row: hosts, load-balancer addresses, age.
pub fn ingress_row(ing: &Ingress) -> RowView {
    let md = &ing.metadata;
    let hosts: Vec<String> = ing
        .spec
        .as_ref()
        .and_then(|s| s.rules.as_deref())
        .unwrap_or_default()
        .iter()
        .filter_map(|r| r.host.clone())
        .collect();
    let addresses: Vec<String> = ing
        .status
        .as_ref()
        .and_then(|st| st.load_balancer.as_ref())
        .and_then(|lb| lb.ingress.as_deref())
        .unwrap_or_default()
        .iter()
        .filter_map(|i| i.ip.clone().or_else(|| i.hostname.clone()))
        .collect();
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![
            cell(hosts.join(", "), ""),
            cell(
                if addresses.is_empty() {
                    "-".to_string()
                } else {
                    addresses.join(", ")
                },
                "dim",
            ),
            created_of(md),
        ],
        object: object_json(ing),
        ts: 0,
    }
}

async fn persistent_volumes(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<PersistentVolume> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(pv_row).collect();
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(rows)
}

/// One PersistentVolume row: capacity, access modes, phase, claim, age.
pub fn pv_row(pv: &PersistentVolume) -> RowView {
    let md = &pv.metadata;
    let spec = pv.spec.as_ref();
    let capacity: Vec<String> = spec
        .and_then(|s| s.capacity.as_ref())
        .map(|m| m.values().map(|q| q.0.clone()).collect())
        .unwrap_or_default();
    let modes: Vec<String> = spec
        .and_then(|s| s.access_modes.clone())
        .unwrap_or_default();
    let phase = pv.status.as_ref().and_then(|s| s.phase.as_deref());
    let (dot, cls) = phase_dot(phase);
    let claim = spec
        .and_then(|s| s.claim_ref.as_ref())
        .map(|r| {
            format!(
                "{}/{}",
                r.namespace.as_deref().unwrap_or_default(),
                r.name.as_deref().unwrap_or_default()
            )
        })
        .unwrap_or_else(|| "-".into());
    RowView {
        namespace: String::new(),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![
            cell(capacity.join(", "), ""),
            cell(modes.join(", "), "dim"),
            dot_cell(phase.unwrap_or("Unknown").to_string(), dot, cls),
            cell(claim, "dim"),
            created_of(md),
        ],
        object: object_json(pv),
        ts: 0,
    }
}

async fn persistent_volume_claims(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<PersistentVolumeClaim> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(pvc_row).collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(rows)
}

/// One PersistentVolumeClaim row: phase, bound volume, capacity, age.
pub fn pvc_row(pvc: &PersistentVolumeClaim) -> RowView {
    let md = &pvc.metadata;
    let spec = pvc.spec.as_ref();
    let phase = pvc.status.as_ref().and_then(|s| s.phase.as_deref());
    let (dot, cls) = phase_dot(phase);
    // What it has, which can be more than what was asked for.
    let has = pvc.status.as_ref().and_then(|s| s.capacity.as_ref());
    let asked = || {
        let resources = spec.and_then(|s| s.resources.as_ref())?;
        resources.requests.as_ref().or(resources.limits.as_ref())
    };
    let capacity = has
        .or_else(asked)
        .map(|m| {
            m.values()
                .map(|q| q.0.clone())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_else(|| "-".into());
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![
            dot_cell(phase.unwrap_or("Unknown").to_string(), dot, cls),
            cell(
                spec.and_then(|s| s.volume_name.clone())
                    .unwrap_or_else(|| "-".into()),
                "dim",
            ),
            cell(capacity, ""),
            created_of(md),
        ],
        object: object_json(pvc),
        ts: 0,
    }
}

async fn nodes(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<Node> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(node_row).collect();
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(rows)
}

/// One Node row: Ready condition, roles, kubelet version, age.
pub fn node_row(n: &Node) -> RowView {
    let md = &n.metadata;
    let st = n.status.as_ref();
    let ready = st
        .and_then(|s| s.conditions.as_deref())
        .unwrap_or_default()
        .iter()
        .find(|c| c.type_ == "Ready")
        .map(|c| c.status.as_str());
    let cordoned = n
        .spec
        .as_ref()
        .and_then(|s| s.unschedulable)
        .unwrap_or(false);
    let status = match (ready, cordoned) {
        (Some("True"), false) => dot_cell("Ready", "ok", "phase-running"),
        (Some("True"), true) => dot_cell("Ready, SchedulingDisabled", "warning", "phase-pending"),
        (Some("False"), false) => dot_cell("NotReady", "error", "phase-failed"),
        (Some("False"), true) => dot_cell("NotReady, SchedulingDisabled", "error", "phase-failed"),
        (_, false) => dot_cell("Unknown", "warning", "phase-pending"),
        (_, true) => dot_cell("Unknown, SchedulingDisabled", "warning", "phase-pending"),
    };
    let roles: Vec<String> = md
        .labels
        .as_ref()
        .map(|labels| {
            labels
                .keys()
                .filter(|k| k.starts_with("node-role.kubernetes.io/"))
                .map(|k| k.trim_start_matches("node-role.kubernetes.io/").to_string())
                .collect()
        })
        .unwrap_or_default();
    let roles = if roles.is_empty() {
        "worker".to_string()
    } else {
        roles.join(", ")
    };
    let version = st
        .and_then(|s| s.node_info.as_ref())
        .map(|ni| ni.kubelet_version.clone())
        .unwrap_or_else(|| "-".into());
    RowView {
        namespace: String::new(),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![
            status,
            cell(roles, "dim"),
            cell(version, "dim"),
            created_of(md),
            cell("N/A", "dim"),
            cell("N/A", "dim"),
            cell(
                n.spec
                    .as_ref()
                    .and_then(|s| s.taints.as_ref())
                    .map_or(0, Vec::len)
                    .to_string(),
                "dim",
            ),
        ],
        object: object_json(n),
        ts: 0,
    }
}

async fn events(client: &Client) -> Result<Vec<RowView>> {
    let api: Api<Event> = Api::all(client.clone());
    let list = api.list(&Default::default()).await?;
    let mut rows: Vec<RowView> = list.items.iter().map(event_row).collect();
    // Newest first.
    rows.sort_by_key(|row| std::cmp::Reverse(row.ts));
    Ok(rows)
}

/// One Event row: type, reason, involved object, message, age. `ts` carries
/// the most-recent-occurrence time the Events page orders by (newest first).
pub fn event_row(ev: &Event) -> RowView {
    let md = &ev.metadata;
    let event_type = ev.type_.clone().unwrap_or_else(|| "Normal".into());
    let is_warning = event_type == "Warning";
    let object = format!(
        "{}/{}",
        ev.involved_object.kind.as_deref().unwrap_or("?"),
        ev.involved_object.name.as_deref().unwrap_or("?")
    );
    // Most recent occurrence: series > deprecated lastTimestamp >
    // eventTime > firstTimestamp.
    let ts = ev
        .series
        .as_ref()
        .and_then(|s| s.last_observed_time.as_ref())
        .map(|t| t.0.as_second())
        .or_else(|| ev.last_timestamp.as_ref().map(|t| t.0.as_second()))
        .or_else(|| ev.event_time.as_ref().map(|t| t.0.as_second()))
        .or_else(|| ev.first_timestamp.as_ref().map(|t| t.0.as_second()))
        .unwrap_or(0);
    RowView {
        namespace: namespace_of(md),
        name: md.name.clone().unwrap_or_default(),
        cells: vec![
            if is_warning {
                dot_cell(event_type, "warning", "phase-pending")
            } else {
                dot_cell(event_type, "ok", "phase-running")
            },
            cell(ev.reason.clone().unwrap_or_else(|| "-".into()), ""),
            cell(object, "dim"),
            cell(ev.message.clone().unwrap_or_default(), ""),
            cell(format_age(Some(ts)), "dim"),
        ],
        object: object_json(ev),
        ts,
    }
}

#[cfg(test)]
mod node_status_tests {
    use super::node_row;
    use k8s_openapi::api::core::v1::Node;

    #[test]
    fn a_replica_set_without_a_ready_pod_is_not_shown_as_ready() {
        let set = serde_json::json!({
            "metadata": {"name": "web-1", "namespace": "shop"},
            "spec": {"replicas": 1, "selector": {}},
            "status": {"replicas": 1},
        });
        let row = super::replica_set_row(&serde_json::from_value(set).unwrap());
        assert_eq!(row.cells[0].text, "0/1");
    }

    #[test]
    fn volumes_show_their_modes_and_real_size() {
        let volume = serde_json::json!({
            "metadata": {"name": "v"},
            "spec": {"accessModes": ["ReadWriteOnce", "ReadOnlyMany"]},
        });
        let row = super::pv_row(&serde_json::from_value(volume).unwrap());
        assert_eq!(row.cells[1].text, "ReadWriteOnce, ReadOnlyMany");
        let claim = |status| {
            let claim = serde_json::json!({
                "metadata": {"name": "c"},
                "spec": {"resources": {"requests": {"storage": "1Gi"}}},
                "status": status,
            });
            let row = super::pvc_row(&serde_json::from_value(claim).unwrap());
            row.cells[2].text.clone()
        };
        assert_eq!(claim(serde_json::json!({"phase": "Pending"})), "1Gi");
        let bound = serde_json::json!({"phase": "Bound", "capacity": {"storage": "2Gi"}});
        assert_eq!(claim(bound), "2Gi");
    }

    #[test]
    fn a_pod_that_has_done_its_work_is_not_shown_as_broken() {
        let ready = |phase: &str| {
            let pod = serde_json::json!({
                "metadata": {"name": "job-1", "namespace": "shop"},
                "spec": {"containers": [{"name": "job"}]},
                "status": {"phase": phase},
            });
            super::pod_row(&serde_json::from_value(pod).unwrap()).cells[1].clone()
        };
        assert_eq!(ready("Succeeded").text, "0/1");
        assert_ne!(ready("Succeeded").dot, ready("Failed").dot);
    }

    #[test]
    fn node_status_distinguishes_cordoned_and_unknown() {
        let node: Node = serde_json::from_value(serde_json::json!({
            "metadata": {"name": "one"},
            "spec": {"unschedulable": true},
            "status": {"conditions": [{"type": "Ready", "status": "True"}]}
        }))
        .unwrap();
        assert_eq!(node_row(&node).cells[0].text, "Ready, SchedulingDisabled");
        let node: Node =
            serde_json::from_value(serde_json::json!({"metadata": {"name": "two"}})).unwrap();
        assert_eq!(node_row(&node).cells[0].text, "Unknown");
    }
}

#[cfg(test)]
mod pod_controller_tests {
    use super::{kind_spec, pod_row};
    use crate::ResourceKind;
    use k8s_openapi::api::core::v1::Pod;
    use serde_json::json;

    fn pod(owners: serde_json::Value) -> Pod {
        serde_json::from_value(json!({
            "metadata": {"name": "example", "namespace": "default", "ownerReferences": owners},
            "spec": {"containers": []}
        }))
        .unwrap()
    }

    #[test]
    fn generic_columns_come_from_the_selected_connection() {
        use crate::discovery::{DiscoveryCache, NavEntry, PrinterColumn};
        let entry = |column: &str, namespaced: bool| NavEntry {
            id: "example.io/v1/Widget".into(),
            kind: "Widget".into(),
            group: "example.io".into(),
            version: "v1".into(),
            plural: "widgets".into(),
            namespaced,
            columns: vec![PrinterColumn {
                name: column.into(),
                json_path: ".status.value".into(),
                col_type: "string".into(),
            }],
            crd: true,
        };
        let first = DiscoveryCache::default();
        let second = DiscoveryCache::default();
        first.replace(&[entry("Ready", true)]);
        second.replace(&[entry("Health", false)]);
        let kind = ResourceKind::Generic("example.io/v1/Widget".into());
        let first_spec = kind_spec(&kind, &first);
        let second_spec = kind_spec(&kind, &second);
        assert_eq!(first_spec.columns, vec!["Ready"]);
        assert!(first_spec.namespaced);
        assert_eq!(second_spec.columns, vec!["Health"]);
        assert!(!second_spec.namespaced);
    }

    #[test]
    fn pod_shows_its_direct_job_controller() {
        let pod = pod(json!([
            {"apiVersion": "v1", "kind": "ConfigMap", "name": "other", "uid": "a", "controller": false},
            {"apiVersion": "batch/v1", "kind": "Job", "name": "nightly-123", "uid": "b", "controller": true}
        ]));
        let row = pod_row(&pod);
        let columns = kind_spec(
            &ResourceKind::Pods,
            &crate::discovery::DiscoveryCache::default(),
        )
        .columns;
        let index = columns
            .iter()
            .position(|name| name == "Controlled By")
            .unwrap();
        assert_eq!(row.cells.len(), columns.len());
        assert_eq!(row.cells[index].text, "Job/nightly-123");
    }

    #[test]
    fn pod_without_a_controller_does_not_invent_an_owner() {
        let with_reference = pod(json!([
            {"apiVersion": "v1", "kind": "ConfigMap", "name": "other", "uid": "a", "controller": false}
        ]));
        let index = kind_spec(
            &ResourceKind::Pods,
            &crate::discovery::DiscoveryCache::default(),
        )
        .columns
        .iter()
        .position(|name| name == "Controlled By")
        .unwrap();
        assert_eq!(pod_row(&with_reference).cells[index].text, "-");
        assert_eq!(pod_row(&pod(json!([]))).cells[index].text, "-");
    }

    #[test]
    fn hpa_metrics_pair_each_target_with_its_own_current_value() {
        use super::{hpa_metrics_v2_cell, HorizontalPodAutoscaler};
        let container = |name: &str, side: &str, value: serde_json::Value| {
            serde_json::json!({"type": "ContainerResource", "containerResource":
                {"name": "cpu", "container": name, side: value}})
        };
        let hpa: HorizontalPodAutoscaler = serde_json::from_value(serde_json::json!({
            "metadata": {"name": "web"},
            "spec": {
                "scaleTargetRef": {"kind": "Deployment", "name": "web"},
                "maxReplicas": 5,
                "metrics": [
                    container("web", "target", serde_json::json!({"type": "Utilization", "averageUtilization": 80})),
                    container("proxy", "target", serde_json::json!({"type": "Utilization", "averageUtilization": 60})),
                    {"type": "External", "external": {"metric": {"name": "queue"},
                        "target": {"type": "AverageValue", "averageValue": "30"}}}
                ]
            },
            // Not in the order of the spec, and without the external metric.
            "status": {"desiredReplicas": 1, "currentMetrics": [
                container("proxy", "current", serde_json::json!({"averageUtilization": 10, "averageValue": "5m"})),
                container("web", "current", serde_json::json!({"averageUtilization": 42, "averageValue": "90m"}))
            ]}
        }))
        .unwrap();
        assert_eq!(
            hpa_metrics_v2_cell(&hpa).text,
            "web/cpu 42%/80%, proxy/cpu 10%/60%, queue ?/30 per pod"
        );
    }

    #[test]
    fn hpa_status_reads_each_condition_by_its_meaning() {
        use super::{hpa_status_cell, HorizontalPodAutoscaler};
        let status = |conditions: &[(&str, &str, &str)]| {
            let conditions: Vec<_> = conditions
                .iter()
                .map(|(kind, status, reason)| {
                    serde_json::json!({"type": kind, "status": status, "reason": reason})
                })
                .collect();
            let hpa: HorizontalPodAutoscaler = serde_json::from_value(serde_json::json!({
                "spec": {"scaleTargetRef": {"kind": "Deployment", "name": "web"}, "maxReplicas": 5},
                "status": {"desiredReplicas": 1, "conditions": conditions}
            }))
            .unwrap();
            let cell = hpa_status_cell(&hpa);
            (cell.text, cell.dot)
        };
        let able = ("AbleToScale", "True", "ReadyForNewScale");
        let active = ("ScalingActive", "True", "ValidMetricFound");
        let not_at_zero = ("ScaledToZero", "False", "NotScaledToZero");
        let is = |text: &str, dot| (text.to_string(), dot);

        assert_eq!(
            status(&[
                able,
                active,
                ("ScalingLimited", "False", "DesiredWithinRange"),
                not_at_zero
            ]),
            is("Active", Some("ok"))
        );
        // Resting at the minimum is normal; wanting more than the maximum is not.
        assert_eq!(
            status(&[
                able,
                active,
                ("ScalingLimited", "True", "TooFewReplicas"),
                not_at_zero
            ]),
            is("At minimum", Some("ok"))
        );
        assert_eq!(
            status(&[able, active, ("ScalingLimited", "True", "TooManyReplicas")]),
            is("At maximum", Some("warning"))
        );
        assert_eq!(
            status(&[able, ("ScalingActive", "False", "FailedGetResourceMetric")]),
            is("FailedGetResourceMetric", Some("error"))
        );
        assert_eq!(
            status(&[("AbleToScale", "False", "FailedGetScale"), active]),
            is("FailedGetScale", Some("error"))
        );
        // The target was scaled to zero by hand, which pauses the autoscaler.
        assert_eq!(
            status(&[able, ("ScalingActive", "False", "ScalingDisabled")]),
            is("Paused", None)
        );
        assert_eq!(status(&[]), is("Unknown", None));
    }

    #[test]
    fn secret_values_are_left_out_of_every_kind_of_row() {
        let secret = serde_json::json!({
            "apiVersion": "v1", "kind": "Secret", "type": "Opaque",
            "metadata": {"name": "db", "namespace": "shop", "annotations": {
                "team": "payments",
                "kubectl.kubernetes.io/last-applied-configuration":
                    "{\"kind\":\"Secret\",\"data\":{\"password\":\"aHVudGVyMg==\"}}"
            }},
            "data": {"password": "aHVudGVyMg=="}
        });
        let typed = super::secret_row(&serde_json::from_value(secret.clone()).unwrap());
        // The list from discovery shows Secrets as well.
        let mut generic: kube::api::DynamicObject = serde_json::from_value(secret).unwrap();
        generic.types = None;
        let entry = crate::discovery::NavEntry {
            id: "v1/Secret".into(),
            kind: "Secret".into(),
            group: String::new(),
            version: "v1".into(),
            plural: "secrets".into(),
            namespaced: true,
            columns: Vec::new(),
            crd: false,
        };
        for row in [typed, super::generic_row(&generic, &entry, &[])] {
            assert!(
                !row.object.to_string().contains("aHVudGVyMg"),
                "{}",
                row.object
            );
            assert_eq!(row.object["metadata"]["annotations"]["team"], "payments");
        }
    }
}
