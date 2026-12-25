//! Flux CD integration: the GitOps resource kinds, generic listing through
//! [`DynamicObject`], status extraction and the row/dashboard data the Flux
//! pages render.
//!
//! k8s-openapi does not model the Flux CRDs, so every object is read as a
//! [`DynamicObject`] and its `status.conditions` / `spec` picked out with
//! plain JSON navigation (the same approach as `metrics.rs`).

use anyhow::{anyhow, Result};
use k8s_openapi::api::core::v1::Event;
use kube::api::DynamicObject;
use kube::core::{GroupVersionKind, TypeMeta};
use kube::discovery::ApiResource;
use kube::{Api, Client};
use serde_json::Value;

use crate::rows::{self, CellView, RowView};

// ---------------------------------------------------------------- views ---

/// The pages of the Flux section. `Dashboard` is the
/// overview; every other view lists one CRD kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FluxView {
    Dashboard,
    Kustomizations,
    HelmReleases,
    GitRepositories,
    OciRepositories,
    HelmRepositories,
    Buckets,
    ExternalArtifacts,
    ImageRepositories,
    ImagePolicies,
    ImageUpdateAutomations,
    Alerts,
    Providers,
    Receivers,
}

/// The views that list a kind.
const LIST_VIEWS: [FluxView; 13] = [
    FluxView::Kustomizations,
    FluxView::HelmReleases,
    FluxView::GitRepositories,
    FluxView::OciRepositories,
    FluxView::HelmRepositories,
    FluxView::Buckets,
    FluxView::ExternalArtifacts,
    FluxView::ImageRepositories,
    FluxView::ImagePolicies,
    FluxView::ImageUpdateAutomations,
    FluxView::Alerts,
    FluxView::Providers,
    FluxView::Receivers,
];

impl FluxView {
    pub fn title(self) -> &'static str {
        match self {
            FluxView::Dashboard => "Flux Dashboard",
            FluxView::Kustomizations => "Kustomizations",
            FluxView::HelmReleases => "Helm Releases",
            FluxView::GitRepositories => "Git Repositories",
            FluxView::OciRepositories => "OCI Repositories",
            FluxView::HelmRepositories => "Helm Repositories",
            FluxView::Buckets => "Buckets",
            FluxView::ExternalArtifacts => "External Artifacts",
            FluxView::ImageRepositories => "Image Repositories",
            FluxView::ImagePolicies => "Image Policies",
            FluxView::ImageUpdateAutomations => "Image Update Automations",
            FluxView::Alerts => "Alerts",
            FluxView::Providers => "Providers",
            FluxView::Receivers => "Receivers",
        }
    }

    /// The page that lists a kind of Flux.
    pub fn of_kind(group: &str, kind: &str) -> Option<Self> {
        LIST_VIEWS.into_iter().find(|view| {
            view.kind()
                .is_some_and(|k| k.group() == group && k.kind() == kind)
        })
    }

    /// The page that lists a kind with this name, whatever its group.
    pub fn of_kind_name(kind: &str) -> Option<Self> {
        LIST_VIEWS
            .into_iter()
            .find(|view| view.kind().is_some_and(|k| k.kind() == kind))
    }

    /// The CRD kind behind a list view (None for the dashboard).
    pub fn kind(self) -> Option<FluxKind> {
        use FluxKind::*;
        Some(match self {
            FluxView::Dashboard => return None,
            FluxView::Kustomizations => Kustomization,
            FluxView::HelmReleases => HelmRelease,
            FluxView::GitRepositories => GitRepository,
            FluxView::OciRepositories => OciRepository,
            FluxView::HelmRepositories => HelmRepository,
            FluxView::Buckets => Bucket,
            FluxView::ExternalArtifacts => ExternalArtifact,
            FluxView::ImageRepositories => ImageRepository,
            FluxView::ImagePolicies => ImagePolicy,
            FluxView::ImageUpdateAutomations => ImageUpdateAutomation,
            FluxView::Alerts => Alert,
            FluxView::Providers => Provider,
            FluxView::Receivers => Receiver,
        })
    }
}

// ----------------------------------------------------------------- kinds ---

/// One Flux CRD kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FluxKind {
    Kustomization,
    HelmRelease,
    GitRepository,
    OciRepository,
    HelmRepository,
    Bucket,
    ExternalArtifact,
    ImageRepository,
    ImagePolicy,
    ImageUpdateAutomation,
    Alert,
    Provider,
    Receiver,
}

impl FluxKind {
    pub fn group(self) -> &'static str {
        use FluxKind::*;
        match self {
            Kustomization => "kustomize.toolkit.fluxcd.io",
            HelmRelease => "helm.toolkit.fluxcd.io",
            GitRepository | OciRepository | HelmRepository | Bucket | ExternalArtifact => {
                "source.toolkit.fluxcd.io"
            }
            ImageRepository | ImagePolicy | ImageUpdateAutomation => "image.toolkit.fluxcd.io",
            Alert | Provider | Receiver => "notification.toolkit.fluxcd.io",
        }
    }

    pub fn kind(self) -> &'static str {
        use FluxKind::*;
        match self {
            Kustomization => "Kustomization",
            HelmRelease => "HelmRelease",
            GitRepository => "GitRepository",
            OciRepository => "OCIRepository",
            HelmRepository => "HelmRepository",
            Bucket => "Bucket",
            ExternalArtifact => "ExternalArtifact",
            ImageRepository => "ImageRepository",
            ImagePolicy => "ImagePolicy",
            ImageUpdateAutomation => "ImageUpdateAutomation",
            Alert => "Alert",
            Provider => "Provider",
            Receiver => "Receiver",
        }
    }

    /// API versions to try, newest first, back to those of early Flux 2.
    /// The first one that lists successfully is cached (see `list`).
    /// Plural resource names are inferred by `ApiResource::from_gvk`, which
    /// matches every Flux CRD's plural.
    pub fn versions(self) -> &'static [&'static str] {
        use FluxKind::*;
        match self {
            Kustomization => &["v1", "v1beta2"],
            HelmRelease => &["v2", "v2beta2", "v2beta1"],
            GitRepository | HelmRepository | Bucket | OciRepository => &["v1", "v1beta2"],
            ExternalArtifact => &["v1"],
            ImageRepository | ImagePolicy => &["v1", "v1beta2"],
            ImageUpdateAutomation => &["v1", "v1beta2", "v1beta1"],
            Alert | Provider => &["v1", "v1beta3", "v1beta2"],
            Receiver => &["v1", "v1beta2"],
        }
    }

    /// Table columns after Namespace/Name.
    pub fn columns(self) -> &'static [&'static str] {
        use FluxKind::*;
        match self {
            Kustomization => &["Status", "Suspended", "Interval", "Last applied", "Age"],
            HelmRelease => &["Status", "Suspended", "Chart", "Age"],
            GitRepository => &["Status", "URL", "Age"],
            OciRepository => &["Status", "URL", "Age"],
            HelmRepository => &["Status", "URL", "Age"],
            Bucket => &["Status", "Bucket", "Age"],
            ExternalArtifact => &["Status", "Source", "Age"],
            ImageRepository => &["Status", "Image", "Age"],
            ImagePolicy => &["Status", "Age"],
            ImageUpdateAutomation => &["Status", "Suspended", "Age"],
            Alert => &["Status", "Age"],
            Provider => &["Status", "Type", "Age"],
            Receiver => &["Status", "Type", "Age"],
        }
    }

    /// Kinds that count as "sources" on the dashboard.
    pub fn is_source(self) -> bool {
        matches!(
            self,
            FluxKind::GitRepository
                | FluxKind::OciRepository
                | FluxKind::HelmRepository
                | FluxKind::Bucket
                | FluxKind::ExternalArtifact
        )
    }
}

/// Every kind the dashboard watches, in probe order.
pub const ALL_KINDS: [FluxKind; 13] = [
    FluxKind::Kustomization,
    FluxKind::HelmRelease,
    FluxKind::GitRepository,
    FluxKind::HelmRepository,
    FluxKind::OciRepository,
    FluxKind::Bucket,
    FluxKind::ExternalArtifact,
    FluxKind::ImageRepository,
    FluxKind::ImagePolicy,
    FluxKind::ImageUpdateAutomation,
    FluxKind::Alert,
    FluxKind::Provider,
    FluxKind::Receiver,
];

// ------------------------------------------------------------- fetching ---

/// True when the API server answered 404 (the CRD is not installed).
pub fn is_not_found(err: &anyhow::Error) -> bool {
    let mut src: Option<&(dyn std::error::Error + 'static)> = Some(err.as_ref());
    while let Some(e) = src {
        if let Some(kube::Error::Api(status)) = e.downcast_ref::<kube::Error>() {
            return status.code == 404;
        }
        src = e.source();
    }
    false
}

/// List one Flux kind across all namespaces. The served API version is
/// resolved once per kind (candidates tried in order, success cached) so
/// steady-state polling costs a single request.
pub async fn list(
    client: &Client,
    versions_cache: &crate::VersionCache,
    kind: FluxKind,
) -> Result<Vec<DynamicObject>> {
    let cached = versions_cache.get(kind.group(), kind.kind());
    let mut versions: Vec<&'static str> = Vec::new();
    if let Some(v) = cached {
        versions.push(v);
    }
    for &v in kind.versions() {
        if !versions.contains(&v) {
            versions.push(v);
        }
    }

    let mut last_err: Option<anyhow::Error> = None;
    for version in versions {
        let gvk = GroupVersionKind::gvk(kind.group(), version, kind.kind());
        let res = ApiResource::from_gvk(&gvk);
        let api: Api<DynamicObject> = Api::all_with(client.clone(), &res);
        match api.list(&Default::default()).await {
            Ok(mut l) => {
                versions_cache.insert(kind.group(), kind.kind(), version);
                // List responses may leave these out of the items.
                for item in &mut l.items {
                    item.types.get_or_insert_with(|| TypeMeta {
                        api_version: res.api_version.clone(),
                        kind: res.kind.clone(),
                    });
                }
                return Ok(l.items);
            }
            Err(e) => {
                let e = anyhow!(e);
                // A real error (RBAC, network) is not a missing CRD.
                if !is_not_found(&e) {
                    return Err(e);
                }
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("no API version matched")))
}

// ------------------------------------------------------- status helpers ---

fn ptr<'a>(obj: &'a DynamicObject, path: &[&str]) -> Option<&'a Value> {
    let mut cur = &obj.data;
    for p in path {
        cur = cur.get(p)?;
    }
    Some(cur)
}

/// The `status.conditions` entry of type Ready, if present.
fn ready_condition(obj: &DynamicObject) -> Option<&Value> {
    ptr(obj, &["status", "conditions"])?
        .as_array()?
        .iter()
        .find(|c| c.get("type").and_then(Value::as_str) == Some("Ready"))
}

/// (dot, css class, label) for the Ready condition.
pub fn ready_state(obj: &DynamicObject) -> (&'static str, &'static str, &'static str) {
    match ready_condition(obj)
        .and_then(|c| c.get("status"))
        .and_then(Value::as_str)
    {
        Some("True") => ("ok", "phase-running", "Ready"),
        Some("False") => ("error", "phase-failed", "Not ready"),
        _ => ("warning", "phase-pending", "Pending"),
    }
}

/// Whether Flux only reads this object and never gives it a status: alerts,
/// providers and Helm repositories in an OCI registry. Earlier versions of Flux
/// did, and what is there is shown.
fn has_no_status(kind: FluxKind, obj: &DynamicObject) -> bool {
    let is_static = match kind {
        FluxKind::Alert | FluxKind::Provider => true,
        FluxKind::HelmRepository => ptr(obj, &["spec", "type"]) == Some(&Value::from("oci")),
        _ => false,
    };
    is_static && ready_condition(obj).is_none()
}

/// The Ready condition's message (shown under "Needs attention").
pub fn ready_message(obj: &DynamicObject) -> String {
    ready_condition(obj)
        .and_then(|c| c.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn suspended(obj: &DynamicObject) -> bool {
    ptr(obj, &["spec", "suspend"])
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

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

fn short(s: &str) -> String {
    // Revisions can be long; keep the table readable.
    match s.char_indices().nth(24) {
        Some((end, _)) => format!("{}…", &s[..end]),
        None => s.to_string(),
    }
}

fn str_at(obj: &DynamicObject, path: &[&str]) -> Option<String> {
    ptr(obj, path).and_then(Value::as_str).map(String::from)
}

/// Build table rows for one kind.
pub fn rows_for(kind: FluxKind, objs: &[DynamicObject]) -> Vec<RowView> {
    let mut rows: Vec<RowView> = objs
        .iter()
        .map(|obj| {
            let md = &obj.metadata;
            let status = if has_no_status(kind, obj) {
                cell("-", "dim")
            } else {
                let (dot, cls, label) = ready_state(obj);
                dot_cell(label, dot, cls)
            };
            let created = cell(
                rows::format_age(md.creation_timestamp.as_ref().map(|t| t.0.as_second())),
                "dim",
            );
            // Not only `data`, which has neither the metadata nor the type.
            let mut object = serde_json::to_value(obj).unwrap_or_default();
            if let Some(map) = object.get_mut("metadata").and_then(Value::as_object_mut) {
                map.remove("managedFields");
            }
            let cells: Vec<CellView> = match kind {
                FluxKind::Kustomization => vec![
                    status,
                    cell(
                        if suspended(obj) { "Yes" } else { "No" },
                        if suspended(obj) {
                            "phase-pending"
                        } else {
                            "dim"
                        },
                    ),
                    cell(
                        str_at(obj, &["spec", "interval"]).unwrap_or_else(|| "-".into()),
                        "dim",
                    ),
                    cell(
                        str_at(obj, &["status", "lastAppliedRevision"])
                            .map(|s| short(&s))
                            .unwrap_or_else(|| "-".into()),
                        "dim mono",
                    ),
                    created,
                ],
                FluxKind::HelmRelease => {
                    let chart = str_at(obj, &["spec", "chart", "spec", "chart"])
                        .or_else(|| {
                            ptr(obj, &["spec", "chart", "spec"])
                                .and_then(|c| c.get("values"))
                                .and_then(|v| v.get("chart"))
                                .and_then(Value::as_str)
                                .map(String::from)
                        })
                        .unwrap_or_else(|| "-".into());
                    vec![
                        status,
                        cell(
                            if suspended(obj) { "Yes" } else { "No" },
                            if suspended(obj) {
                                "phase-pending"
                            } else {
                                "dim"
                            },
                        ),
                        cell(chart, ""),
                        created,
                    ]
                }
                FluxKind::GitRepository | FluxKind::OciRepository | FluxKind::HelmRepository => {
                    vec![
                        status,
                        cell(
                            str_at(obj, &["spec", "url"]).unwrap_or_else(|| "-".into()),
                            "dim",
                        ),
                        created,
                    ]
                }
                FluxKind::Bucket => vec![
                    status,
                    cell(
                        str_at(obj, &["spec", "bucketName"]).unwrap_or_else(|| "-".into()),
                        "dim",
                    ),
                    created,
                ],
                FluxKind::ExternalArtifact => {
                    let source = ptr(obj, &["spec", "sourceRef"])
                        .map(|s| {
                            format!(
                                "{}/{}",
                                s.get("kind").and_then(Value::as_str).unwrap_or("?"),
                                s.get("name").and_then(Value::as_str).unwrap_or("?")
                            )
                        })
                        .unwrap_or_else(|| "-".into());
                    vec![status, cell(source, "dim"), created]
                }
                FluxKind::ImageRepository => vec![
                    status,
                    cell(
                        str_at(obj, &["spec", "image"]).unwrap_or_else(|| "-".into()),
                        "dim",
                    ),
                    created,
                ],
                FluxKind::ImagePolicy => vec![status, created],
                FluxKind::ImageUpdateAutomation => vec![
                    status,
                    cell(
                        if suspended(obj) { "Yes" } else { "No" },
                        if suspended(obj) {
                            "phase-pending"
                        } else {
                            "dim"
                        },
                    ),
                    created,
                ],
                FluxKind::Alert => vec![status, created],
                FluxKind::Provider | FluxKind::Receiver => vec![
                    status,
                    cell(
                        str_at(obj, &["spec", "type"]).unwrap_or_else(|| "-".into()),
                        "dim",
                    ),
                    created,
                ],
            };
            RowView {
                namespace: md.namespace.clone().unwrap_or_default(),
                name: md.name.clone().unwrap_or_default(),
                cells,
                object,
                ts: 0,
            }
        })
        .collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    rows
}

// ------------------------------------------------------------- dashboard ---

#[derive(Clone, Copy, Default)]
pub struct KindCounts {
    pub ready: usize,
    pub total: usize,
}

impl KindCounts {
    fn add(&mut self, obj: &DynamicObject) {
        self.total += 1;
        if ready_condition(obj)
            .and_then(|c| c.get("status"))
            .and_then(Value::as_str)
            == Some("True")
        {
            self.ready += 1;
        }
    }
}

/// One "Needs attention" entry: a resource whose Ready condition is not True.
#[derive(Clone, Debug, PartialEq)]
pub struct AttentionRow {
    pub kind: String,
    pub namespace: String,
    pub name: String,
    pub message: String,
}

/// One "Recent activity" entry: an event touching a Flux resource.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivityRow {
    pub age: String,
    pub warning: bool,
    /// Of the object that it is about.
    pub kind: String,
    pub namespace: String,
    pub name: String,
    pub message: String,
}

/// Everything the Flux dashboard needs, gathered in one pass.
#[derive(Clone)]
pub struct FluxSnapshot {
    pub installed: bool,
    pub kustomizations: KindCounts,
    pub helm_releases: KindCounts,
    pub sources: KindCounts,
    pub attention: Vec<AttentionRow>,
    pub activity: Vec<ActivityRow>,
}

/// Gather everything the Flux dashboard shows in one round trip set. Fails
/// when it is unknown whether Flux is installed.
pub async fn snapshot(
    client: &Client,
    versions_cache: &crate::VersionCache,
) -> Result<FluxSnapshot> {
    // Probe: the first kind that lists at all means Flux is installed.
    let mut installed = false;
    let mut first: Option<(FluxKind, Vec<DynamicObject>)> = None;
    let mut problem = None;
    for &kind in [FluxKind::Kustomization, FluxKind::GitRepository].iter() {
        match list(client, versions_cache, kind).await {
            Ok(items) => {
                installed = true;
                first = Some((kind, items));
                break;
            }
            Err(e) if is_not_found(&e) => {}
            Err(e) => problem = Some(e),
        }
    }
    if !installed {
        if let Some(problem) = problem {
            return Err(problem);
        }
        return Ok(FluxSnapshot {
            installed: false,
            kustomizations: KindCounts::default(),
            helm_releases: KindCounts::default(),
            sources: KindCounts::default(),
            attention: Vec::new(),
            activity: Vec::new(),
        });
    }

    // Everything else in parallel; a failing kind (RBAC) is skipped.
    let mut sets: Vec<(FluxKind, Vec<DynamicObject>)> = Vec::new();
    if let Some((kind, items)) = first {
        sets.push((kind, items));
    }
    let rest_kinds: Vec<FluxKind> = ALL_KINDS
        .iter()
        .copied()
        .filter(|k| !sets.iter().any(|(s, _)| *s == *k))
        .collect();
    let rest =
        futures::future::join_all(rest_kinds.iter().map(|k| list(client, versions_cache, *k)))
            .await;
    for (kind, res) in rest_kinds.iter().zip(rest) {
        if let Ok(items) = res {
            sets.push((*kind, items));
        }
    }

    let mut snap = FluxSnapshot {
        installed: true,
        kustomizations: KindCounts::default(),
        helm_releases: KindCounts::default(),
        sources: KindCounts::default(),
        attention: Vec::new(),
        activity: Vec::new(),
    };
    for (kind, items) in &sets {
        for obj in items {
            if kind == &FluxKind::Kustomization {
                snap.kustomizations.add(obj);
            } else if kind == &FluxKind::HelmRelease {
                snap.helm_releases.add(obj);
            }
            if kind.is_source() && !has_no_status(*kind, obj) {
                snap.sources.add(obj);
            }
            // "Needs attention" = a Ready condition that is not True. Objects
            // without any condition (never reconciled) stay out of the list —
            // they render as "Pending" in the tables instead.
            if let Some(c) = ready_condition(obj) {
                if c.get("status").and_then(Value::as_str) != Some("True") {
                    snap.attention.push(AttentionRow {
                        kind: kind.kind().to_string(),
                        namespace: obj.metadata.namespace.clone().unwrap_or_default(),
                        name: obj.metadata.name.clone().unwrap_or_default(),
                        message: ready_message(obj),
                    });
                }
            }
        }
    }
    snap.attention
        .sort_by(|a, b| (&a.kind, &a.namespace, &a.name).cmp(&(&b.kind, &b.namespace, &b.name)));

    // Recent activity: events whose object is a Flux kind.
    let kind_names: Vec<&str> = ALL_KINDS.iter().map(|k| k.kind()).collect();
    let ev_api: Api<Event> = Api::all(client.clone());
    if let Ok(list) = ev_api.list(&Default::default()).await {
        let mut events: Vec<(i64, ActivityRow)> = list
            .items
            .iter()
            .filter(|ev| {
                ev.involved_object
                    .kind
                    .as_deref()
                    .map(|k| kind_names.contains(&k))
                    .unwrap_or(false)
            })
            .map(|ev| {
                let ts = ev
                    .series
                    .as_ref()
                    .and_then(|s| s.last_observed_time.as_ref())
                    .map(|t| t.0.as_second())
                    .or_else(|| ev.last_timestamp.as_ref().map(|t| t.0.as_second()))
                    .or_else(|| ev.event_time.as_ref().map(|t| t.0.as_second()))
                    .or_else(|| ev.first_timestamp.as_ref().map(|t| t.0.as_second()))
                    .unwrap_or(0);
                (
                    ts,
                    ActivityRow {
                        age: rows::format_age(Some(ts)),
                        warning: ev.type_.as_deref() == Some("Warning"),
                        kind: ev.involved_object.kind.clone().unwrap_or_default(),
                        namespace: ev.involved_object.namespace.clone().unwrap_or_default(),
                        name: ev.involved_object.name.clone().unwrap_or_default(),
                        message: ev.message.clone().unwrap_or_default(),
                    },
                )
            })
            .collect();
        events.sort_by_key(|event| std::cmp::Reverse(event.0));
        snap.activity = events.into_iter().take(20).map(|(_, r)| r).collect();
    }

    Ok(snap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_flux_never_gives_a_status_is_not_pending() {
        let object = |spec: Value, status: Value| -> DynamicObject {
            let object =
                serde_json::json!({"metadata": {"name": "a"}, "spec": spec, "status": status});
            serde_json::from_value(object).unwrap()
        };
        let shown = |kind, object| rows_for(kind, &[object])[0].cells[0].text.clone();
        let none = || serde_json::json!({});
        let oci = || serde_json::json!({"type": "oci"});
        assert_eq!(shown(FluxKind::Alert, object(none(), none())), "-");
        assert_eq!(shown(FluxKind::Provider, object(none(), none())), "-");
        assert_eq!(shown(FluxKind::HelmRepository, object(oci(), none())), "-");
        let waits = object(none(), none());
        assert_eq!(shown(FluxKind::HelmRepository, waits), "Pending");
        // As earlier versions of Flux did.
        let ready = serde_json::json!({"conditions": [{"type": "Ready", "status": "True"}]});
        assert_eq!(shown(FluxKind::Alert, object(none(), ready)), "Ready");
    }

    #[test]
    fn suspended_resources_are_shown_as_such() {
        for (suspend, shown) in [(true, "Yes"), (false, "No")] {
            let object = serde_json::from_value(serde_json::json!({
                "metadata": {"name": "apps", "namespace": "flux-system"},
                "spec": {"suspend": suspend},
            }))
            .unwrap();
            let rows = rows_for(FluxKind::Kustomization, &[object]);
            assert_eq!(rows[0].cells[1].text, shown);
            // Shown as YAML, and used to find the object again.
            assert_eq!(rows[0].object["metadata"]["name"], "apps");
        }
    }
}
