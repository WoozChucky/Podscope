//! External Secrets Operator integration: the operator's resource kinds,
//! listing them and the rows of their list pages. [`health`] judges the
//! objects, [`references`] finds what they point to and [`dashboard`] sums them
//! up.
//!
//! The CRDs are not modeled by k8s-openapi, so everything is read as a
//! [`DynamicObject`] and picked out with plain JSON navigation — the same
//! approach as `flux.rs`. Resource plurals follow the convention
//! `kind.to_lowercase() + "s"` (e.g. `acraccesstokens`), which is what the
//! operator's CRDs actually serve.

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use kube::api::{DynamicObject, TypeMeta};
use kube::discovery::ApiResource;
use kube::{Api, Client};
use serde_json::Value;

use crate::flux::is_not_found;
use crate::rows::{self, CellView, RowView};

pub mod dashboard;
pub mod health;
pub mod references;

// ---------------------------------------------------------------- views ---

/// The pages of the External Secrets section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EsoView {
    Dashboard,
    ExternalSecrets,
    SecretStores,
    ClusterExternalSecrets,
    PushSecrets,
    Generators,
}

impl EsoView {
    pub fn title(self) -> &'static str {
        match self {
            EsoView::Dashboard => "External Secrets Dashboard",
            EsoView::ExternalSecrets => "External Secrets",
            EsoView::SecretStores => "Secret Stores",
            EsoView::ClusterExternalSecrets => "Cluster External Secrets",
            EsoView::PushSecrets => "Push Secrets",
            EsoView::Generators => "Generators",
        }
    }

    /// The page that lists objects of `kind`.
    pub fn of_kind(kind: &str) -> Self {
        match kind {
            "ExternalSecret" => EsoView::ExternalSecrets,
            "SecretStore" | "ClusterSecretStore" => EsoView::SecretStores,
            "ClusterExternalSecret" => EsoView::ClusterExternalSecrets,
            "PushSecret" => EsoView::PushSecrets,
            _ if GENERATOR_KINDS.contains(&kind) => EsoView::Generators,
            // A kind without a page of its own.
            _ => EsoView::Dashboard,
        }
    }
}

/// Whether one of the pages lists this kind.
pub fn has_page(group: &str, kind: &str) -> bool {
    matches!(
        group,
        "external-secrets.io" | "generators.external-secrets.io"
    ) && EsoView::of_kind(kind) != EsoView::Dashboard
}

// ----------------------------------------------------------------- kinds ---

/// The core ESO kinds (group `external-secrets.io`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EsoKind {
    ExternalSecret,
    SecretStore,
    ClusterSecretStore,
    ClusterExternalSecret,
    PushSecret,
}

impl EsoKind {
    pub fn group(self) -> &'static str {
        "external-secrets.io"
    }

    pub fn kind(self) -> &'static str {
        match self {
            EsoKind::ExternalSecret => "ExternalSecret",
            EsoKind::SecretStore => "SecretStore",
            EsoKind::ClusterSecretStore => "ClusterSecretStore",
            EsoKind::ClusterExternalSecret => "ClusterExternalSecret",
            EsoKind::PushSecret => "PushSecret",
        }
    }

    /// API versions to try, newest-served first. The first one that lists
    /// successfully is cached (see `list`).
    pub fn versions(self) -> &'static [&'static str] {
        match self {
            // Older installs serve v1beta1.
            EsoKind::ExternalSecret
            | EsoKind::SecretStore
            | EsoKind::ClusterSecretStore
            | EsoKind::ClusterExternalSecret => &["v1", "v1beta1"],
            EsoKind::PushSecret => &["v1alpha1"],
        }
    }

    /// The REST listing target for this kind.
    pub fn target(self) -> ListTarget {
        ListTarget {
            group: self.group(),
            kind: self.kind(),
            versions: self.versions(),
            plural: format!("{}s", self.kind().to_lowercase()),
        }
    }
}

/// The 17 generator CRD kinds (group `generators.external-secrets.io`).
pub const GENERATOR_KINDS: [&str; 17] = [
    "ACRAccessToken",
    "CloudsmithAccessToken",
    "ClusterGenerator",
    "ECRAuthorizationToken",
    "Fake",
    "GCRAccessToken",
    "GeneratorState",
    "GithubAccessToken",
    "Grafana",
    "MFA",
    "Password",
    "QuayAccessToken",
    "SSHKey",
    "STSSessionToken",
    "UUID",
    "VaultDynamicSecret",
    "Webhook",
];

/// One listable kind: enough to build an [`ApiResource`] and list it.
#[derive(Clone, Debug)]
pub struct ListTarget {
    pub group: &'static str,
    pub kind: &'static str,
    pub versions: &'static [&'static str],
    /// ESO plurals are always `kind.to_lowercase() + "s"`.
    pub plural: String,
}

impl ListTarget {
    fn api_resource(&self, version: &str) -> ApiResource {
        let api_version = if self.group.is_empty() {
            version.to_string()
        } else {
            format!("{}/{}", self.group, version)
        };
        ApiResource {
            group: self.group.to_string(),
            version: version.to_string(),
            api_version,
            kind: self.kind.to_string(),
            plural: self.plural.clone(),
        }
    }
}

/// The list targets behind a view (None for the dashboard). `Generators`
/// expands to all 17 generator kinds; kinds that are not installed are
/// skipped by the caller.
pub fn list_targets(view: EsoView) -> Option<Vec<ListTarget>> {
    use EsoView::*;
    Some(match view {
        Dashboard => return None,
        ExternalSecrets => vec![EsoKind::ExternalSecret.target()],
        SecretStores => vec![
            EsoKind::SecretStore.target(),
            EsoKind::ClusterSecretStore.target(),
        ],
        ClusterExternalSecrets => vec![EsoKind::ClusterExternalSecret.target()],
        PushSecrets => vec![EsoKind::PushSecret.target()],
        Generators => GENERATOR_KINDS
            .iter()
            .map(|k| ListTarget {
                group: "generators.external-secrets.io",
                kind: k,
                versions: &["v1alpha1"],
                plural: format!("{}s", k.to_lowercase()),
            })
            .collect(),
    })
}

// ------------------------------------------------------------- fetching ---

/// List one kind across all namespaces. The served API version is resolved
/// once per kind (candidates tried in order, success cached) so steady-state
/// polling costs a single request.
pub async fn list_target(
    client: &Client,
    versions_cache: &crate::VersionCache,
    target: &ListTarget,
) -> Result<Vec<DynamicObject>> {
    let cached = versions_cache.get(target.group, target.kind);
    let mut versions: Vec<&'static str> = Vec::new();
    if let Some(v) = cached {
        versions.push(v);
    }
    for &v in target.versions {
        if !versions.contains(&v) {
            versions.push(v);
        }
    }

    let mut last_err: Option<anyhow::Error> = None;
    for version in versions {
        let res = target.api_resource(version);
        let api: Api<DynamicObject> = Api::all_with(client.clone(), &res);
        match api.list(&Default::default()).await {
            Ok(mut l) => {
                versions_cache.insert(target.group, target.kind, version);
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
                let e = anyhow::anyhow!(e);
                // A real error (RBAC, network) is not a missing CRD.
                if !is_not_found(&e) {
                    return Err(e);
                }
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no API version matched")))
}

/// List one core ESO kind (version-cached).
pub async fn list(
    client: &Client,
    versions_cache: &crate::VersionCache,
    kind: EsoKind,
) -> Result<Vec<DynamicObject>> {
    list_target(client, versions_cache, &kind.target()).await
}

/// Why the objects of a kind could not be listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListProblem {
    /// The cluster does not serve the kind.
    NotInstalled,
    NotAllowed,
    Failed(String),
}

impl From<&anyhow::Error> for ListProblem {
    fn from(err: &anyhow::Error) -> Self {
        let status = err.chain().find_map(|e| match e.downcast_ref() {
            Some(kube::Error::Api(status)) => Some(status.code),
            _ => None,
        });
        match status {
            Some(404) => Self::NotInstalled,
            Some(403) => Self::NotAllowed,
            _ => Self::Failed(format!("{err:#}")),
        }
    }
}

/// What to tell the user about kinds that could not be listed, or `None` when
/// that is only because they are not installed.
pub fn describe_problems(problems: &[(&str, ListProblem)]) -> Option<String> {
    let denied: Vec<&str> = problems
        .iter()
        .filter(|(_, problem)| *problem == ListProblem::NotAllowed)
        .map(|(kind, _)| *kind)
        .collect();
    let mut lines = Vec::new();
    if !denied.is_empty() {
        lines.push(format!(
            "Not allowed to list {} in all namespaces",
            denied.join(", ")
        ));
    }
    for (kind, problem) in problems {
        if let ListProblem::Failed(message) = problem {
            lines.push(format!("Could not list {kind}: {message}"));
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

// -------------------------------------------------------- time parsing ---

/// Current wall-clock time in milliseconds since the epoch.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Days since the Unix epoch from a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Parse an RFC 3339 timestamp (`status.refreshTime` etc.) to epoch millis.
/// Fractional seconds and a `Z`/`±HH:MM` offset are handled; anything else
/// is `None` (the caller treats it as "no refresh time").
fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let mo: i64 = s.get(5..7)?.parse().ok()?;
    let d: i64 = s.get(8..10)?.parse().ok()?;
    if !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    let h: i64 = s.get(11..13)?.parse().ok()?;
    let mi: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    let mut i = 19;
    let mut frac_ms: i64 = 0;
    if b.get(i) == Some(&b'.') {
        let mut digits = String::new();
        let mut j = i + 1;
        while let Some(c) = b.get(j).filter(|c| c.is_ascii_digit()) {
            // Finer than milliseconds is dropped.
            if digits.len() < 3 {
                digits.push(*c as char);
            }
            j += 1;
        }
        while digits.len() < 3 {
            digits.push('0');
        }
        frac_ms = digits.parse().unwrap_or(0);
        i = j;
    }
    let mut offset_s: i64 = 0;
    match b.get(i) {
        Some(b'Z') | Some(b'z') | None => {}
        Some(&c @ (b'+' | b'-')) => {
            let sign = if c == b'-' { -1 } else { 1 };
            let oh: i64 = s.get(i + 1..i + 3)?.parse().ok()?;
            let om: i64 = s
                .get(i + 4..i + 6)
                .map(|x| x.parse().unwrap_or(0))
                .unwrap_or(0);
            offset_s = sign * (oh * 3600 + om * 60);
        }
        Some(_) => return None,
    }
    let days = days_from_civil(y, mo, d);
    let secs = days * 86400 + h * 3600 + mi * 60 + sec - offset_s;
    Some(secs * 1000 + frac_ms)
}

/// Parse a Kubernetes duration (`spec.refreshInterval`) to milliseconds: one
/// or more numbers with a unit, such as `15s` or the `1h0m0s` the API server
/// writes. Units: ns, us/µs/μs, ms, s, m, h. Sign-aware; `"0"` is 0; anything
/// that does not parse is `None`.
pub fn parse_duration_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let (sign, mut rest) = match s.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, s.strip_prefix('+').unwrap_or(s)),
    };
    if rest == "0" {
        return Some(0);
    }
    if rest.is_empty() {
        return None;
    }
    let is_number = |c: char| c.is_ascii_digit() || c == '.';
    let mut total = 0.0;
    while !rest.is_empty() {
        let (number, tail) = rest.split_at(rest.find(|c| !is_number(c))?);
        let (unit, tail) = tail.split_at(tail.find(is_number).unwrap_or(tail.len()));
        let factor: f64 = match unit {
            "ns" => 1e-6,
            "us" | "µs" | "μs" => 1e-3,
            "ms" => 1.0,
            "s" => 1e3,
            "m" => 60e3,
            "h" => 3.6e6,
            _ => return None,
        };
        total += number.parse::<f64>().ok()? * factor;
        rest = tail;
    }
    Some((sign * total) as i64)
}

// ------------------------------------------------------- status helpers ---

/// The operator's own words about an object, for the details drawer. `object`
/// is a [`RowView::object`].
pub fn status_details(object: &Value) -> Vec<(&'static str, String)> {
    let (reason, message) = match object["kind"].as_str() {
        Some("ExternalSecret") => {
            let status = health::external_secret(object, now_ms());
            (status.reason, status.message)
        }
        Some("ClusterExternalSecret") => {
            let status = health::cluster_external_secret(object);
            (status.reason, status.message)
        }
        _ => {
            let status = health::readiness(object);
            (status.reason, status.message)
        }
    };
    [("Reason", reason), ("Message", message)]
        .into_iter()
        .filter(|(_, text)| !text.is_empty())
        .collect()
}

// ---------------------------------------------------------- table rows ---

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

/// Table columns after Namespace/Name for one list target.
pub fn columns_for_target(t: &ListTarget) -> &'static [&'static str] {
    match t.kind {
        "ExternalSecret" => &["Status", "Store", "Target Secret", "Age"],
        // One page lists both kinds.
        "SecretStore" | "ClusterSecretStore" => &["Kind", "Status", "Provider", "Age"],
        "ClusterExternalSecret" => &["Status", "Age"],
        "PushSecret" => &["Status", "Pushed", "Age"],
        // Generator kinds: the Kind column tells them apart.
        _ => &["Kind", "Status", "Age"],
    }
}

/// Build table rows for one list target's objects.
pub fn rows_for_target(t: &ListTarget, objs: &[DynamicObject]) -> Vec<RowView> {
    let now = now_ms();
    let mut rows: Vec<RowView> = objs
        .iter()
        .map(|obj| {
            let md = &obj.metadata;
            let mut cells = match t.kind {
                "ExternalSecret" => external_secret_cells(obj, now),
                "SecretStore" | "ClusterSecretStore" => vec![
                    cell(t.kind, "dim"),
                    health::readiness(&obj.data).health.cell(),
                    cell(provider_of(obj), "dim"),
                ],
                "ClusterExternalSecret" => {
                    vec![health::cluster_external_secret(&obj.data).health.cell()]
                }
                "PushSecret" => vec![
                    health::readiness(&obj.data).health.cell(),
                    cell(pushed_keys(obj), "dim"),
                ],
                _ => vec![cell(t.kind, "dim mono"), generator_status(obj)],
            };
            cells.push(cell(
                rows::format_age(md.creation_timestamp.as_ref().map(|t| t.0.as_second())),
                "dim",
            ));
            RowView {
                namespace: md.namespace.clone().unwrap_or_default(),
                name: md.name.clone().unwrap_or_default(),
                cells,
                object: whole_object(obj),
                ts: 0,
            }
        })
        .collect();
    rows.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    rows
}

fn external_secret_cells(obj: &DynamicObject, now_ms: i64) -> Vec<CellView> {
    let stores: Vec<String> = references::stores_of(obj)
        .iter()
        .map(ToString::to_string)
        .collect();
    let target = match references::target_of(obj) {
        (kind, name) if kind == "Secret" => name,
        (kind, name) => format!("{kind}/{name}"),
    };
    vec![
        health::external_secret(&obj.data, now_ms).health.cell(),
        cell(or_dash(stores.join(", ")), "dim"),
        cell(target, "dim mono"),
    ]
}

/// A store's provider type: the only key of `spec.provider`.
fn provider_of(store: &DynamicObject) -> String {
    let provider = store.data["spec"]["provider"].as_object();
    or_dash(
        provider
            .and_then(|p| p.keys().next())
            .cloned()
            .unwrap_or_default(),
    )
}

/// Number of keys a PushSecret wrote: `status.syncedPushSecrets` maps each
/// store to its remote keys.
fn pushed_keys(push_secret: &DynamicObject) -> String {
    match push_secret.data["status"]["syncedPushSecrets"].as_object() {
        Some(stores) => stores
            .values()
            .filter_map(Value::as_object)
            .map(|keys| keys.len())
            .sum::<usize>()
            .to_string(),
        None => or_dash(String::new()),
    }
}

/// Generators run on demand and have no status, except GeneratorState.
fn generator_status(generator: &DynamicObject) -> CellView {
    if generator.data["status"]["conditions"].is_array() {
        health::readiness(&generator.data).health.cell()
    } else {
        cell(or_dash(String::new()), "dim")
    }
}

/// The object as JSON for the details drawer. `DynamicObject::data` alone has
/// no `apiVersion`, `kind` or `metadata`.
fn whole_object(obj: &DynamicObject) -> Value {
    let mut obj = obj.clone();
    obj.metadata.managed_fields = None;
    serde_json::to_value(obj).unwrap_or_default()
}

fn or_dash(text: String) -> String {
    if text.is_empty() {
        "-".to_string()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn durations_are_read_as_the_api_server_writes_them() {
        for (text, expected) in [
            ("1h0m0s", Some(3_600_000)),
            ("2h30m0s", Some(9_000_000)),
            ("1m30.5s", Some(90_500)),
            ("15s", Some(15_000)),
            ("1.5h", Some(5_400_000)),
            ("250ms", Some(250)),
            ("1500us", Some(1)),
            ("0", Some(0)),
            ("0s", Some(0)),
            ("-1h0m0s", Some(-3_600_000)),
            ("", None),
            ("5", None),
            ("1h30", None),
            ("1d", None),
            ("h", None),
            ("soon", None),
        ] {
            assert_eq!(parse_duration_ms(text), expected, "{text:?}");
        }
    }

    #[test]
    fn timestamps_are_read_with_any_fraction_and_offset() {
        let expected = parse_rfc3339_ms("2026-12-23T08:00:00Z");
        assert_eq!(expected, Some(1_798_012_800_000));
        assert_eq!(parse_rfc3339_ms("2026-12-23T10:00:00+02:00"), expected);
        assert_eq!(
            parse_rfc3339_ms("2026-12-23T08:00:00.123456Z"),
            expected.map(|ms| ms + 123)
        );
        assert_eq!(parse_rfc3339_ms("yesterday"), None);
    }

    fn object(value: Value) -> DynamicObject {
        serde_json::from_value(value).unwrap()
    }

    fn cell_texts(row: &RowView) -> Vec<&str> {
        // The age, always last, depends on the clock.
        let shown = row.cells.len() - 1;
        row.cells[..shown].iter().map(|c| c.text.as_str()).collect()
    }

    fn rows_of(kind: EsoKind, value: Value) -> Vec<RowView> {
        rows_for_target(&kind.target(), &[object(value)])
    }

    #[test]
    fn external_secret_row_shows_status_store_and_default_target() {
        let rows = rows_of(
            EsoKind::ExternalSecret,
            json!({
                "metadata": {"name": "db", "namespace": "shop"},
                "spec": {
                    "secretStoreRef": {"name": "main"},
                    "dataFrom": [{"extract": {"key": "k"}, "sourceRef": {
                        "storeRef": {"kind": "ClusterSecretStore", "name": "shared"}
                    }}]
                }
            }),
        );
        assert_eq!(
            cell_texts(&rows[0]),
            [
                "Waiting for first sync",
                "SecretStore/main, ClusterSecretStore/shared",
                "db"
            ]
        );
    }

    #[test]
    fn external_secret_without_a_store_shows_a_dash() {
        let rows = rows_of(
            EsoKind::ExternalSecret,
            json!({
                "metadata": {"name": "token", "namespace": "shop"},
                "spec": {
                    "secretStoreRef": {},
                    "target": {"name": "settings", "manifest": {"apiVersion": "v1", "kind": "ConfigMap"}}
                }
            }),
        );
        assert_eq!(cell_texts(&rows[0])[1..], ["-", "ConfigMap/settings"]);
    }

    #[test]
    fn stores_page_lists_both_kinds_and_tells_them_apart() {
        let targets = list_targets(EsoView::SecretStores).unwrap();
        let kinds: Vec<&str> = targets.iter().map(|t| t.kind).collect();
        assert_eq!(kinds, ["SecretStore", "ClusterSecretStore"]);
        assert_eq!(
            columns_for_target(&targets[0]),
            columns_for_target(&targets[1])
        );

        let store = json!({
            "metadata": {"name": "vault"},
            "spec": {"provider": {"vault": {"server": "https://vault.example.com"}}},
            "status": {"conditions": [{"type": "Ready", "status": "True", "reason": "Valid"}]}
        });
        for target in &targets {
            let rows = rows_for_target(target, &[object(store.clone())]);
            assert_eq!(columns_for_target(target).len(), rows[0].cells.len());
            assert_eq!(cell_texts(&rows[0]), [target.kind, "Ready", "vault"]);
        }
    }

    // The sidebar and the page tabs tell pages apart by title.
    #[test]
    fn every_page_has_its_own_title() {
        let views = [
            EsoView::Dashboard,
            EsoView::ExternalSecrets,
            EsoView::SecretStores,
            EsoView::ClusterExternalSecrets,
            EsoView::PushSecrets,
            EsoView::Generators,
        ];
        let titles: std::collections::HashSet<&str> = views.iter().map(|v| v.title()).collect();
        assert_eq!(titles.len(), views.len());
    }

    #[test]
    fn every_listed_kind_leads_back_to_its_page() {
        for view in [
            EsoView::ExternalSecrets,
            EsoView::SecretStores,
            EsoView::ClusterExternalSecrets,
            EsoView::PushSecrets,
            EsoView::Generators,
        ] {
            for target in list_targets(view).unwrap() {
                assert_eq!(EsoView::of_kind(target.kind), view, "{}", target.kind);
            }
        }
        assert_eq!(EsoView::of_kind("ClusterPushSecret"), EsoView::Dashboard);
        assert!(has_page("external-secrets.io", "PushSecret"));
        assert!(!has_page("external-secrets.io", "ClusterPushSecret"));
        assert!(!has_page("example.com", "PushSecret"));
    }

    // Only GeneratorState has a status.
    #[test]
    fn generator_without_conditions_has_no_status() {
        let targets = list_targets(EsoView::Generators).unwrap();
        let uuid = targets.iter().find(|t| t.kind == "UUID").unwrap();
        let rows = rows_for_target(uuid, &[object(json!({"metadata": {"name": "id"}}))]);
        assert_eq!(cell_texts(&rows[0]), ["UUID", "-"]);
    }

    #[test]
    fn row_keeps_the_whole_object_without_managed_fields() {
        let rows = rows_of(
            EsoKind::ClusterExternalSecret,
            json!({
                "apiVersion": "external-secrets.io/v1",
                "kind": "ClusterExternalSecret",
                "metadata": {
                    "name": "registry",
                    "labels": {"team": "platform"},
                    "managedFields": [{"manager": "external-secrets"}]
                },
                "spec": {"externalSecretName": "registry"}
            }),
        );
        assert_eq!(
            rows[0].object,
            json!({
                "apiVersion": "external-secrets.io/v1",
                "kind": "ClusterExternalSecret",
                "metadata": {"name": "registry", "labels": {"team": "platform"}},
                "spec": {"externalSecretName": "registry"}
            })
        );
    }

    #[test]
    fn details_give_the_operators_reason_and_message() {
        let failing = json!({
            "kind": "ExternalSecret",
            "metadata": {"name": "db"},
            "status": {"conditions": [{
                "type": "Ready", "status": "False", "reason": "SecretSyncedError",
                "message": "could not get secret data from provider"
            }]}
        });
        assert_eq!(
            status_details(&failing),
            [
                ("Reason", "SecretSyncedError".to_string()),
                (
                    "Message",
                    "could not get secret data from provider".to_string()
                ),
            ]
        );
        let cluster_wide = json!({
            "kind": "ClusterExternalSecret",
            "status": {
                "conditions": [{"type": "Ready", "status": "False", "message": "one or more namespaces failed"}],
                "failedNamespaces": [{"namespace": "team-a"}]
            }
        });
        assert_eq!(
            status_details(&cluster_wide),
            [(
                "Message",
                "one or more namespaces failed: team-a".to_string()
            )]
        );
        assert!(status_details(&json!({"kind": "UUID"})).is_empty());
    }

    #[test]
    fn problems_name_the_kinds_and_leave_out_missing_ones() {
        let denied = |kind| (kind, ListProblem::NotAllowed);
        assert_eq!(describe_problems(&[]), None);
        assert_eq!(
            describe_problems(&[("PushSecret", ListProblem::NotInstalled)]),
            None
        );
        assert_eq!(
            describe_problems(&[
                denied("SecretStore"),
                ("PushSecret", ListProblem::NotInstalled),
                ("ExternalSecret", ListProblem::Failed("timed out".into())),
                denied("ClusterSecretStore"),
            ])
            .unwrap(),
            "Not allowed to list SecretStore, ClusterSecretStore in all namespaces\n\
             Could not list ExternalSecret: timed out"
        );
    }
}
