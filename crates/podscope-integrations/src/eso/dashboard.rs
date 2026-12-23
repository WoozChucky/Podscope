//! The figures and lists of the External Secrets dashboard.
//!
//! Secrets themselves are never requested: which ones the operator manages
//! follows from the ExternalSecrets, and which are used from the pods.
//!
//! References:
//! - <https://external-secrets.io/latest/api/externalsecret/>
//! - <https://external-secrets.io/latest/introduction/faq/>
//! - <https://github.com/external-secrets/external-secrets/tree/main/pkg/controllers>

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};

use k8s_openapi::api::core::v1::{Event, Pod};
use kube::api::DynamicObject;
use kube::{Api, Client};

use super::health::{self, Readiness, SecretHealth, REFRESH_TOLERANCE_MS};
use super::references::{managed_secret, secrets_used_by, stores_of, StoreRef};
use super::{describe_problems, now_ms, provider_of, EsoKind, EsoView, ListProblem};
use crate::rows::CellView;
use podscope_kube::cluster_issues::last_seen;

pub type Listed<T> = Result<T, ListProblem>;

/// What the dashboard page has to show.
#[derive(Clone, Debug, PartialEq)]
pub enum Snapshot {
    NotInstalled,
    NotAllowed,
    /// Nothing could be listed, for a reason other than permissions.
    Unreachable(String),
    /// Installed, with no objects yet.
    Empty,
    Figures(Dashboard),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Dashboard {
    pub figures: Vec<Figure>,
    /// Kinds the figures leave out because they could not be listed.
    pub incomplete: Option<String>,
    /// Most serious first.
    pub attention: Vec<Attention>,
    /// Fails only when neither kind of store could be listed.
    pub stores: Listed<Vec<StoreRow>>,
    /// Unused ones first.
    pub managed_secrets: Listed<Vec<ManagedSecret>>,
    /// Why it is unknown which managed Secrets are used.
    pub pods_problem: Option<String>,
    /// Newest first, or why there are no events to show.
    pub activity: Result<Vec<Activity>, String>,
}

/// The objects of one kind, counted by health.
#[derive(Clone, Debug, PartialEq)]
pub struct Figure {
    pub title: &'static str,
    pub view: EsoView,
    pub counts: Listed<Counts>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Counts {
    pub total: usize,
    /// Most serious first, without zeros.
    pub by_health: Vec<(&'static str, usize)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attention {
    pub status: CellView,
    pub kind: &'static str,
    /// Empty for cluster-scoped objects.
    pub namespace: String,
    pub name: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoreRow {
    pub store: StoreRef,
    pub provider: String,
    pub status: CellView,
    /// Number of ExternalSecrets that read from it, if they could be listed.
    pub used_by: Option<usize>,
}

/// A Kubernetes Secret the operator writes.
#[derive(Clone, Debug, PartialEq)]
pub struct ManagedSecret {
    pub namespace: String,
    pub name: String,
    /// More than one when they merge into the same Secret.
    pub external_secrets: Vec<String>,
    /// Whether a pod refers to it, if the pods could be listed.
    pub used: Option<bool>,
}

/// The events with one reason about one object.
#[derive(Clone, Debug, PartialEq)]
pub struct Activity {
    pub kind: String,
    pub namespace: String,
    pub name: String,
    pub reason: String,
    pub warning: bool,
    pub count: i32,
    /// From the latest event.
    pub message: String,
    pub last_seen: Option<i64>,
}

/// The listed objects the dashboard is made of.
pub struct Objects {
    pub external_secrets: Listed<Vec<DynamicObject>>,
    pub secret_stores: Listed<Vec<DynamicObject>>,
    pub cluster_secret_stores: Listed<Vec<DynamicObject>>,
    pub cluster_external_secrets: Listed<Vec<DynamicObject>>,
}

/// List everything and work out what the dashboard shows.
pub async fn snapshot(client: &Client, versions: &crate::VersionCache) -> Snapshot {
    let list = |kind| async move {
        super::list(client, versions, kind)
            .await
            .map_err(|err| ListProblem::from(&err))
    };
    let (external_secrets, secret_stores, cluster_secret_stores, cluster_external_secrets) = futures::join!(
        list(EsoKind::ExternalSecret),
        list(EsoKind::SecretStore),
        list(EsoKind::ClusterSecretStore),
        list(EsoKind::ClusterExternalSecret),
    );
    let objects = Objects {
        external_secrets,
        secret_stores,
        cluster_secret_stores,
        cluster_external_secrets,
    };
    if let Some(state) = objects.without_figures() {
        return state;
    }

    let pods: Api<Pod> = Api::all(client.clone());
    let events: Api<Event> = Api::all(client.clone());
    let params = Default::default();
    let (pods, events) = futures::join!(pods.list(&params), events.list(&params));
    let problem = |err: kube::Error| ListProblem::from(&err.into());
    Snapshot::Figures(Dashboard::new(
        &objects,
        pods.map(|list| list.items).map_err(problem),
        events.map(|list| list.items).map_err(problem),
        now_ms(),
    ))
}

impl Objects {
    fn kinds(&self) -> [(&'static str, &Listed<Vec<DynamicObject>>); 4] {
        [
            (EsoKind::ExternalSecret.kind(), &self.external_secrets),
            (EsoKind::SecretStore.kind(), &self.secret_stores),
            (
                EsoKind::ClusterSecretStore.kind(),
                &self.cluster_secret_stores,
            ),
            (
                EsoKind::ClusterExternalSecret.kind(),
                &self.cluster_external_secrets,
            ),
        ]
    }

    fn problems(&self) -> Vec<(&'static str, ListProblem)> {
        self.kinds()
            .into_iter()
            .filter_map(|(kind, listed)| Some((kind, listed.as_ref().err()?.clone())))
            .collect()
    }

    /// The state to show instead of figures, if there are none.
    fn without_figures(&self) -> Option<Snapshot> {
        let listed: Vec<_> = self
            .kinds()
            .into_iter()
            .filter_map(|(_, listed)| listed.as_ref().ok())
            .collect();
        if listed.iter().any(|objects| !objects.is_empty()) {
            return None;
        }
        let problems = self.problems();
        let Some(description) = describe_problems(&problems) else {
            return Some(if listed.is_empty() {
                Snapshot::NotInstalled
            } else {
                Snapshot::Empty
            });
        };
        if !listed.is_empty() {
            // Some kinds are empty, others may not be.
            return None;
        }
        let failed = problems
            .iter()
            .any(|(_, problem)| matches!(problem, ListProblem::Failed(_)));
        Some(if failed {
            Snapshot::Unreachable(description)
        } else {
            Snapshot::NotAllowed
        })
    }

    fn stores(&self) -> impl Iterator<Item = Store<'_>> {
        [
            (EsoKind::SecretStore, &self.secret_stores),
            (EsoKind::ClusterSecretStore, &self.cluster_secret_stores),
        ]
        .into_iter()
        .flat_map(|(kind, listed)| {
            listed.iter().flatten().map(move |object| Store {
                reference: StoreRef {
                    kind: kind.kind(),
                    namespace: object.metadata.namespace.clone().unwrap_or_default(),
                    name: object.metadata.name.clone().unwrap_or_default(),
                },
                object,
                status: health::readiness(&object.data),
            })
        })
    }

    /// Why a store cannot serve the ExternalSecrets that refer to it, if known.
    fn store_problem(
        &self,
        reference: &StoreRef,
        stores: &HashMap<&StoreRef, Readiness>,
    ) -> Option<String> {
        let listed = if reference.kind == EsoKind::ClusterSecretStore.kind() {
            &self.cluster_secret_stores
        } else {
            &self.secret_stores
        };
        match stores.get(reference) {
            Some(Readiness::NotReady) => Some(format!("{reference} is not ready")),
            None if listed.is_ok() => Some(format!("{reference} does not exist")),
            _ => None,
        }
    }
}

struct Store<'a> {
    reference: StoreRef,
    object: &'a DynamicObject,
    status: health::Status<Readiness>,
}

impl Dashboard {
    pub fn new(
        objects: &Objects,
        pods: Listed<Vec<Pod>>,
        events: Listed<Vec<Event>>,
        now_ms: i64,
    ) -> Self {
        let mut stores: Vec<Store> = objects.stores().collect();
        stores.sort_by(|a, b| identity(&a.reference).cmp(&identity(&b.reference)));
        let store_uses = objects.external_secrets.as_ref().ok().map(|secrets| {
            let mut uses: HashMap<StoreRef, usize> = HashMap::new();
            for store in secrets.iter().flat_map(stores_of) {
                *uses.entry(store).or_default() += 1;
            }
            uses
        });
        let used_by = |store: &StoreRef| {
            let uses = store_uses.as_ref()?;
            Some(uses.get(store).copied().unwrap_or_default())
        };

        Self {
            figures: figures(objects, now_ms),
            incomplete: describe_problems(&objects.problems()),
            attention: attention(objects, &stores, used_by, now_ms),
            stores: match (&objects.secret_stores, &objects.cluster_secret_stores) {
                (Err(problem), Err(_)) => Err(problem.clone()),
                _ => Ok(stores
                    .iter()
                    .map(|store| StoreRow {
                        store: store.reference.clone(),
                        provider: provider_of(store.object),
                        status: store.status.health.cell(),
                        used_by: used_by(&store.reference),
                    })
                    .collect()),
            },
            managed_secrets: match &objects.external_secrets {
                Ok(secrets) => Ok(managed_secrets(secrets, pods.as_deref().ok(), now_ms)),
                Err(problem) => Err(problem.clone()),
            },
            pods_problem: pods
                .err()
                .and_then(|problem| describe_problems(&[("pods", problem)])),
            activity: events.map(activity).map_err(|problem| {
                describe_problems(&[("events", problem)])
                    .unwrap_or_else(|| "The cluster has no events API".to_string())
            }),
        }
    }
}

fn identity(store: &StoreRef) -> (&str, &str, &str) {
    (store.kind, &store.namespace, &store.name)
}

fn figures(objects: &Objects, now_ms: i64) -> Vec<Figure> {
    let readiness_counts = |judge: fn(&serde_json::Value) -> health::Status<Readiness>| {
        move |objects: &Vec<DynamicObject>| {
            count(
                objects.iter().map(|o| judge(&o.data).health),
                &Readiness::ALL.map(|health| (health, health.label())),
            )
        }
    };
    let secret_counts = |objects: &Vec<DynamicObject>| {
        count(
            objects
                .iter()
                .map(|o| health::external_secret(&o.data, now_ms).health),
            &SecretHealth::ALL.map(|health| (health, health.label())),
        )
    };
    let figure = |title, view, counts: Result<Counts, &ListProblem>| Figure {
        title,
        view,
        counts: counts.map_err(Clone::clone),
    };
    vec![
        figure(
            "External Secrets",
            EsoView::ExternalSecrets,
            objects.external_secrets.as_ref().map(secret_counts),
        ),
        figure(
            "Secret Stores",
            EsoView::SecretStores,
            objects
                .secret_stores
                .as_ref()
                .map(readiness_counts(health::readiness)),
        ),
        figure(
            "Cluster Secret Stores",
            EsoView::SecretStores,
            objects
                .cluster_secret_stores
                .as_ref()
                .map(readiness_counts(health::readiness)),
        ),
        figure(
            "Cluster External Secrets",
            EsoView::ClusterExternalSecrets,
            objects
                .cluster_external_secrets
                .as_ref()
                .map(readiness_counts(health::cluster_external_secret)),
        ),
    ]
}

/// `labels` gives the order of the result.
fn count<H: Copy + PartialEq>(
    found: impl Iterator<Item = H>,
    labels: &[(H, &'static str)],
) -> Counts {
    let found: Vec<H> = found.collect();
    Counts {
        total: found.len(),
        by_health: labels
            .iter()
            .map(|(health, label)| (*label, found.iter().filter(|h| *h == health).count()))
            .filter(|(_, count)| *count > 0)
            .collect(),
    }
}

/// Order of the attention list. A broken store comes first because the
/// secrets that need it fail until it is repaired.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Severity {
    BrokenStore,
    Failing,
    /// Missing or deleted: pods that need the Secret cannot use it.
    NoSecret,
    Overdue,
    /// The operator does not say, or ignores the object.
    Unconfirmed,
}

fn attention(
    objects: &Objects,
    stores: &[Store],
    used_by: impl Fn(&StoreRef) -> Option<usize>,
    now_ms: i64,
) -> Vec<Attention> {
    // Severity, then the number of ExternalSecrets affected.
    let mut found: Vec<(Severity, usize, Attention)> = Vec::new();

    for store in stores {
        let severity = match store.status.health {
            Readiness::NotReady => Severity::BrokenStore,
            Readiness::Unknown if is_unconfirmed(store.object, &store.status, now_ms) => {
                Severity::Unconfirmed
            }
            _ => continue,
        };
        let users = used_by(&store.reference).unwrap_or_default();
        let users_text = match users {
            0 => None,
            1 => Some("Used by 1 external secret".to_string()),
            n => Some(format!("Used by {n} external secrets")),
        };
        let message = sentences([Some(message_of(&store.status)), users_text]);
        found.push((
            severity,
            users,
            Attention {
                status: store.status.health.cell(),
                kind: store.reference.kind,
                namespace: store.reference.namespace.clone(),
                name: store.reference.name.clone(),
                message,
            },
        ));
    }

    let store_health: HashMap<&StoreRef, Readiness> = stores
        .iter()
        .map(|store| (&store.reference, store.status.health))
        .collect();
    for object in objects.external_secrets.iter().flatten() {
        let status = health::external_secret(&object.data, now_ms);
        let severity = match status.health {
            SecretHealth::Failing => Severity::Failing,
            SecretHealth::Missing | SecretHealth::Deleted => Severity::NoSecret,
            SecretHealth::Overdue => Severity::Overdue,
            SecretHealth::Waiting if is_past_grace(object, now_ms) => Severity::Unconfirmed,
            SecretHealth::Waiting | SecretHealth::Healthy => continue,
        };
        // The operator's message does not say which store failed.
        let cause = (severity == Severity::Failing)
            .then(|| {
                stores_of(object)
                    .iter()
                    .find_map(|store| objects.store_problem(store, &store_health))
            })
            .flatten();
        found.push((
            severity,
            0,
            Attention {
                status: status.health.cell(),
                kind: EsoKind::ExternalSecret.kind(),
                namespace: object.metadata.namespace.clone().unwrap_or_default(),
                name: object.metadata.name.clone().unwrap_or_default(),
                message: sentences([Some(status.message), cause]),
            },
        ));
    }

    for object in objects.cluster_external_secrets.iter().flatten() {
        let status = health::cluster_external_secret(&object.data);
        let severity = match status.health {
            Readiness::NotReady => Severity::Failing,
            Readiness::Unknown if is_unconfirmed(object, &status, now_ms) => Severity::Unconfirmed,
            _ => continue,
        };
        found.push((
            severity,
            0,
            Attention {
                status: status.health.cell(),
                kind: EsoKind::ClusterExternalSecret.kind(),
                namespace: String::new(),
                name: object.metadata.name.clone().unwrap_or_default(),
                message: message_of(&status),
            },
        ));
    }

    found.sort_by(|(a_severity, a_users, a), (b_severity, b_users, b)| {
        (a_severity, Reverse(a_users), a.kind, &a.namespace, &a.name).cmp(&(
            b_severity,
            Reverse(b_users),
            b.kind,
            &b.namespace,
            &b.name,
        ))
    });
    found.into_iter().map(|(_, _, row)| row).collect()
}

/// An unknown health is worth showing when the operator says so itself, or
/// has had time to say something.
fn is_unconfirmed(object: &DynamicObject, status: &health::Status<Readiness>, now_ms: i64) -> bool {
    !status.reason.is_empty() || is_past_grace(object, now_ms)
}

/// Whether the operator has had time to handle a new object.
fn is_past_grace(object: &DynamicObject, now_ms: i64) -> bool {
    let created = object.metadata.creation_timestamp.as_ref();
    created.is_none_or(|t| now_ms - t.0.as_millisecond() > REFRESH_TOLERANCE_MS)
}

fn message_of(status: &health::Status<Readiness>) -> String {
    match (status.message.as_str(), status.reason.as_str()) {
        ("", "") => "The operator has not reported a status".to_string(),
        ("", reason) => reason.to_string(),
        (message, _) => message.to_string(),
    }
}

fn sentences<const N: usize>(parts: [Option<String>; N]) -> String {
    let parts: Vec<String> = parts
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    parts.join(". ")
}

/// The Secrets that exist because of `external_secrets`, as far as their
/// status tells. `pods` is `None` when they could not be listed.
fn managed_secrets(
    external_secrets: &[DynamicObject],
    pods: Option<&[Pod]>,
    now_ms: i64,
) -> Vec<ManagedSecret> {
    let used: Option<HashSet<(&str, String)>> = pods.map(|pods| {
        pods.iter()
            .flat_map(|pod| {
                let namespace = pod.metadata.namespace.as_deref().unwrap_or_default();
                secrets_used_by(pod)
                    .into_iter()
                    .map(move |name| (namespace, name))
            })
            .collect()
    });

    let mut written_by: BTreeMap<(&str, String), Vec<String>> = BTreeMap::new();
    for object in external_secrets {
        let exists = match health::external_secret(&object.data, now_ms).health {
            SecretHealth::Healthy | SecretHealth::Overdue => true,
            // Only an earlier successful sync sets the refresh time.
            SecretHealth::Failing => object.data["status"]["refreshTime"].is_string(),
            SecretHealth::Waiting | SecretHealth::Missing | SecretHealth::Deleted => false,
        };
        let Some(name) = managed_secret(object).filter(|_| exists) else {
            continue;
        };
        let namespace = object.metadata.namespace.as_deref().unwrap_or_default();
        written_by
            .entry((namespace, name))
            .or_default()
            .push(object.metadata.name.clone().unwrap_or_default());
    }

    let mut secrets: Vec<ManagedSecret> = written_by
        .into_iter()
        .map(|(key, mut external_secrets)| {
            external_secrets.sort();
            ManagedSecret {
                used: used.as_ref().map(|used| used.contains(&key)),
                namespace: key.0.to_string(),
                name: key.1,
                external_secrets,
            }
        })
        .collect();
    // Stable, so each half stays sorted by namespace and name.
    secrets.sort_by_key(|secret| secret.used);
    secrets
}

/// The operator's events, one entry per object and reason, newest first.
fn activity(mut events: Vec<Event>) -> Vec<Activity> {
    events.retain(is_about_the_operators_objects);
    // Newest first, so that the first of a group has the latest message.
    events.sort_by_key(|event| Reverse(last_seen(event)));

    let mut groups: Vec<Activity> = Vec::new();
    let mut index: HashMap<[String; 4], usize> = HashMap::new();
    for event in events {
        let last_seen = last_seen(&event);
        let count = times_seen(&event);
        let kind = event.involved_object.kind.unwrap_or_default();
        let namespace = event.involved_object.namespace.unwrap_or_default();
        let name = event.involved_object.name.unwrap_or_default();
        let reason = event.reason.unwrap_or_default();
        let key = [
            kind.clone(),
            namespace.clone(),
            name.clone(),
            reason.clone(),
        ];
        if let Some(&position) = index.get(&key) {
            groups[position].count += count;
            continue;
        }
        index.insert(key, groups.len());
        groups.push(Activity {
            kind,
            namespace,
            name,
            reason,
            warning: event.type_.as_deref() == Some("Warning"),
            count,
            message: event.message.unwrap_or_default(),
            last_seen,
        });
    }
    groups
}

/// By object and not by reporter: the operator's controllers report under
/// different names.
fn is_about_the_operators_objects(event: &Event) -> bool {
    let api_version = event.involved_object.api_version.as_deref();
    let group = api_version.and_then(|v| v.split_once('/')).map(|(g, _)| g);
    matches!(
        group,
        Some("external-secrets.io" | "generators.external-secrets.io")
    )
}

fn times_seen(event: &Event) -> i32 {
    let in_series = event.series.as_ref().and_then(|series| series.count);
    in_series.or(event.count).unwrap_or(1).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const NOW: &str = "2026-12-23T12:00:00Z";
    const RECENT: &str = "2026-12-23T11:58:00Z";
    const OLD: &str = "2026-12-23T08:00:00Z";

    fn object(value: Value) -> DynamicObject {
        serde_json::from_value(value).unwrap()
    }

    fn condition(status: &str, reason: &str, message: &str) -> Value {
        json!([{"type": "Ready", "status": status, "reason": reason, "message": message,
                "lastTransitionTime": OLD}])
    }

    fn external_secret(name: &str, store: Value, status: Value) -> DynamicObject {
        object(json!({
            "apiVersion": "external-secrets.io/v1",
            "kind": "ExternalSecret",
            "metadata": {"name": name, "namespace": "shop", "creationTimestamp": OLD},
            "spec": {
                "refreshInterval": "1h0m0s",
                "secretStoreRef": store,
                "target": {"creationPolicy": "Owner", "deletionPolicy": "Retain"},
                "data": [{"secretKey": "password", "remoteRef": {"key": name}}]
            },
            "status": status
        }))
    }

    fn synced(name: &str, store: Value) -> DynamicObject {
        let conditions = condition("True", "SecretSynced", "secret synced");
        external_secret(
            name,
            store,
            json!({"conditions": conditions, "refreshTime": RECENT}),
        )
    }

    fn failing(name: &str, store: Value) -> DynamicObject {
        let message = "could not get secret data from provider";
        let conditions = condition("False", "SecretSyncedError", message);
        external_secret(name, store, json!({ "conditions": conditions }))
    }

    fn with_reason(name: &str, reason: &str) -> DynamicObject {
        let conditions = condition("True", reason, "policy");
        external_secret(
            name,
            json!({}),
            json!({"conditions": conditions, "refreshTime": RECENT}),
        )
    }

    fn store(kind: &str, name: &str, conditions: Value) -> DynamicObject {
        let mut value = json!({
            "apiVersion": "external-secrets.io/v1",
            "kind": kind,
            "metadata": {"name": name, "creationTimestamp": OLD},
            "spec": {"provider": {"vault": {"server": "https://vault.example.com"}}},
            "status": {"conditions": conditions}
        });
        if kind == "SecretStore" {
            value["metadata"]["namespace"] = json!("shop");
        }
        object(value)
    }

    fn valid() -> Value {
        condition("True", "Valid", "store validated")
    }

    fn broken() -> Value {
        condition("False", "InvalidProviderConfig", "unable to create client")
    }

    fn store_ref(kind: &str, name: &str) -> Value {
        json!({"kind": kind, "name": name})
    }

    fn pod_using(secret: &str, namespace: &str) -> Pod {
        serde_json::from_value(json!({
            "metadata": {"name": "api", "namespace": namespace},
            "spec": {"containers": [{"name": "main", "envFrom": [{"secretRef": {"name": secret}}]}]}
        }))
        .unwrap()
    }

    fn event(kind: &str, name: &str, reason: &str, last: &str, count: i32) -> Event {
        serde_json::from_value(json!({
            "metadata": {"name": format!("{name}.{last}"), "namespace": "shop"},
            "type": if reason == "UpdateFailed" { "Warning" } else { "Normal" },
            "reason": reason,
            "message": format!("{reason} at {last}"),
            "count": count,
            "firstTimestamp": OLD,
            "lastTimestamp": last,
            "source": {"component": "external-secrets"},
            "involvedObject": {
                "apiVersion": "external-secrets.io/v1", "kind": kind,
                "name": name, "namespace": "shop"
            }
        }))
        .unwrap()
    }

    fn nothing() -> Objects {
        Objects {
            external_secrets: Ok(vec![]),
            secret_stores: Ok(vec![]),
            cluster_secret_stores: Ok(vec![]),
            cluster_external_secrets: Ok(vec![]),
        }
    }

    fn dashboard(objects: &Objects) -> Dashboard {
        dashboard_with(objects, Ok(vec![]), Ok(vec![]))
    }

    fn dashboard_with(
        objects: &Objects,
        pods: Listed<Vec<Pod>>,
        events: Listed<Vec<Event>>,
    ) -> Dashboard {
        let now = super::super::parse_rfc3339_ms(NOW).unwrap();
        Dashboard::new(objects, pods, events, now)
    }

    fn attention_names(dashboard: &Dashboard) -> Vec<&str> {
        dashboard
            .attention
            .iter()
            .map(|a| a.name.as_str())
            .collect()
    }

    #[test]
    fn objects_are_counted_by_health() {
        let late = external_secret(
            "late",
            json!({}),
            json!({"conditions": condition("True", "SecretSynced", ""), "refreshTime": OLD}),
        );
        let objects = Objects {
            external_secrets: Ok(vec![
                synced("a", json!({})),
                synced("b", json!({})),
                failing("c", json!({})),
                late,
            ]),
            secret_stores: Ok(vec![store("SecretStore", "x", valid())]),
            cluster_secret_stores: Err(ListProblem::NotAllowed),
            ..nothing()
        };
        let dashboard = dashboard(&objects);
        let count = |total, by_health: &[(&'static str, usize)]| {
            Ok(Counts {
                total,
                by_health: by_health.to_vec(),
            })
        };
        let figures: Vec<_> = dashboard
            .figures
            .iter()
            .map(|f| (f.view, f.counts.clone()))
            .collect();
        assert_eq!(
            figures,
            [
                (
                    EsoView::ExternalSecrets,
                    count(4, &[("Failing", 1), ("Overdue", 1), ("Healthy", 2)])
                ),
                (EsoView::SecretStores, count(1, &[("Ready", 1)])),
                (EsoView::SecretStores, Err(ListProblem::NotAllowed)),
                (EsoView::ClusterExternalSecrets, count(0, &[])),
            ]
        );
        assert!(dashboard
            .incomplete
            .unwrap()
            .contains("Not allowed to list ClusterSecretStore"));
    }

    #[test]
    fn broken_store_comes_before_the_secrets_it_breaks() {
        let objects = Objects {
            external_secrets: Ok(vec![
                synced("fine", store_ref("SecretStore", "ok")),
                failing("a-secret", store_ref("SecretStore", "z-store")),
                with_reason("gone", "SecretDeleted"),
            ]),
            secret_stores: Ok(vec![
                store("SecretStore", "ok", valid()),
                store("SecretStore", "z-store", broken()),
            ]),
            cluster_external_secrets: Ok(vec![object(json!({
                "metadata": {"name": "registry", "creationTimestamp": OLD},
                "status": {
                    "conditions": [{"type": "Ready", "status": "False",
                                    "message": "one or more namespaces failed"}],
                    "failedNamespaces": [{"namespace": "team-a", "reason": "no quota"}]
                }
            }))]),
            ..nothing()
        };
        let dashboard = dashboard(&objects);
        assert_eq!(
            attention_names(&dashboard),
            ["z-store", "registry", "a-secret", "gone"]
        );
        let [store, registry, secret, _] = &dashboard.attention[..] else {
            unreachable!()
        };
        assert_eq!(
            store.message,
            "unable to create client. Used by 1 external secret"
        );
        assert!(registry.message.contains("team-a (no quota)"));
        assert_eq!(
            secret.message,
            "could not get secret data from provider. SecretStore/z-store is not ready"
        );
    }

    #[test]
    fn broken_store_with_more_users_comes_first() {
        let objects = Objects {
            external_secrets: Ok(vec![failing("s", store_ref("ClusterSecretStore", "z"))]),
            secret_stores: Ok(vec![store("SecretStore", "a", broken())]),
            cluster_secret_stores: Ok(vec![store("ClusterSecretStore", "z", broken())]),
            ..nothing()
        };
        assert_eq!(attention_names(&dashboard(&objects)), ["z", "a", "s"]);
    }

    #[test]
    fn store_that_does_not_exist_is_named_only_when_that_is_known() {
        let secret = || Ok(vec![failing("s", store_ref("ClusterSecretStore", "typo"))]);
        let known = Objects {
            external_secrets: secret(),
            ..nothing()
        };
        assert!(dashboard(&known).attention[0]
            .message
            .ends_with("ClusterSecretStore/typo does not exist"));

        let unknown = Objects {
            external_secrets: secret(),
            cluster_secret_stores: Err(ListProblem::NotAllowed),
            ..nothing()
        };
        assert_eq!(
            dashboard(&unknown).attention[0].message,
            "could not get secret data from provider"
        );
    }

    #[test]
    fn objects_the_operator_ignores_need_attention_after_a_while() {
        let mut fresh = external_secret("fresh", json!({}), json!({}));
        fresh.metadata.creation_timestamp = Some(serde_json::from_value(json!(RECENT)).unwrap());
        let objects = Objects {
            external_secrets: Ok(vec![fresh, external_secret("stuck", json!({}), json!({}))]),
            secret_stores: Ok(vec![
                store("SecretStore", "ignored", json!([])),
                store(
                    "SecretStore",
                    "unvalidated",
                    condition("True", "ValidationUnknown", "could not determine"),
                ),
            ]),
            ..nothing()
        };
        assert_eq!(
            attention_names(&dashboard(&objects)),
            ["stuck", "ignored", "unvalidated"]
        );
    }

    #[test]
    fn stores_of_the_same_name_are_counted_apart() {
        let mut both = synced("both", store_ref("SecretStore", "vault"));
        both.data["spec"]["data"][0]["sourceRef"] =
            json!({"storeRef": store_ref("ClusterSecretStore", "vault")});
        both.data["spec"]["dataFrom"] = json!([
            {"extract": {"key": "k"}, "sourceRef": {"storeRef": store_ref("ClusterSecretStore", "vault")}}
        ]);
        let objects = Objects {
            external_secrets: Ok(vec![
                both,
                synced("one", store_ref("ClusterSecretStore", "vault")),
            ]),
            secret_stores: Ok(vec![store("SecretStore", "vault", valid())]),
            cluster_secret_stores: Ok(vec![store("ClusterSecretStore", "vault", broken())]),
            ..nothing()
        };
        let stores = dashboard(&objects).stores.unwrap();
        let summary: Vec<_> = stores
            .iter()
            .map(|s| {
                (
                    s.store.kind,
                    s.provider.as_str(),
                    s.status.text.as_str(),
                    s.used_by,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("ClusterSecretStore", "vault", "Not ready", Some(2)),
                ("SecretStore", "vault", "Ready", Some(1)),
            ]
        );
    }

    #[test]
    fn store_use_is_unknown_without_the_external_secrets() {
        let objects = Objects {
            external_secrets: Err(ListProblem::NotAllowed),
            secret_stores: Ok(vec![store("SecretStore", "vault", broken())]),
            ..nothing()
        };
        let dashboard = dashboard(&objects);
        assert_eq!(dashboard.stores.unwrap()[0].used_by, None);
        assert_eq!(dashboard.attention[0].message, "unable to create client");
        assert_eq!(dashboard.managed_secrets, Err(ListProblem::NotAllowed));
    }

    #[test]
    fn stores_fail_only_when_neither_kind_can_be_listed() {
        let mut objects = Objects {
            secret_stores: Err(ListProblem::NotAllowed),
            ..nothing()
        };
        assert_eq!(dashboard(&objects).stores, Ok(vec![]));
        objects.cluster_secret_stores = Err(ListProblem::NotAllowed);
        assert_eq!(dashboard(&objects).stores, Err(ListProblem::NotAllowed));
    }

    #[test]
    fn managed_secrets_are_split_by_use_in_their_own_namespace() {
        let mut merged = synced("merged", json!({}));
        merged.data["spec"]["target"]["name"] = json!("used");
        let objects = Objects {
            external_secrets: Ok(vec![
                synced("used", json!({})),
                merged,
                synced("unused", json!({})),
                // None of these has a Secret in the cluster.
                with_reason("missing", "SecretMissing"),
                with_reason("deleted", "SecretDeleted"),
                failing("never-synced", json!({})),
                external_secret("new", json!({}), json!({})),
            ]),
            ..nothing()
        };
        let pods = vec![pod_using("used", "shop"), pod_using("unused", "other")];
        let secrets = dashboard_with(&objects, Ok(pods), Ok(vec![]))
            .managed_secrets
            .unwrap();
        let secret = |name: &str, external_secrets: &[&str], used| ManagedSecret {
            namespace: "shop".into(),
            name: name.into(),
            external_secrets: external_secrets.iter().map(|s| s.to_string()).collect(),
            used: Some(used),
        };
        assert_eq!(
            secrets,
            [
                secret("unused", &["unused"], false),
                secret("used", &["merged", "used"], true),
            ]
        );
    }

    #[test]
    fn secret_that_synced_before_failing_is_still_managed() {
        let mut object = failing("db", json!({}));
        object.data["status"]["refreshTime"] = json!(OLD);
        let objects = Objects {
            external_secrets: Ok(vec![object]),
            ..nothing()
        };
        assert_eq!(dashboard(&objects).managed_secrets.unwrap().len(), 1);
    }

    #[test]
    fn failed_pods_or_events_affect_only_their_own_part() {
        let objects = Objects {
            external_secrets: Ok(vec![synced("db", json!({}))]),
            ..nothing()
        };
        let events = || Ok(vec![event("ExternalSecret", "db", "Updated", RECENT, 1)]);

        let without_pods = dashboard_with(&objects, Err(ListProblem::NotAllowed), events());
        assert_eq!(
            without_pods.pods_problem.as_deref(),
            Some("Not allowed to list pods in all namespaces")
        );
        assert_eq!(without_pods.managed_secrets.as_ref().unwrap()[0].used, None);
        assert_eq!(without_pods.activity.as_ref().unwrap().len(), 1);
        assert_eq!(without_pods.incomplete, None);

        let failed = Err(ListProblem::Failed("timed out".into()));
        let without_events = dashboard_with(&objects, Ok(vec![]), failed);
        assert_eq!(
            without_events.activity,
            Err("Could not list events: timed out".to_string())
        );
        assert_eq!(without_events.managed_secrets.unwrap()[0].used, Some(false));
        assert_eq!(without_events.figures, without_pods.figures);
    }

    #[test]
    fn events_are_grouped_by_object_and_reason() {
        let mut other = event("Pod", "api", "BackOff", RECENT, 9);
        other.involved_object.api_version = Some("v1".into());
        let mut series = event("SecretStore", "db", "Valid", OLD, 1);
        series.count = None;
        series.last_timestamp = None;
        series.series = Some(
            serde_json::from_value(
                json!({"count": 5, "lastObservedTime": "2026-12-23T11:00:00.000000Z"}),
            )
            .unwrap(),
        );
        let events = vec![
            event("ExternalSecret", "db", "UpdateFailed", OLD, 3),
            event("ExternalSecret", "db", "UpdateFailed", RECENT, 2),
            event("ExternalSecret", "db", "Updated", OLD, 1),
            series,
            other,
        ];
        let activity = dashboard_with(&nothing(), Ok(vec![]), Ok(events))
            .activity
            .unwrap();
        let summary: Vec<_> = activity
            .iter()
            .map(|a| (a.kind.as_str(), a.reason.as_str(), a.warning, a.count))
            .collect();
        assert_eq!(
            summary,
            [
                ("ExternalSecret", "UpdateFailed", true, 5),
                ("SecretStore", "Valid", false, 5),
                ("ExternalSecret", "Updated", false, 1),
            ]
        );
        assert_eq!(activity[0].message, format!("UpdateFailed at {RECENT}"));
    }

    #[test]
    fn page_state_depends_on_what_could_be_listed() {
        use ListProblem::*;
        let all = |problem: ListProblem| Objects {
            external_secrets: Err(problem.clone()),
            secret_stores: Err(problem.clone()),
            cluster_secret_stores: Err(problem.clone()),
            cluster_external_secrets: Err(problem),
        };
        assert_eq!(
            all(NotInstalled).without_figures(),
            Some(Snapshot::NotInstalled)
        );
        assert_eq!(
            all(NotAllowed).without_figures(),
            Some(Snapshot::NotAllowed)
        );
        assert_eq!(nothing().without_figures(), Some(Snapshot::Empty));

        // An optional CRD that is left out does not matter.
        let without_cluster_kinds = Objects {
            cluster_secret_stores: Err(NotInstalled),
            cluster_external_secrets: Err(NotInstalled),
            ..nothing()
        };
        assert_eq!(
            without_cluster_kinds.without_figures(),
            Some(Snapshot::Empty)
        );

        // "Nothing exists" would be a guess here.
        let partly_denied = Objects {
            cluster_secret_stores: Err(NotAllowed),
            ..nothing()
        };
        assert_eq!(partly_denied.without_figures(), None);

        let mut denied = all(NotInstalled);
        denied.secret_stores = Err(NotAllowed);
        assert_eq!(denied.without_figures(), Some(Snapshot::NotAllowed));

        let mut failed = all(NotAllowed);
        failed.external_secrets = Err(Failed("connection refused".into()));
        assert!(matches!(
            failed.without_figures(),
            Some(Snapshot::Unreachable(text)) if text.contains("connection refused")
        ));

        let with_objects = Objects {
            external_secrets: Ok(vec![synced("db", json!({}))]),
            ..nothing()
        };
        assert_eq!(with_objects.without_figures(), None);
    }
}
