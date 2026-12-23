//! One short status per Deployment, plus the figures summarising a list of
//! them.
//!
//! The rules follow the Kubernetes documentation on
//! [Deployment status](https://kubernetes.io/docs/concepts/workloads/controllers/deployment/#deployment-status)
//! and the order in which `kubectl rollout status` checks things.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use k8s_openapi::api::apps::v1::{Deployment, DeploymentCondition};

/// How long a finished deployment may have nothing available before that counts
/// as a failure. Scaling up from zero passes through the same state.
const OUTAGE_GRACE_SECS: i64 = 60;

/// State of a Deployment. Variants are declared from most to least worrying;
/// [`count_by_status`] relies on that order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeploymentStatus {
    Failed,
    Degraded,
    Unknown,
    RollingOut,
    Paused,
    ScaledToZero,
    Available,
}

impl DeploymentStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Failed => "Failed",
            Self::Degraded => "Degraded",
            Self::Unknown => "Unknown",
            Self::RollingOut => "Rolling out",
            Self::Paused => "Paused",
            Self::ScaledToZero => "Scaled to zero",
            Self::Available => "Available",
        }
    }

    /// One sentence explaining the label, for tooltips.
    pub fn description(self) -> &'static str {
        match self {
            Self::Failed => "No replica is available, and the deployment is not recovering",
            Self::Degraded => "Fewer replicas are available than wanted, or the rollout is stuck while some replicas still serve",
            Self::Unknown => "The cluster has not reported a status",
            Self::RollingOut => "Replicas are being updated or are becoming available",
            Self::Paused => "The rollout is paused",
            Self::ScaledToZero => "No replicas are wanted",
            Self::Available => "All wanted replicas are updated and available",
        }
    }

    pub fn of(deployment: &Deployment) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs() as i64);
        Self::at(deployment, now)
    }

    /// The status as seen at `now`, in Unix seconds.
    fn at(deployment: &Deployment, now: i64) -> Self {
        let wanted = wanted_replicas(deployment);
        if wanted == 0 {
            return Self::ScaledToZero;
        }
        if deployment.spec.paused == Some(true) {
            return Self::Paused;
        }
        // The API server sends an empty status until the controller fills it.
        let status = match &deployment.status {
            Some(status) if *status != Default::default() => status,
            _ => return Self::Unknown,
        };
        // Until the latest spec is observed, everything else in the status
        // describes an older one.
        if deployment.metadata.generation > status.observed_generation {
            return Self::RollingOut;
        }

        let available = status.available_replicas.unwrap_or(0);
        let updated = status.updated_replicas.unwrap_or(0);
        let total = status.replicas.unwrap_or(0);
        let condition = |kind: &str| -> Option<&DeploymentCondition> {
            status
                .conditions
                .iter()
                .flatten()
                .find(|c| c.type_.as_deref() == Some(kind))
        };
        let progressing = condition("Progressing");

        let stuck = progressing.is_some_and(|c| c.status.as_deref() == Some("False"))
            || condition("ReplicaFailure").is_some_and(|c| c.status.as_deref() == Some("True"));
        if stuck {
            return if available > 0 {
                Self::Degraded
            } else {
                Self::Failed
            };
        }

        let replacing = updated < wanted || total > updated;
        if replacing {
            return Self::RollingOut;
        }
        if available >= wanted {
            return Self::Available;
        }
        // Too few available. The controller sets this reason when a rollout
        // completes and keeps it until the next one starts, so it separates
        // replicas still starting from replicas lost later. Without the
        // condition nothing says a rollout is running.
        let rollout_running =
            progressing.is_some_and(|c| c.reason.as_deref() != Some("NewReplicaSetAvailable"));
        let outage = available == 0
            && condition("Available")
                .filter(|c| c.status.as_deref() == Some("False"))
                .and_then(|c| c.last_transition_time.as_ref())
                .is_some_and(|since| now - since.0.as_second() > OUTAGE_GRACE_SECS);
        if rollout_running {
            Self::RollingOut
        } else if outage {
            Self::Failed
        } else {
            Self::Degraded
        }
    }
}

/// Replicas asked for; the API defaults an unset `spec.replicas` to 1.
fn wanted_replicas(deployment: &Deployment) -> i32 {
    deployment.spec.replicas.unwrap_or(1).max(0)
}

/// Available replicas as a percentage of wanted ones across `deployments`,
/// or "n/a" when none are wanted.
///
/// Each deployment counts for at most what it wants, so surge pods of one
/// cannot hide missing pods of another. Only a complete set reads "100%".
pub fn availability_text(deployments: &[Deployment]) -> String {
    let (mut wanted, mut available) = (0i64, 0i64);
    for deployment in deployments {
        let replicas = wanted_replicas(deployment);
        let up = deployment
            .status
            .as_ref()
            .and_then(|s| s.available_replicas)
            .unwrap_or(0);
        wanted += i64::from(replicas);
        available += i64::from(up.min(replicas));
    }
    if wanted == 0 {
        return "n/a".to_string();
    }
    if available == wanted {
        return "100%".to_string();
    }
    // Tenths of a percent, rounded to nearest.
    let tenths = ((available * 1000 + wanted / 2) / wanted).min(999);
    match tenths % 10 {
        0 => format!("{}%", tenths / 10),
        fraction => format!("{}.{fraction}%", tenths / 10),
    }
}

/// How many deployments are in each status, worst first. Statuses that do not
/// occur are left out.
pub fn count_by_status(
    statuses: impl IntoIterator<Item = DeploymentStatus>,
) -> Vec<(DeploymentStatus, usize)> {
    let mut counts = BTreeMap::new();
    for status in statuses {
        *counts.entry(status).or_insert(0) += 1;
    }
    counts.into_iter().collect()
}

/// Describes the item count, saying so when a filter hides part of the list.
pub fn item_count_text(shown: usize, total: usize) -> String {
    let noun = if total == 1 {
        "deployment"
    } else {
        "deployments"
    };
    if shown < total {
        format!("Showing {shown} of {total} {noun}")
    } else {
        format!("{total} {noun}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const COMPLETE: (&str, &str, &str) = ("Progressing", "True", "NewReplicaSetAvailable");
    const UPDATING: (&str, &str, &str) = ("Progressing", "True", "ReplicaSetUpdated");
    const TIMED_OUT: (&str, &str, &str) = ("Progressing", "False", "ProgressDeadlineExceeded");
    const CREATE_FAILED: (&str, &str, &str) = ("ReplicaFailure", "True", "FailedCreate");

    fn deployment(spec: Value, status: Value) -> Deployment {
        let mut full_spec = json!({
            "selector": {"matchLabels": {"app": "web"}},
            "template": {"metadata": {"labels": {"app": "web"}}}
        });
        for (key, value) in spec.as_object().unwrap() {
            full_spec[key] = value.clone();
        }
        serde_json::from_value(json!({
            "metadata": {"name": "web", "namespace": "shop", "generation": 2},
            "spec": full_spec,
            "status": status
        }))
        .unwrap()
    }

    /// Wants `wanted` replicas; `counts` is (total, updated, available).
    fn observed(
        wanted: i32,
        counts: (i32, i32, i32),
        conditions: &[(&str, &str, &str)],
    ) -> Deployment {
        let conditions: Vec<Value> = conditions
            .iter()
            .map(|(kind, status, reason)| json!({"type": kind, "status": status, "reason": reason}))
            .collect();
        deployment(
            json!({"replicas": wanted}),
            json!({
                "observedGeneration": 2,
                "replicas": counts.0,
                "updatedReplicas": counts.1,
                "availableReplicas": counts.2,
                "conditions": conditions
            }),
        )
    }

    fn assert_label(deployment: &Deployment, label: &str) {
        assert_eq!(DeploymentStatus::of(deployment).label(), label);
    }

    #[test]
    fn scaled_to_zero_is_never_a_failure() {
        assert_label(&observed(0, (0, 0, 0), &[COMPLETE]), "Scaled to zero");
        assert_label(&observed(0, (0, 0, 0), &[TIMED_OUT]), "Scaled to zero");
    }

    #[test]
    fn paused_while_unavailable_is_paused() {
        let mut d = observed(3, (3, 0, 0), &[TIMED_OUT, CREATE_FAILED]);
        d.spec.paused = Some(true);
        assert_label(&d, "Paused");
    }

    #[test]
    fn stuck_with_nothing_available_is_failed() {
        assert_label(&observed(3, (3, 3, 0), &[TIMED_OUT]), "Failed");
        assert_label(
            &observed(3, (0, 0, 0), &[UPDATING, CREATE_FAILED]),
            "Failed",
        );
    }

    #[test]
    fn stuck_while_some_replicas_serve_is_degraded() {
        assert_label(&observed(3, (4, 1, 3), &[TIMED_OUT]), "Degraded");
        assert_label(
            &observed(3, (2, 2, 2), &[COMPLETE, CREATE_FAILED]),
            "Degraded",
        );
    }

    #[test]
    fn partial_availability_without_a_rollout_is_degraded() {
        assert_label(&observed(3, (3, 3, 2), &[COMPLETE]), "Degraded");
        // With no progress deadline there is no Progressing condition at all.
        assert_label(&observed(3, (3, 3, 2), &[]), "Degraded");
    }

    #[test]
    fn outage_after_a_finished_rollout_is_failed_once_it_lasts() {
        let mut d = observed(3, (3, 3, 0), &[COMPLETE]);
        let since = 1_000_000;
        d.status
            .as_mut()
            .unwrap()
            .conditions
            .as_mut()
            .unwrap()
            .push(
                serde_json::from_value(json!({
                    "type": "Available", "status": "False",
                    "reason": "MinimumReplicasUnavailable",
                    "lastTransitionTime": "1970-01-12T13:46:40Z"
                }))
                .unwrap(),
            );
        // Scaling up from zero looks the same for the first moments.
        assert_eq!(
            DeploymentStatus::at(&d, since + 5),
            DeploymentStatus::Degraded
        );
        assert_eq!(
            DeploymentStatus::at(&d, since + 61),
            DeploymentStatus::Failed
        );
    }

    #[test]
    fn partial_availability_during_a_rollout_is_rolling_out() {
        assert_label(&observed(3, (3, 3, 2), &[UPDATING]), "Rolling out");
    }

    #[test]
    fn replacing_replicas_is_rolling_out() {
        assert_label(&observed(3, (4, 2, 3), &[UPDATING]), "Rolling out");
        // Every new replica exists, but an old one still runs.
        assert_label(&observed(3, (4, 3, 3), &[UPDATING]), "Rolling out");
    }

    #[test]
    fn unobserved_generation_is_rolling_out() {
        // The status, failure included, still describes the previous spec.
        let mut d = observed(3, (3, 3, 0), &[TIMED_OUT]);
        d.metadata.generation = Some(3);
        assert_label(&d, "Rolling out");
    }

    #[test]
    fn all_updated_and_available_is_available() {
        assert_label(&observed(3, (3, 3, 3), &[COMPLETE]), "Available");
    }

    #[test]
    fn unset_replicas_means_one() {
        let d = deployment(
            json!({}),
            json!({"observedGeneration": 2, "replicas": 1, "updatedReplicas": 1, "availableReplicas": 1}),
        );
        assert_label(&d, "Available");
    }

    #[test]
    fn missing_or_empty_status_is_unknown() {
        assert_label(&deployment(json!({"replicas": 1}), Value::Null), "Unknown");
        assert_label(&deployment(json!({"replicas": 1}), json!({})), "Unknown");
    }

    #[test]
    fn availability_is_a_share_of_wanted_replicas() {
        let of = |pairs: &[(i32, i32)]| {
            let list: Vec<Deployment> = pairs
                .iter()
                .map(|&(wanted, available)| {
                    observed(wanted, (available, available, available), &[])
                })
                .collect();
            availability_text(&list)
        };
        assert_eq!(of(&[(2, 2), (1, 1)]), "100%");
        assert_eq!(of(&[(2, 1)]), "50%");
        assert_eq!(of(&[(3, 2)]), "66.7%");
        assert_eq!(of(&[(3, 0)]), "0%");
        // Surge pods of one deployment do not make up for another's outage.
        assert_eq!(of(&[(1, 2), (1, 0)]), "50%");
        // Never rounded up to a full 100%.
        assert_eq!(of(&[(5000, 4999)]), "99.9%");
    }

    #[test]
    fn availability_without_wanted_replicas_is_not_a_percentage() {
        assert_eq!(availability_text(&[]), "n/a");
        assert_eq!(availability_text(&[observed(0, (0, 0, 0), &[])]), "n/a");
    }

    #[test]
    fn counts_are_worst_first_without_empty_statuses() {
        use DeploymentStatus::*;
        assert_eq!(
            count_by_status([Available, RollingOut, Available, Failed, Degraded]),
            vec![(Failed, 1), (Degraded, 1), (RollingOut, 1), (Available, 2)]
        );
        assert!(count_by_status([]).is_empty());
    }

    #[test]
    fn item_count_mentions_hidden_rows() {
        assert_eq!(item_count_text(3, 10), "Showing 3 of 10 deployments");
        assert_eq!(item_count_text(0, 1), "Showing 0 of 1 deployment");
        assert_eq!(item_count_text(10, 10), "10 deployments");
        assert_eq!(item_count_text(1, 1), "1 deployment");
    }
}
