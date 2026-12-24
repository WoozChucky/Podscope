//! Health of External Secrets Operator objects, judged from what the operator
//! writes to their status.
//!
//! References:
//! - <https://external-secrets.io/latest/api/externalsecret/>
//! - <https://external-secrets.io/latest/guides/ownership-deletion-policy/>
//! - <https://external-secrets.io/latest/api/spec/>
//! - <https://github.com/external-secrets/external-secrets/tree/main/pkg/controllers>

use serde_json::Value;

use super::{dot_cell, parse_duration_ms, parse_rfc3339_ms};
use crate::rows::CellView;

/// How long past its due time a refresh may be before it counts as overdue.
/// The operator schedules the next sync for exactly the due time, then queues
/// it, by default for a single worker. A long queue, an operator restart or a
/// slow provider costs minutes whatever the interval is, and so does a clock
/// difference with this machine. The allowance is therefore a fixed time, not
/// a share of the interval.
pub const REFRESH_TOLERANCE_MS: i64 = 5 * 60 * 1000;

/// The interval the CRD fills in when `spec.refreshInterval` is not set.
const DEFAULT_REFRESH_INTERVAL: &str = "1h0m0s";

/// Health of an ExternalSecret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretHealth {
    Healthy,
    /// The operator has not reported a sync yet.
    Waiting,
    /// The last sync worked, but the next one is late.
    Overdue,
    /// The target does not exist, and `creationPolicy: Merge` does not create it.
    Missing,
    /// The provider has no data any more, and `deletionPolicy: Delete` removed
    /// the target.
    Deleted,
    Failing,
}

impl SecretHealth {
    /// Most serious first.
    pub const ALL: [Self; 6] = [
        Self::Failing,
        Self::Missing,
        Self::Deleted,
        Self::Overdue,
        Self::Waiting,
        Self::Healthy,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Healthy => "Healthy",
            Self::Waiting => "Waiting for first sync",
            Self::Overdue => "Overdue",
            Self::Missing => "Secret missing",
            Self::Deleted => "Secret deleted",
            Self::Failing => "Failing",
        }
    }

    pub fn cell(self) -> CellView {
        let (dot, class) = match self {
            Self::Healthy => ("ok", "phase-running"),
            Self::Failing => ("error", "phase-failed"),
            _ => ("warning", "phase-pending"),
        };
        dot_cell(self.label(), dot, class)
    }
}

/// Health of the kinds that are only ever ready or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    NotReady,
    Unknown,
}

impl Readiness {
    /// Most serious first.
    pub const ALL: [Self; 3] = [Self::NotReady, Self::Unknown, Self::Ready];

    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::NotReady => "Not ready",
            Self::Unknown => "Unknown",
        }
    }

    pub fn cell(self) -> CellView {
        let (dot, class) = match self {
            Self::Ready => ("ok", "phase-running"),
            Self::NotReady => ("error", "phase-failed"),
            Self::Unknown => ("warning", "phase-pending"),
        };
        dot_cell(self.label(), dot, class)
    }
}

/// An object's health with the operator's reason and message, either of which
/// can be empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status<H> {
    pub health: H,
    pub reason: String,
    pub message: String,
}

pub fn external_secret(data: &Value, now_ms: i64) -> Status<SecretHealth> {
    let ready = Condition::ready(data);
    // The reason goes first: the operator counts a missing or deleted target
    // as a completed sync and sets Ready to True.
    let health = match (ready.reason, ready.status) {
        ("SecretMissing" | "ResourceMissing", _) => SecretHealth::Missing,
        ("SecretDeleted" | "ResourceDeleted", _) => SecretHealth::Deleted,
        (_, "False") => SecretHealth::Failing,
        (_, "True") => {
            return match overdue_message(data, now_ms) {
                Some(message) => Status {
                    health: SecretHealth::Overdue,
                    reason: String::new(),
                    message,
                },
                None => ready.with(SecretHealth::Healthy),
            }
        }
        _ => SecretHealth::Waiting,
    };
    let mut status = ready.with(health);
    if status.message.is_empty() {
        status.message = match health {
            SecretHealth::Waiting => "The operator has not reported a sync yet",
            SecretHealth::Failing => "The last sync failed",
            _ => "",
        }
        .to_string();
    }
    status
}

/// Set when a periodic refresh should have happened by now.
fn overdue_message(data: &Value, now_ms: i64) -> Option<String> {
    let spec = &data["spec"];
    // Every other value, including none, means Periodic to the operator.
    if matches!(
        spec["refreshPolicy"].as_str(),
        Some("OnChange" | "CreatedOnce")
    ) {
        return None;
    }
    // Sync windows hold refreshes back on purpose, on cron schedules that are
    // not evaluated here.
    if spec["syncWindows"]["windows"]
        .as_array()
        .is_some_and(|windows| !windows.is_empty())
    {
        return None;
    }
    let interval = spec["refreshInterval"]
        .as_str()
        .unwrap_or(DEFAULT_REFRESH_INTERVAL);
    let interval_ms = parse_duration_ms(interval).filter(|ms| *ms > 0)?;
    let refreshed = data["status"]["refreshTime"].as_str()?;
    let age_ms = now_ms - parse_rfc3339_ms(refreshed)?;
    (age_ms - interval_ms > REFRESH_TOLERANCE_MS).then(|| {
        let (age, interval) = (duration_text(age_ms), duration_text(interval_ms));
        format!("Last refreshed {age} ago, although it is due every {interval}")
    })
}

/// The two largest units, such as "1d 4h".
fn duration_text(ms: i64) -> String {
    let seconds = ms / 1000;
    let units = [
        (seconds / 86_400, "d"),
        (seconds / 3600 % 24, "h"),
        (seconds / 60 % 60, "m"),
        (seconds % 60, "s"),
    ];
    let first = units.iter().position(|(count, _)| *count > 0).unwrap_or(3);
    let parts = units.iter().skip(first).take(2);
    let parts = parts.filter(|(count, unit)| *count > 0 || *unit == "s" && first == 3);
    let parts: Vec<String> = parts
        .map(|(count, unit)| format!("{count}{unit}"))
        .collect();
    parts.join(" ")
}

/// Health of a SecretStore, ClusterSecretStore, PushSecret or generator.
pub fn readiness(data: &Value) -> Status<Readiness> {
    let ready = Condition::ready(data);
    let health = match ready.status {
        // The provider could not be checked. The operator keeps such a store
        // Ready so that it stays usable, but nothing confirms that it works.
        "True" if ready.reason == "ValidationUnknown" => Readiness::Unknown,
        "True" => Readiness::Ready,
        "False" => Readiness::NotReady,
        _ => Readiness::Unknown,
    };
    ready.with(health)
}

pub fn cluster_external_secret(data: &Value) -> Status<Readiness> {
    let mut status = readiness(data);
    let failed: Vec<String> = data["status"]["failedNamespaces"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|failure| {
            let namespace = failure["namespace"].as_str()?;
            Some(match failure["reason"].as_str().unwrap_or_default() {
                "" => namespace.to_string(),
                reason => format!("{namespace} ({reason})"),
            })
        })
        .collect();
    if status.health == Readiness::Ready || failed.is_empty() {
        return status;
    }
    // 0.8 releases report failures with other condition types, but list
    // the namespaces in the same field.
    status.health = Readiness::NotReady;
    if status.message.is_empty() {
        status.message = "one or more namespaces failed".to_string();
    }
    status.message = format!("{}: {}", status.message, failed.join(", "));
    status
}

/// The `Ready` condition, with empty fields for whatever is not reported.
struct Condition<'a> {
    status: &'a str,
    reason: &'a str,
    message: &'a str,
}

impl<'a> Condition<'a> {
    fn ready(data: &'a Value) -> Self {
        let condition = data["status"]["conditions"]
            .as_array()
            .and_then(|all| all.iter().find(|c| c["type"] == "Ready"));
        let text = |key: &str| condition.and_then(|c| c[key].as_str()).unwrap_or_default();
        Self {
            status: text("status"),
            reason: text("reason"),
            message: text("message"),
        }
    }

    fn with<H>(&self, health: H) -> Status<H> {
        Status {
            health,
            reason: self.reason.to_string(),
            message: self.message.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const REFRESHED: &str = "2026-12-23T08:00:00Z";
    const HOUR: i64 = 3_600_000;

    fn refreshed_ms() -> i64 {
        parse_rfc3339_ms(REFRESHED).unwrap()
    }

    fn ready(status: &str, reason: &str, message: &str) -> Value {
        json!([{
            "type": "Ready", "status": status, "reason": reason, "message": message,
            "lastTransitionTime": REFRESHED
        }])
    }

    /// An ExternalSecret that synced at `REFRESHED`, with `spec` merged in.
    fn synced(spec: Value) -> Value {
        let mut object = json!({
            "spec": {
                "refreshInterval": "1h0m0s",
                "secretStoreRef": {"kind": "ClusterSecretStore", "name": "vault"},
                "target": {"creationPolicy": "Owner", "deletionPolicy": "Retain", "name": "db"}
            },
            "status": {
                "binding": {"name": "db"},
                "conditions": ready("True", "SecretSynced", "secret synced"),
                "refreshTime": REFRESHED,
                "syncedResourceVersion": "1-5c833527afd7ba3f426cb0082ee7e083"
            }
        });
        for (key, value) in spec.as_object().unwrap() {
            object["spec"][key] = value.clone();
        }
        object
    }

    fn with_condition(status: &str, reason: &str, message: &str) -> Value {
        let mut object = synced(json!({}));
        object["status"]["conditions"] = ready(status, reason, message);
        object
    }

    /// Health of `object` this long after its last refresh.
    fn health_after(object: &Value, elapsed_ms: i64) -> SecretHealth {
        external_secret(object, refreshed_ms() + elapsed_ms).health
    }

    #[test]
    fn synced_secret_is_healthy_until_its_refresh_is_overdue() {
        let object = synced(json!({}));
        let due = HOUR + REFRESH_TOLERANCE_MS;
        assert_eq!(health_after(&object, 0), SecretHealth::Healthy);
        assert_eq!(health_after(&object, HOUR + 1), SecretHealth::Healthy);
        assert_eq!(health_after(&object, due), SecretHealth::Healthy);
        assert_eq!(health_after(&object, due + 1), SecretHealth::Overdue);
    }

    #[test]
    fn overdue_message_says_since_when_and_how_often() {
        let status = external_secret(&synced(json!({})), refreshed_ms() + 3 * HOUR);
        let message = "Last refreshed 3h ago, although it is due every 1h";
        assert_eq!(status.message, message);
        for (ms, text) in [(0, "0s"), (30_000, "30s"), (100_000_000, "1d 3h")] {
            assert_eq!(duration_text(ms), text);
        }
        // The operator's "SecretSynced" would contradict the health.
        assert_eq!(status.reason, "");
    }

    #[test]
    fn only_a_periodic_policy_can_be_overdue() {
        let after = 1000 * HOUR;
        for (policy, expected) in [
            (json!("Periodic"), SecretHealth::Overdue),
            (json!(""), SecretHealth::Overdue),
            (Value::Null, SecretHealth::Overdue),
            (json!("OnChange"), SecretHealth::Healthy),
            (json!("CreatedOnce"), SecretHealth::Healthy),
        ] {
            let object = synced(json!({"refreshPolicy": policy}));
            assert_eq!(health_after(&object, after), expected, "{policy}");
        }
    }

    #[test]
    fn zero_interval_is_never_overdue() {
        for interval in ["0", "0s", "0h0m0s", "-1h"] {
            let object = synced(json!({"refreshInterval": interval}));
            assert_eq!(
                health_after(&object, 1000 * HOUR),
                SecretHealth::Healthy,
                "{interval}"
            );
        }
    }

    #[test]
    fn missing_interval_uses_the_documented_default() {
        let mut object = synced(json!({}));
        object["spec"]
            .as_object_mut()
            .unwrap()
            .remove("refreshInterval");
        assert_eq!(health_after(&object, HOUR), SecretHealth::Healthy);
        assert_eq!(health_after(&object, 2 * HOUR), SecretHealth::Overdue);
    }

    #[test]
    fn unreadable_interval_or_refresh_time_is_not_called_overdue() {
        let object = synced(json!({"refreshInterval": "soon"}));
        assert_eq!(health_after(&object, 1000 * HOUR), SecretHealth::Healthy);

        let mut object = synced(json!({}));
        object["status"]["refreshTime"] = Value::Null;
        assert_eq!(health_after(&object, 1000 * HOUR), SecretHealth::Healthy);
    }

    #[test]
    fn refreshes_held_back_by_sync_windows_are_not_overdue() {
        let object = synced(json!({"syncWindows": {
            "kind": "allow", "windows": [{"schedule": "0 9 * * 1-5", "duration": "8h0m0s"}]
        }}));
        assert_eq!(health_after(&object, 1000 * HOUR), SecretHealth::Healthy);

        let object = synced(json!({"syncWindows": {"kind": "deny", "windows": []}}));
        assert_eq!(health_after(&object, 1000 * HOUR), SecretHealth::Overdue);
    }

    #[test]
    fn secret_without_a_reported_sync_is_waiting() {
        let without_status = json!({"spec": {"refreshInterval": "1h0m0s"}});
        let mut empty_status = without_status.clone();
        empty_status["status"] = json!({"binding": {"name": ""}, "refreshTime": null});
        for object in [without_status, empty_status] {
            let status = external_secret(&object, refreshed_ms());
            assert_eq!(status.health, SecretHealth::Waiting);
            assert!(!status.message.is_empty());
        }
    }

    #[test]
    fn failure_keeps_the_operators_reason_and_message() {
        for (reason, message) in [
            (
                "SecretSyncedError",
                "could not get secret data from provider",
            ),
            (
                "SecretOwnedByOther",
                "target is owned by another ExternalSecret",
            ),
            (
                "SecretImmutable",
                "could not update secret, target is immutable",
            ),
        ] {
            let object = with_condition("False", reason, message);
            // Also when the refresh is late: the failure explains why.
            assert_eq!(
                external_secret(&object, refreshed_ms() + 1000 * HOUR),
                Status {
                    health: SecretHealth::Failing,
                    reason: reason.into(),
                    message: message.into(),
                }
            );
        }
    }

    // The operator reports both of these with Ready=True.
    #[test]
    fn missing_and_deleted_targets_are_told_apart() {
        for (reason, message, expected) in [
            (
                "SecretMissing",
                "secret will not be created due to CreationPolicy=Merge",
                SecretHealth::Missing,
            ),
            (
                "ResourceMissing",
                "resource will not be created due to CreationPolicy=Merge",
                SecretHealth::Missing,
            ),
            (
                "SecretDeleted",
                "secret deleted due to DeletionPolicy=Delete",
                SecretHealth::Deleted,
            ),
            (
                "ResourceDeleted",
                "secret deleted due to DeletionPolicy=Delete",
                SecretHealth::Deleted,
            ),
        ] {
            let status = external_secret(&with_condition("True", reason, message), refreshed_ms());
            assert_eq!(status.health, expected, "{reason}");
            assert_eq!(status.message, message);
        }
    }

    #[test]
    fn store_readiness_comes_from_its_ready_condition() {
        let valid = json!({"status": {
            "capabilities": "ReadWrite",
            "conditions": ready("True", "Valid", "store validated")
        }});
        assert_eq!(readiness(&valid).health, Readiness::Ready);

        let invalid = json!({"status": {
            "conditions": ready("False", "InvalidProviderConfig", "unable to create client")
        }});
        assert_eq!(
            readiness(&invalid),
            Status {
                health: Readiness::NotReady,
                reason: "InvalidProviderConfig".into(),
                message: "unable to create client".into(),
            }
        );

        assert_eq!(readiness(&json!({})).health, Readiness::Unknown);
    }

    // The operator keeps such a store Ready=True so that it stays usable.
    #[test]
    fn store_the_operator_could_not_validate_is_unknown() {
        let object = json!({"status": {"conditions": ready(
            "True", "ValidationUnknown", "could not determine validation status"
        )}});
        let status = readiness(&object);
        assert_eq!(status.health, Readiness::Unknown);
        assert_eq!(status.message, "could not determine validation status");
    }

    #[test]
    fn cluster_external_secret_names_its_failed_namespaces() {
        let failed = json!([
            {"namespace": "team-a", "reason": "external secret already exists in namespace"},
            {"namespace": "team-b"}
        ]);
        let object = json!({"status": {
            "conditions": [{
                "type": "Ready", "status": "False", "message": "one or more namespaces failed"
            }],
            "externalSecretName": "registry",
            "failedNamespaces": failed,
            "provisionedNamespaces": ["team-c"]
        }});
        let status = cluster_external_secret(&object);
        assert_eq!(status.health, Readiness::NotReady);
        assert_eq!(
            status.message,
            "one or more namespaces failed: team-a (external secret already exists in namespace), team-b"
        );

        // 0.8 releases use other condition types for a failure.
        let older = json!({"status": {
            "conditions": [{
                "type": "PartiallyReady", "status": "True", "message": "one or more namespaces failed"
            }],
            "failedNamespaces": failed
        }});
        let status = cluster_external_secret(&older);
        assert_eq!(status.health, Readiness::NotReady);
        assert!(status.message.contains("team-a"));
    }

    #[test]
    fn cluster_external_secret_is_ready_or_not_reported_yet() {
        let object = json!({"status": {
            "conditions": [{"type": "Ready", "status": "True"}],
            "provisionedNamespaces": ["team-a"]
        }});
        assert_eq!(cluster_external_secret(&object).health, Readiness::Ready);
        assert_eq!(
            cluster_external_secret(&json!({"spec": {}})).health,
            Readiness::Unknown
        );
    }
}
