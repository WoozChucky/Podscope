//! Discovery-driven navigation: builds navigator entries from the cluster's
//! API discovery, so every listable kind — including CRDs — gets a generic
//! page without any hardcoded knowledge.
//!
//! Built-in kinds are sorted into sidebar sections ([`section`]), CRDs live
//! under Custom Resources (one folder per API group, entries named by
//! [`humanize_kind`]), and any other kind goes under "More".
//!
//! Fetched once per connection (aggregated discovery when the server
//! supports it, legacy discovery otherwise). Each connection owns its own
//! snapshot, which resource reads, watches and mutations consult.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use anyhow::Result;
use kube::api::{Api, DynamicObject};
use kube::discovery::{verbs, ApiResource, Discovery, Scope};
use kube::Client;
use serde_json::Value;

/// One printer column of a CRD's `additionalPrinterColumns` (or a synthetic
/// built-in default such as Age).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrinterColumn {
    pub name: String,
    /// kubectl-style path, e.g. `{.status.readyReplicas}`.
    pub json_path: String,
    /// Column type; `date` columns render as a relative age.
    pub col_type: String,
}

/// One listable kind discovered in the cluster: everything needed to build
/// a page, fetch rows and run actions without further lookups.
#[derive(Clone, Debug, PartialEq)]
pub struct NavEntry {
    /// Unique page id (`Page::Generic` payload): `group/version/Kind`, or
    /// `version/Kind` for the core group.
    pub id: String,
    pub kind: String,
    /// API group; empty for the core group.
    pub group: String,
    pub version: String,
    pub plural: String,
    pub namespaced: bool,
    /// Printer columns (CRDs); empty until a synthetic Age is applied.
    pub columns: Vec<PrinterColumn>,
    /// True for kinds served by a CustomResourceDefinition.
    pub crd: bool,
}

impl NavEntry {
    /// The `ApiResource` for REST calls, with the server's exact plural.
    pub fn api_resource(&self) -> ApiResource {
        ApiResource {
            group: self.group.clone(),
            version: self.version.clone(),
            api_version: if self.group.is_empty() {
                self.version.clone()
            } else {
                format!("{}/{version}", self.group, version = self.version)
            },
            kind: self.kind.clone(),
            plural: self.plural.clone(),
        }
    }
}

// ------------------------------------------------------------------ cache ---

/// Discovery owned by one connection. Clones refer to the same snapshot;
/// separate connections never share entries, even for the same GVK.
#[derive(Clone, Default)]
pub struct DiscoveryCache(Arc<RwLock<HashMap<String, NavEntry>>>);

impl DiscoveryCache {
    pub fn replace(&self, entries: &[NavEntry]) {
        let next = entries
            .iter()
            .map(|entry| (entry.id.clone(), entry.clone()))
            .collect();
        *self.0.write().expect("discovery cache poisoned") = next;
    }

    pub fn entry_for_id(&self, id: &str) -> Option<NavEntry> {
        self.0
            .read()
            .expect("discovery cache poisoned")
            .get(id)
            .cloned()
    }

    pub fn all(&self) -> Vec<NavEntry> {
        self.0
            .read()
            .expect("discovery cache poisoned")
            .values()
            .cloned()
            .collect()
    }

    /// The entry of a kind, without copying all of them.
    pub fn find(&self, group: &str, kind: &str) -> Option<NavEntry> {
        let all = self.0.read().expect("discovery cache poisoned");
        let mut all = all.values();
        all.find(|entry| entry.group == group && entry.kind == kind)
            .cloned()
    }

    pub fn api_resource_for_id(&self, id: &str) -> Option<ApiResource> {
        self.entry_for_id(id).map(|entry| entry.api_resource())
    }
}

/// Split a page id into `(group, version, kind)`. Tolerates malformed ids
/// by falling back to the core group and version `v1`.
pub fn parse_gvk(id: &str) -> (String, String, String) {
    let parts: Vec<&str> = id.split('/').collect();
    match parts.as_slice() {
        [group, version, kind] => (
            (*group).to_string(),
            (*version).to_string(),
            (*kind).to_string(),
        ),
        [version, kind] => (String::new(), (*version).to_string(), (*kind).to_string()),
        _ => (String::new(), "v1".to_string(), id.to_string()),
    }
}

/// The page id of a group/version/kind triple (core group: no group part).
pub fn page_id(group: &str, version: &str, kind: &str) -> String {
    if group.is_empty() {
        format!("{version}/{kind}")
    } else {
        format!("{group}/{version}/{kind}")
    }
}

// --------------------------------------------------------------- fetching ---

/// Whether a kind has a dedicated page in the navigator, or is pure plumbing,
/// and so stays out of the generic sections. The group is part of the check:
/// an operator can define a kind with the name of a built-in one, as Knative
/// does with `Service`.
fn has_own_place(group: &str, kind: &str) -> bool {
    match group {
        "" => matches!(
            kind,
            "Pod"
                | "ConfigMap"
                | "Secret"
                | "Service"
                | "PersistentVolume"
                | "PersistentVolumeClaim"
                | "Node"
                | "Event"
                | "Binding"
                | "ComponentStatus"
                | "Endpoints"
        ),
        "apps" => matches!(
            kind,
            "Deployment" | "StatefulSet" | "DaemonSet" | "ReplicaSet"
        ),
        "batch" => matches!(kind, "Job" | "CronJob"),
        "autoscaling" => kind == "HorizontalPodAutoscaler",
        "events.k8s.io" => kind == "Event",
        "networking.k8s.io" | "extensions" => kind == "Ingress",
        // The Flux section has pages for these.
        _ if group.ends_with(".toolkit.fluxcd.io") => matches!(
            kind,
            "Kustomization"
                | "HelmRelease"
                | "GitRepository"
                | "OCIRepository"
                | "HelmRepository"
                | "Bucket"
                | "ExternalArtifact"
                | "ImageRepository"
                | "ImagePolicy"
                | "ImageUpdateAutomation"
                | "Alert"
                | "Provider"
                | "Receiver"
        ),
        _ => false,
    }
}

/// API groups skipped entirely: APIService plumbing, priority/fairness
/// plumbing and metrics-server. (`apiextensions.k8s.io` is *not* skipped:
/// its CustomResourceDefinition kind powers the Custom Resources →
/// "Definitions" page.)
const SKIP_GROUPS: &[&str] = &[
    "apiregistration.k8s.io",
    "flowcontrol.apiserver.k8s.io",
    "metrics.k8s.io",
];

/// Groups shipped with Kubernetes (everything else is a CRD group).
const NATIVE_GROUPS: &[&str] = &[
    "",
    "apps",
    "batch",
    "networking.k8s.io",
    "storage.k8s.io",
    "policy",
    "rbac.authorization.k8s.io",
    "coordination.k8s.io",
    "discovery.k8s.io",
    "node.k8s.io",
    "certificates.k8s.io",
    "scheduling.k8s.io",
    "admissionregistration.k8s.io",
    "apiregistration.k8s.io",
    "apiextensions.k8s.io",
    "authentication.k8s.io",
    "authorization.k8s.io",
    "events.k8s.io",
    "flowcontrol.apiserver.k8s.io",
    "metrics.k8s.io",
    "resource.k8s.io",
    "internal.apiserver.k8s.io",
];

// ---------------------------------------------------------------- sections ---

/// The sidebar section of a built-in kind, or `None` for kinds that have a
/// page of their own or belong under "More".
///
/// The split follows the categories of the Kubernetes API reference:
/// <https://kubernetes.io/docs/reference/kubernetes-api/>. Its "cluster
/// resources" that admins rarely open are collected under "System".
pub fn section(group: &str, kind: &str) -> Option<&'static str> {
    Some(match (group, kind) {
        ("", "ReplicationController")
        | ("autoscaling.k8s.io" | "autoscaling.x-k8s.io", "VerticalPodAutoscaler") => "Workloads",
        ("networking.k8s.io", "NetworkPolicy" | "IngressClass" | "IPAddress" | "ServiceCIDR") => {
            "Network"
        }
        (
            "storage.k8s.io",
            "StorageClass"
            | "VolumeAttachment"
            | "CSIDriver"
            | "CSINode"
            | "CSIStorageCapacity"
            | "VolumeAttributesClass",
        )
        | (
            "snapshot.storage.k8s.io",
            "VolumeSnapshot" | "VolumeSnapshotContent" | "VolumeSnapshotClass",
        ) => "Storage",
        ("", "LimitRange" | "ResourceQuota")
        | ("policy", "PodDisruptionBudget" | "PodSecurityPolicy")
        | ("scheduling.k8s.io", "PriorityClass") => "Policy",
        ("", "ServiceAccount")
        | (
            "rbac.authorization.k8s.io",
            "ClusterRole" | "ClusterRoleBinding" | "Role" | "RoleBinding",
        ) => "Access Control",
        ("", "Namespace") => "Namespaces",
        ("coordination.k8s.io", "Lease")
        | ("node.k8s.io", "RuntimeClass")
        | (
            "admissionregistration.k8s.io",
            "MutatingWebhookConfiguration" | "ValidatingWebhookConfiguration",
        ) => "System",
        (
            "resource.k8s.io",
            "ResourceClaim"
            | "ResourceClaimTemplate"
            | "DeviceClass"
            | "ResourceSlice"
            | "DeviceTaintRule",
        ) => "Dynamic Resource Allocation",
        _ => return None,
    })
}

/// The plural of a kind, as the Kubernetes documentation writes it:
/// `NetworkPolicy` becomes "NetworkPolicies".
pub fn plural(kind: &str) -> String {
    if kind == "Endpoints" {
        return kind.to_string();
    }
    if let Some(stem) = kind.strip_suffix('y') {
        if !stem.ends_with(['a', 'e', 'o', 'u']) {
            return format!("{stem}ies");
        }
    }
    let is_hissing = ["s", "x", "ch", "sh"].iter().any(|end| kind.ends_with(end));
    let suffix = if is_hissing { "es" } else { "s" };
    format!("{kind}{suffix}")
}

/// Humanize a kind for the navigator: split CamelCase into words, keeping
/// acronyms together — `VirtualService` → "Virtual Service", `HTTPRoute` →
/// "HTTP Route", `CSIAppNetwork` → "CSI App Network".
pub fn humanize_kind(kind: &str) -> String {
    let chars: Vec<char> = kind.chars().collect();
    let mut out = String::with_capacity(kind.len() + 4);
    for (i, &c) in chars.iter().enumerate() {
        let prev = i.checked_sub(1).map(|p| chars[p]);
        let next = chars.get(i + 1).copied();
        // Start a new word at a lower→upper transition, and at the last
        // upper of an acronym followed by a lowercase letter (HTTPRoute →
        // HTTP·Route). Digits never start a word.
        let starts_word = match prev {
            Some(p) => {
                c.is_uppercase()
                    && (p.is_lowercase()
                        || (p.is_uppercase() && next.is_some_and(|n| n.is_lowercase())))
            }
            None => false,
        };
        if starts_word && !out.is_empty() {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// Fetch every listable kind from the cluster without modifying any cache.
///
/// Uses aggregated discovery (2 requests, k8s 1.30+) and falls back to the
/// legacy per-group discovery on older servers. CRD printer columns come
/// from a single list of all CustomResourceDefinitions; if that list is not
/// permitted (403) the entries are still built, just without columns.
pub async fn fetch(client: &Client) -> Result<Vec<NavEntry>> {
    let disc = match Discovery::new(client.clone()).run_aggregated().await {
        Ok(d) => d,
        Err(_) => Discovery::new(client.clone()).run().await?,
    };
    let crd_cols = crd_printer_columns(client).await.unwrap_or_default();

    let mut entries: Vec<NavEntry> = Vec::new();
    for group in disc.groups() {
        let gname = group.name();
        if SKIP_GROUPS.contains(&gname) {
            continue;
        }
        // `resources_by_stability` (not `recommended_resources`): the latter
        // only covers the group's preferred version, so a kind served under a
        // single non-preferred version — e.g. ESO's PushSecret, which is
        // v1alpha1-only while the rest of external-secrets.io is v1 — would be
        // invisible. Stability-wise each kind resolves to its most stable
        // served version, and the main resource always precedes its `/status`
        // subresource in discovery order (the subresources are filtered below
        // anyway).
        for (ar, caps) in group.resources_by_stability() {
            // Only kinds that can actually be listed; skip subresources.
            if !caps.supports_operation(verbs::LIST) || ar.plural.contains('/') {
                continue;
            }
            if has_own_place(&ar.group, &ar.kind) {
                continue;
            }
            let columns = crd_cols
                .get(&(ar.group.clone(), ar.version.clone(), ar.kind.clone()))
                .cloned()
                .unwrap_or_default();
            entries.push(NavEntry {
                id: page_id(&ar.group, &ar.version, &ar.kind),
                kind: ar.kind.clone(),
                group: ar.group.clone(),
                version: ar.version.clone(),
                plural: ar.plural.clone(),
                namespaced: matches!(caps.scope, Scope::Namespaced),
                columns,
                crd: !NATIVE_GROUPS.contains(&ar.group.as_str()),
            });
        }
    }
    // Core group first, then groups alphabetically; kinds alphabetically.
    entries.sort_by(|a, b| (a.group.as_str(), &a.kind).cmp(&(b.group.as_str(), &b.kind)));

    Ok(entries)
}

/// Atomically replace one connection's snapshot only after a successful fetch.
pub async fn fetch_for_connection(
    client: &Client,
    cache: &DiscoveryCache,
) -> Result<Vec<NavEntry>> {
    let entries = fetch(client).await?;
    cache.replace(&entries);
    Ok(entries)
}

/// Printer columns of every served CRD version, keyed by
/// `(group, version, kind)`. One list call for all CRDs.
async fn crd_printer_columns(
    client: &Client,
) -> Result<HashMap<(String, String, String), Vec<PrinterColumn>>> {
    let res = ApiResource {
        group: "apiextensions.k8s.io".into(),
        version: "v1".into(),
        api_version: "apiextensions.k8s.io/v1".into(),
        kind: "CustomResourceDefinition".into(),
        plural: "customresourcedefinitions".into(),
    };
    let api: Api<DynamicObject> = Api::all_with(client.clone(), &res);
    let list = api.list(&Default::default()).await?;

    let mut out: HashMap<(String, String, String), Vec<PrinterColumn>> = HashMap::new();
    for crd in list.items {
        let Some(spec) = crd.data.get("spec") else {
            continue;
        };
        let group = spec
            .get("group")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let kind = spec
            .get("names")
            .and_then(|n| n.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if kind.is_empty() {
            continue;
        }
        let Some(versions) = spec.get("versions").and_then(Value::as_array) else {
            continue;
        };
        for v in versions {
            // Only served versions can be listed.
            if v.get("served").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            let Some(vname) = v.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(cols) = v.get("additionalPrinterColumns").and_then(Value::as_array) else {
                continue;
            };
            let printer: Vec<PrinterColumn> = cols
                .iter()
                .filter_map(|c| {
                    Some(PrinterColumn {
                        name: c.get("name")?.as_str()?.to_string(),
                        json_path: c.get("jsonPath")?.as_str()?.to_string(),
                        col_type: c
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("string")
                            .to_string(),
                    })
                })
                .collect();
            if !printer.is_empty() {
                out.insert((group.clone(), vname.to_string(), kind.clone()), printer);
            }
        }
    }
    Ok(out)
}

// ------------------------------------------------------------- json paths ---

/// Evaluate a kubectl-style printer-column path against an object.
///
/// Supports the subset CRD printer columns actually use: `{.a.b}`,
/// `{.a[0].b}`, `{.a["key"]}` (braces and a leading `:` optional) and
/// filter segments like `.status.conditions[?(@.type=="Ready")].status`
/// (first match wins; `&&`/`||`, comparisons against literals and truthy
/// checks). Anything more exotic (wildcards, script expressions) yields
/// `None`.
pub fn eval_json_path(obj: &Value, path: &str) -> Option<Value> {
    let mut p = path.trim();
    if let Some(rest) = p.strip_prefix('{') {
        p = rest;
    }
    if let Some(rest) = p.strip_suffix('}') {
        p = rest;
    }
    if let Some(rest) = p.strip_prefix(':') {
        p = rest;
    }
    let mut rest = p.trim_start_matches('.');
    let mut cur = obj;
    while !rest.is_empty() {
        if rest.starts_with("[?(") {
            // Filter segment: `[?(<predicate>)]` selects the first matching
            // element of the current array; the path then continues against
            // that element. `[?(` is three chars, so the predicate content
            // starts at index 3.
            let close = matching_paren(&rest[3..])?;
            let filter = &rest[3..3 + close];
            let after = &rest[3 + close..];
            let close_bracket = after.find(']')?;
            cur = apply_filter(cur, filter)?;
            rest = after[close_bracket + 1..].trim_start_matches('.');
            continue;
        }
        let is_bracket = rest.starts_with('[');
        let (seg, tail) = if is_bracket {
            // Bracket segment: array index or quoted key.
            let inner = &rest[1..];
            let close = inner.find(']')?;
            (&inner[..close], &inner[close + 1..])
        } else {
            // Dot segment: key up to the next '.' or '['.
            let end = rest.find(['.', '[']).unwrap_or(rest.len());
            (&rest[..end], &rest[end..])
        };
        if seg.is_empty() {
            return None;
        }
        cur = if let Some(quoted) = seg.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            cur.get(quoted)?
        } else if !is_bracket {
            // Dot segment: always an object key.
            cur.get(seg)?
        } else if let Ok(i) = seg.parse::<usize>() {
            cur.get(i)?
        } else {
            // Unsupported bracket syntax.
            return None;
        };
        // Consume the leading '.' of the next dot segment.
        rest = tail.strip_prefix('.').unwrap_or(tail);
    }
    Some(cur.clone())
}

/// Index of the `)` closing an expression that started just after a `(`,
/// skipping nested parentheses and double-quoted strings.
fn matching_paren(s: &str) -> Option<usize> {
    let mut depth = 1usize;
    let mut in_str = false;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'"' => in_str = !in_str,
            b'(' if !in_str => depth += 1,
            b')' if !in_str => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Split on a separator that appears outside quotes and parentheses.
fn split_top<'a>(s: &'a str, sep: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_str = false;
    let mut depth = 0i32;
    let sb = sep.as_bytes();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => in_str = !in_str,
            b'(' if !in_str => depth += 1,
            b')' if !in_str => depth -= 1,
            _ => {}
        }
        if !in_str && depth == 0 && i + sb.len() <= bytes.len() && &bytes[i..i + sb.len()] == sb {
            out.push(&s[start..i]);
            i += sb.len();
            start = i;
            continue;
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

/// First index of `needle` outside a double-quoted string.
fn find_top(s: &str, needle: &str) -> Option<usize> {
    let mut in_str = false;
    for (i, b) in s.bytes().enumerate() {
        if b == b'"' {
            in_str = !in_str;
        }
        if !in_str && s.as_bytes()[i..].starts_with(needle.as_bytes()) {
            return Some(i);
        }
    }
    None
}

/// Apply a filter predicate to an array: a reference to the first element
/// for which the predicate holds is returned (`||` groups, each an `&&`
/// chain). The result borrows from `cur`.
fn apply_filter<'a>(cur: &'a Value, filter: &str) -> Option<&'a Value> {
    let items = cur.as_array()?;
    for or_group in split_top(filter, "||") {
        let hit = items.iter().find(|it| {
            split_top(or_group, "&&")
                .iter()
                .all(|p| eval_pred(it, p.trim()))
        });
        if hit.is_some() {
            return hit;
        }
    }
    None
}

/// Evaluate one predicate against one array element. `@` refers to the
/// element; supports `==`, `!=`, `>`, `>=`, `<`, `<=` against literals and
/// bare truthy checks (`@.field`). A missing field makes the predicate fail
/// (the element is excluded), matching kubectl's filter semantics.
fn eval_pred(item: &Value, pred: &str) -> bool {
    let pred = pred.trim();
    for op in ["==", "!=", ">=", "<=", ">", "<"] {
        if let Some(pos) = find_top(pred, op) {
            let lhs = pred[..pos].trim();
            let rhs = pred[pos + op.len()..].trim();
            let Some(lv) = resolve_at(item, lhs) else {
                return false;
            };
            return compare(&lv, &literal(rhs), op);
        }
    }
    // Truthy check.
    match resolve_at(item, pred) {
        Some(v) => !is_falsy(&v),
        None => false,
    }
}

/// Resolve `@`, `@.a.b` or `@["a"]` against an element.
fn resolve_at(item: &Value, path: &str) -> Option<Value> {
    let path = path.trim();
    if path == "@" {
        return Some(item.clone());
    }
    let path = path.strip_prefix('@')?;
    eval_json_path(item, path)
}

/// Parse a filter literal: quoted string, `true`/`false`/`null`, number, or
/// fall back to a bare string.
fn literal(s: &str) -> Value {
    let s = s.trim();
    if let Some(q) = s.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        return Value::String(q.to_string());
    }
    if let Some(q) = s.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
        return Value::String(q.to_string());
    }
    match s {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "null" => Value::Null,
        _ => serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.to_string())),
    }
}

fn compare(l: &Value, r: &Value, op: &str) -> bool {
    match op {
        "==" => l == r,
        "!=" => l != r,
        _ => {
            let ord = match (l.as_f64(), r.as_f64()) {
                (Some(a), Some(b)) => a.partial_cmp(&b),
                _ => match (l.as_str(), r.as_str()) {
                    (Some(a), Some(b)) => Some(a.cmp(b)),
                    _ => return false,
                },
            };
            use std::cmp::Ordering::*;
            match ord {
                Some(Less) => op == "<" || op == "<=",
                Some(Equal) => op == "<=" || op == ">=",
                Some(Greater) => op == ">" || op == ">=",
                None => false,
            }
        }
    }
}

fn is_falsy(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::String(s) => s.is_empty(),
        _ => false,
    }
}

/// Render a resolved printer-column value as table text.
pub fn value_to_text(v: &Value) -> String {
    match v {
        Value::Null => "-".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else {
                match n.as_f64() {
                    Some(f) if f.fract() == 0.0 => format!("{}", f as i64),
                    Some(f) => format!("{f}"),
                    None => "-".to_string(),
                }
            }
        }
        Value::String(s) => s.clone(),
        // Arrays/objects: compact JSON, like kubectl.
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires PODSCOPE_LIVE_TEST_CONTEXT and read-only cluster access"]
    async fn live_discovery_populates_only_the_selected_connection() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let context =
            std::env::var("PODSCOPE_LIVE_TEST_CONTEXT").expect("set PODSCOPE_LIVE_TEST_CONTEXT");
        let config = kube::config::Kubeconfig::read().unwrap();
        let options = kube::config::KubeConfigOptions {
            context: Some(context),
            ..Default::default()
        };
        let config = kube::config::Config::from_custom_kubeconfig(config, &options)
            .await
            .unwrap();
        let client = kube::Client::try_from(config).unwrap();
        let selected = DiscoveryCache::default();
        let other = DiscoveryCache::default();
        let entries = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            fetch_for_connection(&client, &selected),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            !entries.is_empty(),
            "the test cluster should expose listable discovered kinds"
        );
        for entry in &entries {
            assert_eq!(selected.entry_for_id(&entry.id).as_ref(), Some(entry));
            assert!(other.entry_for_id(&entry.id).is_none());
        }
    }

    #[test]
    fn connection_discovery_snapshots_do_not_cross_clusters() {
        let entry = |plural: &str| NavEntry {
            id: "example.io/v1/Widget".into(),
            kind: "Widget".into(),
            group: "example.io".into(),
            version: "v1".into(),
            plural: plural.into(),
            namespaced: true,
            columns: vec![],
            crd: true,
        };
        let first = DiscoveryCache::default();
        let second = DiscoveryCache::default();
        let first_clone = first.clone();
        first.replace(&[entry("widgets")]);
        second.replace(&[entry("widgetresources")]);
        assert_eq!(
            first_clone
                .api_resource_for_id("example.io/v1/Widget")
                .unwrap()
                .plural,
            "widgets"
        );
        assert_eq!(
            second
                .api_resource_for_id("example.io/v1/Widget")
                .unwrap()
                .plural,
            "widgetresources"
        );
        first.replace(&[]);
        assert!(first_clone.entry_for_id("example.io/v1/Widget").is_none());
        assert!(second.entry_for_id("example.io/v1/Widget").is_some());
    }
    use serde_json::json;

    #[test]
    fn plain_paths() {
        let obj = json!({"metadata": {"name": "x"}, "spec": {"replicas": 3}});
        assert_eq!(eval_json_path(&obj, ".metadata.name").unwrap(), json!("x"));
        assert_eq!(eval_json_path(&obj, "{.spec.replicas}").unwrap(), json!(3));
        assert_eq!(eval_json_path(&obj, "{:.spec.replicas}").unwrap(), json!(3));
        assert!(eval_json_path(&obj, ".spec.missing").is_none());
    }

    #[test]
    fn filter_selects_first_match() {
        let obj = json!({"status": {"conditions": [
            {"type": "Ready", "status": "True", "message": "all good"},
            {"type": "Initialized", "status": "False", "message": "waiting"}
        ]}});
        assert_eq!(
            eval_json_path(&obj, ".status.conditions[?(@.type==\"Ready\")].status").unwrap(),
            json!("True")
        );
        assert_eq!(
            eval_json_path(&obj, "{.status.conditions[?(@.type==\"Ready\")].message}").unwrap(),
            json!("all good")
        );
        // Whole element, no trailing path.
        assert_eq!(
            eval_json_path(&obj, ".status.conditions[?(@.type==\"Initialized\")]").unwrap(),
            json!({"type": "Initialized", "status": "False", "message": "waiting"})
        );
    }

    #[test]
    fn filter_no_match_yields_none() {
        let obj = json!({"status": {"conditions": [{"type": "Ready", "status": "True"}]}});
        assert!(
            eval_json_path(&obj, ".status.conditions[?(@.type==\"Missing\")].status").is_none()
        );
    }

    #[test]
    fn filter_operators_and_logic() {
        let obj = json!({"items": [
            {"a": 1, "b": "x"},
            {"a": 2, "b": "y"},
            {"a": 3, "b": ""}
        ]});
        // Numeric comparison.
        assert_eq!(
            eval_json_path(&obj, ".items[?(@.a>=2)].b").unwrap(),
            json!("y")
        );
        // && chain.
        assert_eq!(
            eval_json_path(&obj, ".items[?(@.a>=2&&@.b!=\"\")].b").unwrap(),
            json!("y")
        );
        // || has lower precedence than &&: (@.a==1) || ((@.a==2 && @.b=="y")).
        assert_eq!(
            eval_json_path(&obj, ".items[?(@.a==1||@.a==2&&@.b==\"z\")].b").unwrap(),
            json!("x")
        );
        // Truthy check: empty string is falsy, so the third element is skipped.
        assert_eq!(
            eval_json_path(&obj, ".items[?(@.b)].b").unwrap(),
            json!("x")
        );
        // Missing field: == fails, != passes.
        let obj2 = json!({"items": [{"a": 1}, {"a": 2, "c": true}]});
        assert_eq!(
            eval_json_path(&obj2, ".items[?(@.c!=null)].a").unwrap(),
            json!(2)
        );
    }

    #[test]
    fn filter_on_non_array_is_none() {
        let obj = json!({"status": {"conditions": {"type": "Ready"}}});
        assert!(eval_json_path(&obj, ".status.conditions[?(@.type==\"Ready\")]").is_none());
    }

    #[test]
    fn humanize_kinds() {
        assert_eq!(humanize_kind("VirtualService"), "Virtual Service");
        assert_eq!(humanize_kind("HTTPRoute"), "HTTP Route");
        assert_eq!(
            humanize_kind("PodDisruptionBudget"),
            "Pod Disruption Budget"
        );
        // Acronyms stay together; the lowercase after them starts a word.
        assert_eq!(humanize_kind("CSIDriver"), "CSI Driver");
        assert_eq!(humanize_kind("CSIAppNetwork"), "CSI App Network");
        assert_eq!(humanize_kind("Foo"), "Foo");
        assert_eq!(humanize_kind(""), "");
    }

    #[test]
    fn built_in_kinds_have_a_section() {
        for (group, kind, expected) in [
            ("rbac.authorization.k8s.io", "ClusterRole", "Access Control"),
            // A core kind, unlike the roles it is used with.
            ("", "ServiceAccount", "Access Control"),
            ("", "ResourceQuota", "Policy"),
            ("storage.k8s.io", "StorageClass", "Storage"),
            // Custom resources that belong next to built-in kinds.
            ("snapshot.storage.k8s.io", "VolumeSnapshot", "Storage"),
            ("autoscaling.k8s.io", "VerticalPodAutoscaler", "Workloads"),
        ] {
            assert_eq!(section(group, kind), Some(expected), "{group}/{kind}");
        }
        assert_eq!(section("", "Pod"), None, "has its own page");
        assert_eq!(section("example.com", "Widget"), None);
        assert_eq!(section("example.com", "StorageClass"), None);
    }

    #[test]
    fn plurals_follow_the_documentation() {
        assert_eq!(plural("Gateway"), "Gateways");
        assert_eq!(plural("Endpoints"), "Endpoints");
        assert_eq!(plural("ServiceMesh"), "ServiceMeshes");
        for (kind, expected) in [
            ("LimitRange", "LimitRanges"),
            ("NetworkPolicy", "NetworkPolicies"),
            ("CSIStorageCapacity", "CSIStorageCapacities"),
            ("IngressClass", "IngressClasses"),
            ("IPAddress", "IPAddresses"),
            ("ServiceCIDR", "ServiceCIDRs"),
        ] {
            assert_eq!(plural(kind), expected);
        }
    }

    #[test]
    fn only_the_kinds_with_a_page_are_left_out() {
        assert!(has_own_place("", "Service"));
        assert!(has_own_place("events.k8s.io", "Event"));
        assert!(has_own_place("source.toolkit.fluxcd.io", "Bucket"));
        assert!(!has_own_place("serving.knative.dev", "Service"));
        assert!(!has_own_place("pkg.crossplane.io", "Provider"));
        assert!(!has_own_place("s3.aws.upbound.io", "Bucket"));
    }

    #[test]
    fn filters_may_contain_any_text() {
        let object = serde_json::json!({"items": [{"name": "caf\u{e9}", "value": "yes"}]});
        let path = "{.items[?(@.name==\"caf\u{e9}\")].value}";
        assert_eq!(eval_json_path(&object, path), Some("yes".into()));
        let unquoted = "{.items[?(@.caf\u{e9}==\"x\")].value}";
        assert_eq!(eval_json_path(&object, unquoted), None);
    }
}
