//! Helm release discovery. Helm 3+ does not have an API object: releases are
//! stored as Secrets labeled `owner=helm` (plus `name` and `status`) whose
//! `release` data key holds a gzip-compressed JSON document. This module
//! lists those secrets and decodes the release info the Helm Releases page
//! shows (read-only; uninstall would need the full helm client semantics).

use std::io::Read;

use anyhow::{Context, Result};
use futures::future::join_all;
use k8s_openapi::api::core::v1::Secret;
use kube::api::{Api, DynamicObject, ListParams, ObjectList};
use kube::core::GroupVersionKind;
use kube::discovery::Scope;
use kube::Client;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;

/// One decoded Helm release.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    /// Where its resources are, unless they name another namespace.
    pub namespace: String,
    /// Where Helm keeps its records. The Helm CLI always uses one namespace
    /// for both, but Flux can keep them apart.
    pub storage_namespace: String,
    pub name: String,
    pub revision: i64,
    /// Helm status: deployed / uninstalled / failed / pending-*.
    pub status: String,
    pub chart: String,
    pub chart_version: String,
    pub app_version: String,
    /// `info.last_deployed` as Helm wrote it, see [`when`].
    pub updated: String,
    /// `info.description` (the install/upgrade note helm records).
    pub description: String,
    /// Rendered Kubernetes YAML stored in the release record.
    pub manifest: String,
}

impl Release {
    /// Whether the Helm CLI can change this release. It takes one namespace. If
    /// the records are in another one than the resources, it would not find the
    /// release or change resources in the wrong namespace.
    pub fn can_change(&self) -> bool {
        self.namespace == self.storage_namespace
    }
}

/// One resource declared in a release manifest, annotated with its live status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseResource {
    pub api_version: String,
    pub kind: String,
    pub namespace: String,
    pub name: String,
    pub health: ResourceHealth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceHealth {
    Healthy,
    Failing,
    Missing,
    Unknown,
}

/// Fetch and decode every Helm release in the cluster (all namespaces),
/// sorted by namespace then name.
pub async fn fetch_releases(client: &Client) -> Result<Vec<Release>> {
    let api: Api<Secret> = Api::all(client.clone());
    let params = ListParams::default().labels("owner=helm");
    let list: ObjectList<Secret> = api
        .list(&params)
        .await
        .context("listing helm release secrets")?;

    let mut by_release: std::collections::BTreeMap<(String, String), Release> =
        std::collections::BTreeMap::new();
    for secret in &list.items {
        if let Some(rel) = decode_release(secret) {
            // Helm keeps every revision as its own secret (older ones are
            // "superseded"); show only the newest revision per release.
            by_release
                .entry((rel.storage_namespace.clone(), rel.name.clone()))
                .and_modify(|cur| {
                    if rel.revision > cur.revision {
                        *cur = rel.clone();
                    }
                })
                .or_insert(rel);
        }
    }
    let mut releases: Vec<Release> = by_release.into_values().collect();
    releases.sort_by(|a, b| {
        let key = |r: &Release| (r.namespace.clone(), r.name.clone());
        key(a).cmp(&key(b))
    });
    Ok(releases)
}

/// Resolve the resources declared in a Helm release manifest and compare each
/// with its live object. Discovery or RBAC failures are retained as Unknown
/// resource health rather than failing the whole drawer.
pub async fn fetch_release_resources(
    client: &Client,
    release: &Release,
) -> Result<Vec<ReleaseResource>> {
    let refs = manifest_resource_refs(&release.manifest, &release.namespace)?;
    let requests = refs.into_iter().map(|resource| {
        let client = client.clone();
        async move {
            let (group, version) = match resource.api_version.rsplit_once('/') {
                Some((group, version)) => (group, version),
                None => ("", resource.api_version.as_str()),
            };
            let gvk = GroupVersionKind::gvk(group, version, &resource.kind);
            let (api_resource, capabilities) =
                match kube::discovery::pinned_kind(&client, &gvk).await {
                    Ok(found) => found,
                    Err(_) => {
                        return ReleaseResource {
                            api_version: resource.api_version,
                            kind: resource.kind,
                            namespace: resource.namespace,
                            name: resource.name,
                            health: ResourceHealth::Unknown,
                        };
                    }
                };
            let namespace = if capabilities.scope == Scope::Namespaced {
                resource.namespace.clone()
            } else {
                String::new()
            };
            let api: Api<DynamicObject> = if capabilities.scope == Scope::Namespaced {
                Api::namespaced_with(client, &namespace, &api_resource)
            } else {
                Api::all_with(client, &api_resource)
            };
            let health = match api.get_opt(&resource.name).await {
                Ok(Some(object)) => {
                    if is_failing(&resource.kind, &object.data) {
                        ResourceHealth::Failing
                    } else {
                        ResourceHealth::Healthy
                    }
                }
                Ok(None) => ResourceHealth::Missing,
                Err(_) => ResourceHealth::Unknown,
            };
            ReleaseResource {
                api_version: resource.api_version,
                kind: resource.kind,
                namespace,
                name: resource.name,
                health,
            }
        }
    });
    Ok(join_all(requests).await)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ManifestResourceRef {
    api_version: String,
    kind: String,
    namespace: String,
    name: String,
}

fn manifest_resource_refs(
    manifest: &str,
    release_namespace: &str,
) -> Result<Vec<ManifestResourceRef>> {
    let mut resources = BTreeSet::new();
    for document in serde_yaml_ng::Deserializer::from_str(manifest) {
        let object = Value::deserialize(document).context("parsing Helm release manifest YAML")?;
        let Some(api_version) = object.get("apiVersion").and_then(Value::as_str) else {
            continue;
        };
        let Some(kind) = object.get("kind").and_then(Value::as_str) else {
            continue;
        };
        let Some(metadata) = object.get("metadata") else {
            continue;
        };
        let Some(name) = metadata.get("name").and_then(Value::as_str) else {
            continue;
        };
        let namespace = metadata
            .get("namespace")
            .and_then(Value::as_str)
            .unwrap_or(release_namespace);
        resources.insert(ManifestResourceRef {
            api_version: api_version.to_string(),
            kind: kind.to_string(),
            namespace: namespace.to_string(),
            name: name.to_string(),
        });
    }
    Ok(resources.into_iter().collect())
}

/// Conservative health heuristics for common workload kinds and Ready-style
/// conditions. Other resource types are considered healthy when they exist;
/// inaccessible resources are kept Unknown by the caller.
fn is_failing(kind: &str, object: &Value) -> bool {
    let status = object.get("status").unwrap_or(&Value::Null);
    let spec = object.get("spec").unwrap_or(&Value::Null);
    match kind {
        "Pod" => {
            matches!(
                status.get("phase").and_then(Value::as_str),
                Some("Failed" | "Pending")
            )
        }
        "Deployment" => {
            let desired = spec.get("replicas").and_then(Value::as_i64).unwrap_or(1);
            desired > 0
                && status
                    .get("availableReplicas")
                    .and_then(Value::as_i64)
                    .unwrap_or(0)
                    < desired
        }
        "StatefulSet" => {
            let desired = spec.get("replicas").and_then(Value::as_i64).unwrap_or(1);
            desired > 0
                && status
                    .get("readyReplicas")
                    .and_then(Value::as_i64)
                    .unwrap_or(0)
                    < desired
        }
        "DaemonSet" => {
            let desired = status
                .get("desiredNumberScheduled")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            desired > 0
                && status
                    .get("numberReady")
                    .and_then(Value::as_i64)
                    .unwrap_or(0)
                    < desired
        }
        "Job" => status.get("failed").and_then(Value::as_i64).unwrap_or(0) > 0,
        "PersistentVolumeClaim" => status
            .get("phase")
            .and_then(Value::as_str)
            .is_some_and(|phase| phase != "Bound"),
        _ => status
            .get("conditions")
            .and_then(Value::as_array)
            .is_some_and(|conditions| {
                conditions.iter().any(|condition| {
                    matches!(
                        condition.get("type").and_then(Value::as_str),
                        Some("Ready" | "Available" | "Healthy")
                    ) && condition.get("status").and_then(Value::as_str) == Some("False")
                })
            }),
    }
}

/// Decode one `owner=helm` secret; secrets without a decodable release
/// document (e.g. sh helm annotations) are skipped.
///
/// Storage format differs by helm major version: helm 3 puts the raw
/// gzip-compressed JSON directly in the secret, helm 4 base64-encodes the
/// gzip bytes first. Both are accepted.
fn decode_release(secret: &Secret) -> Option<Release> {
    let md = &secret.metadata;
    let raw = &secret.data.as_ref()?.get("release")?.0;
    let gz: Vec<u8>;
    let gz: &[u8] = if raw.starts_with(&[0x1f, 0x8b]) {
        raw
    } else {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        gz = std::str::from_utf8(raw)
            .ok()
            .and_then(|s| STANDARD.decode(s).ok())?;
        &gz
    };
    let mut decoder = flate2::read::GzDecoder::new(gz);
    let mut json = String::new();
    decoder
        .read_to_string(&mut json)
        .ok()
        .and_then(|_| serde_json::from_str::<Value>(&json).ok())
        .map(|doc| {
            let info = doc.get("info").unwrap_or(&Value::Null);
            let chart_md = doc
                .get("chart")
                .and_then(|c| c.get("metadata"))
                .unwrap_or(&Value::Null);
            let storage_namespace = md.namespace.clone().unwrap_or_default();
            let own = doc.get("namespace").and_then(Value::as_str);
            Release {
                namespace: own
                    .filter(|namespace| !namespace.is_empty())
                    .unwrap_or(&storage_namespace)
                    .to_string(),
                storage_namespace,
                name: doc
                    .get("name")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        md.labels
                            .as_ref()
                            .and_then(|l| l.get("name"))
                            .map(|s| s.as_str())
                    })
                    .unwrap_or_default()
                    .to_string(),
                // helm 3 carries a top-level `revision`; helm 4 moved it to
                // the secret's `version` label.
                revision: doc
                    .get("revision")
                    .and_then(Value::as_i64)
                    .or_else(|| {
                        md.labels
                            .as_ref()
                            .and_then(|l| l.get("version"))
                            .and_then(|s| s.parse().ok())
                    })
                    .unwrap_or(0),
                status: info
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_string(),
                chart: chart_md
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_string(),
                chart_version: chart_md
                    .get("version")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_string(),
                app_version: chart_md
                    .get("appVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_string(),
                updated: info
                    .get("last_deployed")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                description: info
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                manifest: doc
                    .get("manifest")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            }
        })
}

/// When Helm says that something happened, as in "3h ago". What is not a time
/// is returned as it is.
pub fn when(text: &str) -> String {
    match unix_time(text) {
        Some(time) => format!("{} ago", podscope_kube::rows::format_age(Some(time))),
        None => text.to_string(),
    }
}

/// Helm writes times like "2026-12-20T04:53:38.8582875+01:00", and some of its
/// versions like "2026-12-20 05:10:00.123456789 +0000 UTC".
fn unix_time(text: &str) -> Option<i64> {
    use k8s_openapi::jiff::Timestamp;
    let mut parts = text.split_whitespace();
    let first = parts.next()?;
    let time = match (parts.next(), parts.next()) {
        (Some(time), Some(offset)) => format!("{first}T{time}{offset}"),
        _ => first.to_string(),
    };
    Some(time.parse::<Timestamp>().ok()?.as_second())
}

/// CSS status-dot class for a Helm release status.
pub fn status_dot(status: &str) -> &'static str {
    match status {
        "deployed" => "ok",
        s if s.starts_with("failed") || s.starts_with("pending-install rollback") => "error",
        s if s.starts_with("pending") || s == "uninstalling" => "warning",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ways_to_write_a_time_are_read() {
        let time = unix_time("2026-12-20T05:10:00+01:00").unwrap();
        assert_eq!(unix_time("2026-12-20T04:10:00.8582875Z"), Some(time));
        assert_eq!(
            unix_time("2026-12-20 04:10:00.123456789 +0000 UTC"),
            Some(time)
        );
        assert_eq!(
            unix_time("2026-12-20 05:10:00.1 +0100 CET m=+0.1"),
            Some(time)
        );
        assert!(when("2026-12-20T05:10:00+01:00").ends_with(" ago"));
        assert_eq!(when("some day"), "some day");
        assert_eq!(when(""), "");
    }

    // Flux can store a release in another namespace than it installs it to.
    #[test]
    fn a_release_knows_both_of_its_namespaces() {
        let release = |document: &str| {
            use std::io::Write;
            let mut data = flate2::write::GzEncoder::new(Vec::new(), Default::default());
            data.write_all(document.as_bytes()).unwrap();
            let data = k8s_openapi::ByteString(data.finish().unwrap());
            decode_release(&Secret {
                metadata: kube::api::ObjectMeta {
                    namespace: Some("flux-system".into()),
                    ..Default::default()
                },
                data: Some([("release".to_string(), data)].into()),
                ..Default::default()
            })
            .unwrap()
        };
        let apart = release(r#"{"name": "web", "namespace": "shop"}"#);
        assert_eq!(apart.namespace, "shop");
        assert_eq!(apart.storage_namespace, "flux-system");
        assert!(!apart.can_change());
        let same = release(r#"{"name": "web", "namespace": "flux-system"}"#);
        assert!(same.can_change());
        assert!(release(r#"{"name": "web"}"#).can_change());
    }

    #[test]
    fn manifest_resources_use_release_namespace_and_dedupe() {
        let manifest = r#"
apiVersion: v1
kind: Service
metadata:
  name: web
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
  namespace: custom
---
apiVersion: v1
kind: Service
metadata:
  name: web
"#;
        let resources = manifest_resource_refs(manifest, "release-ns").unwrap();
        assert_eq!(resources.len(), 2);
        assert!(resources
            .iter()
            .any(|r| { r.kind == "Service" && r.name == "web" && r.namespace == "release-ns" }));
        assert!(resources
            .iter()
            .any(|r| { r.kind == "Deployment" && r.name == "web" && r.namespace == "custom" }));
    }

    #[test]
    fn release_resources_report_common_unhealthy_states() {
        assert!(is_failing(
            "Pod",
            &serde_json::json!({"status":{"phase":"Failed"}})
        ));
        assert!(is_failing(
            "Deployment",
            &serde_json::json!({"spec":{"replicas":2},"status":{"availableReplicas":1}})
        ));
        assert!(is_failing(
            "Widget",
            &serde_json::json!({"status":{"conditions":[{"type":"Ready","status":"False"}]}})
        ));
        assert!(!is_failing(
            "Deployment",
            &serde_json::json!({"spec":{"replicas":0},"status":{}})
        ));
    }
}
