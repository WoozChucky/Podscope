//! What a user can do to a resource: delete, restart, scale, and actions that
//! only some kinds have ([`more_actions`]).
//!
//! Simple changes go through `Api<DynamicObject>`, so one code path covers all
//! resource kinds. Those that take more than one request use typed objects.

use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use k8s_openapi::api::apps::v1::{Deployment, ReplicaSet};
use k8s_openapi::api::batch::v1::{CronJob, Job};
use k8s_openapi::api::core::v1::{Node, Pod};
use kube::api::{
    Api, DeleteParams, DynamicObject, EvictParams, ListParams, ObjectMeta, Patch, PatchParams,
    PostParams, Preconditions,
};
use kube::core::GroupVersionKind;
use kube::discovery::ApiResource;
use kube::{Client, Resource, ResourceExt};
use serde_json::{json, Value};

use crate::manifest::{self, explain};
use crate::{related, ResourceKind};

/// Annotation key used by `kubectl rollout restart`.
const RESTARTED_AT: &str = "kubectl.kubernetes.io/restartedAt";
/// Flux reconciles a resource when the value of this annotation changes, see
/// <https://fluxcd.io/flux/components/kustomize/kustomizations/#triggering-a-reconcile>.
const RECONCILE_AT: &str = "reconcile.fluxcd.io/requestedAt";
/// Any change of annotations makes External Secrets refresh a resource. This is
/// the one its documentation uses.
const FORCE_SYNC: &str = "force-sync";
/// The revision of a Deployment, on it and on its ReplicaSets.
const REVISION: &str = "deployment.kubernetes.io/revision";

/// A mutation the user can trigger from the detail drawer or a row's
/// context menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Delete,
    Restart,
    Scale(i32),
    /// Gracefully evict a pod via the `eviction` subresource (respects PDBs).
    Evict,
    /// Remove a pod that does not finish terminating, without waiting for it.
    ForceDelete,
    /// Keep new pods off a node (true) or allow them again.
    Cordon(bool),
    /// Cordon a node and evict its pods.
    Drain,
    /// Set or clear `spec.suspend` of a CronJob, Job or Flux resource.
    Suspend(bool),
    /// Create a Job from a CronJob, outside its schedule.
    RunNow,
    /// Create a copy of a Job that is over.
    RunAgain,
    /// Pause (true) or resume the rollouts of a Deployment.
    PauseRollout(bool),
    /// Return a Deployment to its previous revision.
    RollBack,
    /// Ask Flux to reconcile a resource without waiting for its interval.
    Reconcile,
    /// Ask External Secrets to fetch the values again.
    Refresh,
}

/// GVK of the kind behind each navigator page. Generic pages take their GVK
/// from the page id (`group/version/Kind`).
pub fn gvk_for(page: &ResourceKind) -> GroupVersionKind {
    use ResourceKind::*;
    match page {
        Pods => GroupVersionKind::gvk("", "v1", "Pod"),
        Deployments => GroupVersionKind::gvk("apps", "v1", "Deployment"),
        StatefulSets => GroupVersionKind::gvk("apps", "v1", "StatefulSet"),
        DaemonSets => GroupVersionKind::gvk("apps", "v1", "DaemonSet"),
        ReplicaSets => GroupVersionKind::gvk("apps", "v1", "ReplicaSet"),
        Jobs => GroupVersionKind::gvk("batch", "v1", "Job"),
        CronJobs => GroupVersionKind::gvk("batch", "v1", "CronJob"),
        HPAs => GroupVersionKind::gvk("autoscaling", "v2", "HorizontalPodAutoscaler"),
        ConfigMaps => GroupVersionKind::gvk("", "v1", "ConfigMap"),
        Secrets => GroupVersionKind::gvk("", "v1", "Secret"),
        Services => GroupVersionKind::gvk("", "v1", "Service"),
        Ingresses => GroupVersionKind::gvk("networking.k8s.io", "v1", "Ingress"),
        PersistentVolumes => GroupVersionKind::gvk("", "v1", "PersistentVolume"),
        PersistentVolumeClaims => GroupVersionKind::gvk("", "v1", "PersistentVolumeClaim"),
        Nodes => GroupVersionKind::gvk("", "v1", "Node"),
        Events => GroupVersionKind::gvk("", "v1", "Event"),
        Generic(id) => {
            let (group, version, kind) = crate::discovery::parse_gvk(id);
            GroupVersionKind::gvk(&group, &version, &kind)
        }
    }
}

/// The exact [`ApiResource`] (server plural included) for REST calls.
/// Generic kinds must use the discovered plural — CRD plurals are often
/// irregular and `from_gvk`'s pluralization would 404.
pub fn resource_for(
    page: &ResourceKind,
    discovery: &crate::discovery::DiscoveryCache,
) -> Result<ApiResource> {
    if let ResourceKind::Generic(id) = page {
        return discovery
            .api_resource_for_id(id)
            .ok_or_else(|| anyhow!("no discovery entry for {id}"));
    }
    Ok(ApiResource::from_gvk(&gvk_for(page)))
}

/// Pods are deleted (and recreated by their controller); workloads get a
/// rollout-restart annotation. Other kinds have no meaningful restart, and
/// neither do a pod that nothing recreates and a paused Deployment.
pub fn can_restart(page: &ResourceKind, object: &Value) -> bool {
    match page {
        ResourceKind::Pods => is_replaced(object),
        ResourceKind::Deployments => !is_paused(object),
        ResourceKind::StatefulSets | ResourceKind::DaemonSets => true,
        _ => false,
    }
}

fn is_paused(deployment: &Value) -> bool {
    deployment["spec"]["paused"] == true
}

/// Whether a controller creates another pod when this one is deleted.
fn is_replaced(pod: &Value) -> bool {
    related::controller(pod).is_some_and(|owner| match owner.kind.as_str() {
        // A static pod. The kubelet runs it, whatever happens to its copy here.
        "Node" => false,
        "Job" => pod["status"]["phase"] != "Succeeded",
        _ => true,
    })
}

/// Workload kinds with a `spec.replicas` field.
pub fn can_scale(page: &ResourceKind) -> bool {
    matches!(
        page,
        ResourceKind::Deployments | ResourceKind::StatefulSets | ResourceKind::ReplicaSets
    )
}

/// The kinds of Flux that `spec.suspend` applies to. The flag says whether
/// they also act on [`RECONCILE_AT`].
fn flux_kind(group: &str, kind: &str) -> Option<bool> {
    if !group.ends_with(".fluxcd.io") {
        return None;
    }
    match kind {
        "Kustomization"
        | "HelmRelease"
        | "GitRepository"
        | "OCIRepository"
        | "HelmRepository"
        | "HelmChart"
        | "Bucket"
        | "ImageRepository"
        | "ImagePolicy"
        | "ImageUpdateAutomation"
        | "Receiver" => Some(true),
        "Alert" | "Provider" => Some(false),
        _ => None,
    }
}

/// Whether a Job has ended, well or not.
fn job_is_over(job: &Value) -> bool {
    job.pointer("/status/conditions")
        .and_then(Value::as_array)
        .is_some_and(|conditions| {
            conditions.iter().any(|c| {
                matches!(c["type"].as_str(), Some("Complete" | "Failed")) && c["status"] == "True"
            })
        })
}

/// The actions that make sense for this object as it is now, besides restart,
/// scale, evict and delete, which do not depend on its state.
pub fn more_actions(group: &str, kind: &str, object: &Value) -> Vec<Action> {
    let flag = |path: &str| object.pointer(path).and_then(Value::as_bool) == Some(true);
    let suspended = flag("/spec/suspend");
    match (group, kind) {
        ("", "Pod") if object.pointer("/metadata/deletionTimestamp").is_some() => {
            vec![Action::ForceDelete]
        }
        ("", "Node") => vec![Action::Cordon(!flag("/spec/unschedulable")), Action::Drain],
        ("apps", "Deployment") => {
            let paused = is_paused(object);
            let mut actions = vec![Action::PauseRollout(!paused)];
            // A paused Deployment would not roll out the older revision.
            if !paused {
                actions.push(Action::RollBack);
            }
            actions
        }
        ("batch", "CronJob") => vec![Action::RunNow, Action::Suspend(!suspended)],
        ("batch", "Job") if job_is_over(object) => vec![Action::RunAgain],
        ("batch", "Job") => vec![Action::Suspend(!suspended)],
        ("external-secrets.io", "ExternalSecret") => vec![Action::Refresh],
        _ => {
            let Some(reconciles) = flux_kind(group, kind) else {
                return Vec::new();
            };
            // Flux leaves OCI Helm repositories alone, they are only settings.
            let static_kind = kind == "HelmRepository" && object["spec"]["type"] == "oci";
            let mut actions = Vec::new();
            if reconciles && !suspended && !static_kind {
                actions.push(Action::Reconcile);
            }
            actions.push(Action::Suspend(!suspended));
            actions
        }
    }
}

impl Action {
    /// Name in menus and on the button that confirms it.
    pub fn verb(self) -> &'static str {
        match self {
            Action::Delete => "Delete",
            Action::Restart => "Restart",
            Action::Scale(_) => "Scale",
            Action::Evict => "Evict",
            Action::ForceDelete => "Force Delete",
            Action::Cordon(true) => "Cordon",
            Action::Cordon(false) => "Uncordon",
            Action::Drain => "Drain",
            Action::Suspend(true) => "Suspend",
            Action::Suspend(false) => "Resume",
            Action::RunNow => "Run Now",
            Action::RunAgain => "Run Again",
            Action::PauseRollout(true) => "Pause Rollouts",
            Action::PauseRollout(false) => "Resume Rollouts",
            Action::RollBack => "Roll Back",
            Action::Reconcile => "Reconcile Now",
            Action::Refresh => "Refresh Now",
        }
    }

    /// Whether it removes something, or stops what is running.
    pub fn is_destructive(self) -> bool {
        matches!(
            self,
            Action::Delete | Action::Evict | Action::ForceDelete | Action::Drain
        )
    }

    /// Short title for the confirmation dialog.
    pub fn label(self, kind: &str) -> String {
        match self {
            Action::RunNow | Action::RunAgain => format!("Run {kind}"),
            Action::PauseRollout(true) => format!("Pause rollouts of {kind}"),
            Action::PauseRollout(false) => format!("Resume rollouts of {kind}"),
            Action::Reconcile => format!("Reconcile {kind}"),
            Action::Refresh => format!("Refresh {kind}"),
            _ => {
                let verb = self.verb();
                // "Roll Back" and "Force Delete", within a sentence.
                let (first, rest) = verb.split_at(1);
                format!("{first}{} {kind}", rest.to_lowercase())
            }
        }
    }

    /// Body text of the confirmation dialog for the object of a table row.
    pub fn confirm_text(self, object: &Value) -> String {
        let text = |path: &str| object.pointer(path).and_then(Value::as_str);
        let kind = text("/kind").unwrap_or("Resource");
        let name = text("/metadata/name").unwrap_or_default();
        let scope = match text("/metadata/namespace") {
            Some(namespace) => format!(" in namespace {namespace}"),
            None => String::new(),
        };
        match self {
            Action::Delete => {
                let mut all = format!("This permanently deletes {kind} \"{name}\"{scope}.");
                if let Some(more) = also_deleted(object) {
                    all.push_str(&format!(" {more}"));
                }
                if let Some(owner) = related::controller(object) {
                    let (kind, name) = (owner.kind, owner.name);
                    all.push_str(&format!(" {kind} \"{name}\" can create it again."));
                }
                all.push_str(" This cannot be undone.");
                all
            }
            Action::Restart => {
                if kind == "Pod" {
                    format!(
                        "The pod \"{name}\"{scope} is deleted; its controller \
                         creates a replacement immediately."
                    )
                } else {
                    format!(
                        "Applies the {RESTARTED_AT} annotation to {kind} \
                         \"{name}\"{scope}, rolling out all of its pods."
                    )
                }
            }
            Action::Scale(_) => {
                format!("Sets the number of replicas of {kind} \"{name}\"{scope}.")
            }
            Action::Evict => {
                let lost = if is_replaced(object) {
                    ""
                } else {
                    " No controller creates a replacement, so the pod is gone for good."
                };
                format!(
                    "Evicts pod \"{name}\"{scope} via the eviction subresource. \
                     The API server checks PodDisruptionBudgets first; the request \
                     is rejected if the budget would be violated.{lost}"
                )
            }
            Action::ForceDelete => format!(
                "Removes pod \"{name}\"{scope} from the cluster without waiting for its node to \
                 confirm that it stopped. Its containers may keep running there. For a \
                 StatefulSet, two pods with the same identity can then run at once and damage \
                 their data."
            ),
            Action::Cordon(true) => format!(
                "No new pods are scheduled on node \"{name}\". Pods that are already there keep \
                 running."
            ),
            Action::Cordon(false) => {
                format!("Pods can be scheduled on node \"{name}\" again.")
            }
            Action::Drain => format!(
                "Cordons node \"{name}\", then evicts its pods. Pods of DaemonSets stay. \
                 PodDisruptionBudgets are respected, and data in emptyDir volumes is lost. \
                 Nothing is changed if a pod has no controller to recreate it. The node stays \
                 cordoned afterwards."
            ),
            Action::Suspend(true) => match kind {
                "CronJob" => format!(
                    "CronJob \"{name}\"{scope} starts no new Jobs until it is resumed. Jobs that \
                     are running continue."
                ),
                "Job" => format!(
                    "Deletes the running pods of Job \"{name}\"{scope}. They are created again \
                     when it is resumed."
                ),
                _ => format!(
                    "Flux stops applying changes to {kind} \"{name}\"{scope} until it is resumed."
                ),
            },
            Action::Suspend(false) => match kind {
                "CronJob" => format!(
                    "CronJob \"{name}\"{scope} follows its schedule again. A run that was missed \
                     can start right away."
                ),
                "Job" => format!("Job \"{name}\"{scope} creates its pods again."),
                _ => format!(
                    "Flux reconciles {kind} \"{name}\"{scope} again, which can change the cluster."
                ),
            },
            Action::RunNow => format!(
                "Creates a Job from CronJob \"{name}\"{scope} now. Its schedule stays the same, \
                 and its concurrency policy is not applied to this run."
            ),
            Action::RunAgain => {
                format!("Creates a new Job with the same specification as \"{name}\"{scope}.")
            }
            Action::PauseRollout(true) => format!(
                "Changes to the pod template of Deployment \"{name}\"{scope} are not rolled out \
                 until rollouts are resumed. Its pods keep running."
            ),
            Action::PauseRollout(false) => format!(
                "Deployment \"{name}\"{scope} rolls out the changes that were made to its pod \
                 template in the meantime, if any."
            ),
            Action::RollBack => format!(
                "Rolls out the pod template that Deployment \"{name}\"{scope} had before the \
                 current one. A tool that manages it, such as Helm or Flux, can change it back."
            ),
            Action::Reconcile => format!(
                "Flux checks {kind} \"{name}\"{scope} now instead of at its next interval, and \
                 applies what changed."
            ),
            Action::Refresh => format!(
                "External Secrets fetches the values for \"{name}\"{scope} from the provider now \
                 and updates the Secret."
            ),
        }
    }
}

/// What disappears together with this object, as a sentence.
pub fn also_deleted(object: &Value) -> Option<String> {
    let text = |path: &str| object.pointer(path).and_then(Value::as_str);
    let api_version = text("/apiVersion").unwrap_or_default();
    let group = api_version.rsplit_once('/').map_or("", |(group, _)| group);
    let suspended = object["spec"]["suspend"] == true;
    Some(match (group, text("/kind")?) {
        ("", "Namespace") => "Everything in the namespace is deleted with it.".to_string(),
        ("", "PersistentVolumeClaim") => {
            "The data on its volume is deleted too, unless the volume is set to be retained."
                .to_string()
        }
        ("apps", "Deployment" | "StatefulSet" | "DaemonSet" | "ReplicaSet") | ("batch", "Job") => {
            "Its pods are deleted with it.".to_string()
        }
        ("batch", "CronJob") => "Its Jobs and their pods are deleted with it.".to_string(),
        ("apiextensions.k8s.io", "CustomResourceDefinition") => {
            let kind = text("/spec/names/kind").unwrap_or("custom resource");
            format!("Every {kind} in the cluster is deleted with it.")
        }
        ("kustomize.toolkit.fluxcd.io", "Kustomization") => {
            let deletes = match text("/spec/deletionPolicy").unwrap_or("MirrorPrune") {
                "MirrorPrune" => object["spec"]["prune"] == true,
                policy => policy != "Orphan",
            };
            if !deletes {
                return None;
            }
            // The documentation does not say what suspending changes here.
            let does = if suspended { "may delete" } else { "deletes" };
            format!("Flux also {does} everything that it applied for it.")
        }
        ("helm.toolkit.fluxcd.io", "HelmRelease") if !suspended => {
            "Flux also uninstalls the Helm release, which deletes everything in it.".to_string()
        }
        ("external-secrets.io", "ExternalSecret") => {
            let policy = text("/spec/target/creationPolicy").unwrap_or("Owner");
            if policy != "Owner" {
                return None;
            }
            let (_, kind) = related::external_secret_target(object);
            let name = text("/spec/target/name").filter(|name| !name.is_empty());
            let name = name.or(text("/metadata/name")).unwrap_or_default();
            format!("The {kind} \"{name}\" that it created is deleted with it.")
        }
        ("external-secrets.io", "ClusterExternalSecret") => {
            "The ExternalSecrets that it created are deleted with it, and so are their Secrets."
                .to_string()
        }
        ("external-secrets.io", "PushSecret") if text("/spec/deletionPolicy") == Some("Delete") => {
            "The values that it pushed are deleted from the provider too.".to_string()
        }
        _ => return None,
    })
}

/// Run `action` on the object of a table row and return a human-readable
/// result message.
pub async fn run_action(
    client: &Client,
    page: &ResourceKind,
    discovery: &crate::discovery::DiscoveryCache,
    object: &Value,
    action: Action,
) -> Result<String> {
    let resource = resource_for(page, discovery)?;
    let namespace = object
        .pointer("/metadata/namespace")
        .and_then(Value::as_str);
    let api: Api<DynamicObject> = match namespace {
        None => Api::all_with(client.clone(), &resource),
        Some(namespace) => Api::namespaced_with(client.clone(), namespace, &resource),
    };
    run(client, &api, &resource.kind, object, action).await
}

/// Like [`run_action`], for the object of a table row that names its kind.
pub async fn run_action_on(client: &Client, object: &Value, action: Action) -> Result<String> {
    let kind = object["kind"].as_str().unwrap_or_default();
    let api = manifest::api_for(client, object).await?;
    run(client, &api, kind, object, action).await
}

/// Whether the API server refused a request because the object has another uid
/// than the one in the request.
fn is_other_object(code: u16, message: &str) -> bool {
    (code == 409 && message.contains("UID in the precondition"))
        || (code == 422 && message.contains("metadata.uid"))
}

/// Deletes only the object with this uid, not a later one with its name.
fn delete_params(uid: Option<&str>) -> DeleteParams {
    DeleteParams {
        preconditions: uid.map(|uid| Preconditions {
            uid: Some(uid.to_string()),
            resource_version: None,
        }),
        ..DeleteParams::default()
    }
}

fn evict_params(uid: Option<&str>) -> EvictParams {
    EvictParams {
        delete_options: uid.map(|_| delete_params(uid)),
        ..EvictParams::default()
    }
}

/// A merge patch that is refused if the object has another uid.
fn with_uid(mut change: Value, uid: Option<&str>) -> Value {
    if let Some(uid) = uid {
        change["metadata"]["uid"] = uid.into();
    }
    change
}

async fn run(
    client: &Client,
    api: &Api<DynamicObject>,
    kind: &str,
    object: &Value,
    action: Action,
) -> Result<String> {
    let text = |path: &str| object.pointer(path).and_then(Value::as_str);
    let name = text("/metadata/name").unwrap_or_default();
    let namespace = text("/metadata/namespace").unwrap_or_default();
    // The user chose the object that was on screen. Another one can have its
    // name by now, which is then left alone.
    let uid = text("/metadata/uid");
    let replaced = || {
        anyhow!(
            "{kind} {name} was deleted and created again since it was shown here. \
             The new one was not changed."
        )
    };
    let explain = |error: kube::Error| match &error {
        kube::Error::Api(status) if is_other_object(status.code, &status.message) => replaced(),
        kube::Error::Api(status) if status.code == 404 => {
            anyhow!("{kind} {name} no longer exists.")
        }
        _ => explain(error),
    };
    let check = |live: &ObjectMeta| match uid {
        Some(uid) if live.uid.as_deref() != Some(uid) => Err(replaced()),
        _ => Ok(()),
    };
    let live = || async move {
        let live = api.get(name).await.map_err(explain)?;
        check(&live.metadata)?;
        anyhow::Ok(serde_json::to_value(live)?)
    };
    let patch = |change: Value| async move {
        let change = Patch::Merge(with_uid(change, uid));
        api.patch(name, &PatchParams::default(), &change)
            .await
            .map_err(explain)
    };
    let annotate =
        |key: &str, value: String| patch(json!({ "metadata": { "annotations": { key: value } } }));
    let only = |expected: &str| {
        if kind == expected {
            Ok(())
        } else {
            Err(anyhow!("this is not possible for a {kind}"))
        }
    };
    let now = k8s_openapi::jiff::Timestamp::now();

    Ok(match action {
        Action::Delete => {
            let left = api
                .delete(name, &delete_params(uid))
                .await
                .map_err(explain)?
                .left();
            let waits_for = left.and_then(|object| object.metadata.finalizers);
            match waits_for.filter(|finalizers| !finalizers.is_empty()) {
                Some(finalizers) => format!(
                    "{kind} {name} is being deleted. It stays until this is done: {}",
                    finalizers.join(", ")
                ),
                None => format!("Deleted {kind} {name}"),
            }
        }
        Action::Restart if kind == "Pod" => {
            // Deleting a pod is the restart: the controller recreates it.
            if !is_replaced(&live().await?) {
                bail!("No controller would create pod {name} again. Nothing was changed.");
            }
            api.delete(name, &delete_params(uid))
                .await
                .map_err(explain)?;
            format!("Restarted pod {name}")
        }
        Action::Restart => {
            if kind == "Deployment" && is_paused(&live().await?) {
                bail!("Rollouts of {name} are paused, so it would not restart. Resume them first.");
            }
            let at = now.strftime("%Y-%m-%dT%H:%M:%SZ").to_string();
            let annotations = json!({ "annotations": { RESTARTED_AT: at } });
            patch(json!({ "spec": { "template": { "metadata": annotations } } })).await?;
            format!("Restarted {kind} {name}")
        }
        Action::Scale(n) => {
            if n < 0 {
                bail!("replica count cannot be negative");
            }
            patch(json!({ "spec": { "replicas": n } })).await?;
            format!("Scaled {kind} {name} to {n} replicas")
        }
        Action::Evict => {
            only("Pod")?;
            pods(client, namespace)
                .evict(name, &evict_params(uid))
                .await
                .map_err(explain)?;
            format!("Evicted pod {name}")
        }
        Action::ForceDelete => {
            only("Pod")?;
            api.delete(name, &delete_params(uid).grace_period(0))
                .await
                .map_err(explain)?;
            format!("Removed pod {name}")
        }
        Action::Cordon(on) => {
            only("Node")?;
            patch(json!({ "spec": { "unschedulable": on } })).await?;
            format!("{} node {name}", if on { "Cordoned" } else { "Uncordoned" })
        }
        Action::Drain => {
            only("Node")?;
            live().await?;
            check_drain(client, name).await?;
            patch(json!({ "spec": { "unschedulable": true } })).await?;
            let evicted = evict_all(client, name).await?;
            format!("Drained node {name}: {evicted} pods evicted. It is still cordoned.")
        }
        Action::Suspend(on) => {
            let changed = patch(json!({ "spec": { "suspend": on } })).await?;
            // The API server drops fields that the kind does not have.
            if on && changed.data["spec"]["suspend"] != true {
                bail!("the installed version of {kind} cannot be suspended");
            }
            format!("{} {kind} {name}", if on { "Suspended" } else { "Resumed" })
        }
        Action::RunNow => {
            only("CronJob")?;
            let cron: CronJob = Api::namespaced(client.clone(), namespace)
                .get(name)
                .await
                .map_err(explain)?;
            check(&cron.metadata)?;
            let job = create_job(client, namespace, job_from_cron(&cron)).await?;
            format!("Created Job {job}")
        }
        Action::RunAgain => {
            only("Job")?;
            let old: Job = Api::namespaced(client.clone(), namespace)
                .get(name)
                .await
                .map_err(explain)?;
            check(&old.metadata)?;
            let job = create_job(client, namespace, job_again(old)).await?;
            format!("Created Job {job}")
        }
        Action::PauseRollout(on) => {
            only("Deployment")?;
            patch(json!({ "spec": { "paused": on } })).await?;
            let what = if on { "Paused" } else { "Resumed" };
            format!("{what} the rollouts of Deployment {name}")
        }
        Action::RollBack => {
            only("Deployment")?;
            let deployment: Deployment = Api::namespaced(client.clone(), namespace)
                .get(name)
                .await
                .map_err(explain)?;
            check(&deployment.metadata)?;
            let revision = roll_back(client, namespace, name, deployment).await?;
            format!("Rolling Deployment {name} back to revision {revision}")
        }
        Action::Reconcile => {
            annotate(RECONCILE_AT, now.to_string()).await?;
            format!("Asked Flux to reconcile {kind} {name}")
        }
        Action::Refresh => {
            only("ExternalSecret")?;
            annotate(FORCE_SYNC, now.as_nanosecond().to_string()).await?;
            format!("Asked External Secrets to refresh {name}")
        }
    })
}

fn pods(client: &Client, namespace: &str) -> Api<Pod> {
    Api::namespaced(client.clone(), namespace)
}

// ---------------------------------------------------------------- jobs ---

/// Start of the name of a Job, which leaves room for the marker and the random
/// end that the API server adds. Names of Jobs have up to 63 characters.
fn job_name_start(name: &str, marker: &str) -> String {
    // A name that already has the marker does not get another one.
    let base = match name.rfind(marker) {
        Some(at) if name.len() <= at + marker.len() + 5 => &name[..at],
        _ => name,
    };
    let end = base.len().min(58 - marker.len());
    format!("{}{marker}", base[..end].trim_end_matches(['-', '.']))
}

/// What the CronJob controller would create, marked like
/// `kubectl create job --from` does.
fn job_from_cron(cron: &CronJob) -> Job {
    let template = cron.spec.job_template.clone();
    let meta = template.metadata.unwrap_or_default();
    let mut annotations = meta.annotations.unwrap_or_default();
    annotations.insert(
        "cron.kubernetes.io/instantiate".to_string(),
        "manual".to_string(),
    );
    Job {
        metadata: ObjectMeta {
            generate_name: Some(job_name_start(&cron.name_any(), "-manual-")),
            labels: meta.labels,
            annotations: Some(annotations),
            owner_references: cron.controller_owner_ref(&()).map(|owner| vec![owner]),
            ..Default::default()
        },
        spec: template.spec,
        ..Default::default()
    }
}

/// A new Job with the specification of `job`, without what the API server and
/// the Job controller filled in for the old one.
fn job_again(job: Job) -> Job {
    const GENERATED: [&str; 4] = [
        "controller-uid",
        "job-name",
        "batch.kubernetes.io/controller-uid",
        "batch.kubernetes.io/job-name",
    ];
    let without_generated = |labels: Option<std::collections::BTreeMap<String, String>>| {
        labels.map(|mut labels| {
            labels.retain(|key, _| !GENERATED.contains(&key.as_str()));
            labels
        })
    };
    let name = job.name_any();
    let mut spec = job.spec.unwrap_or_default();
    spec.selector = None;
    spec.manual_selector = None;
    spec.suspend = None;
    if let Some(meta) = &mut spec.template.metadata {
        meta.labels = without_generated(meta.labels.take());
    }
    Job {
        metadata: ObjectMeta {
            generate_name: Some(job_name_start(&name, "-again-")),
            labels: without_generated(job.metadata.labels),
            ..Default::default()
        },
        spec: Some(spec),
        ..Default::default()
    }
}

async fn create_job(client: &Client, namespace: &str, job: Job) -> Result<String> {
    let created = Api::<Job>::namespaced(client.clone(), namespace)
        .create(&PostParams::default(), &job)
        .await
        .map_err(explain)?;
    Ok(created.name_any())
}

// ------------------------------------------------------------ rollback ---

fn revision(meta: &ObjectMeta) -> Option<i64> {
    meta.annotations.as_ref()?.get(REVISION)?.parse().ok()
}

/// The ReplicaSet with the revision before the current one.
fn previous_revision(deployment: &Deployment, sets: Vec<ReplicaSet>) -> Option<(i64, ReplicaSet)> {
    let uid = deployment.metadata.uid.as_deref()?;
    let mut revisions: Vec<(i64, ReplicaSet)> = sets
        .into_iter()
        .filter(|set| set.owner_references().iter().any(|o| o.uid == uid))
        .filter_map(|set| Some((revision(&set.metadata)?, set)))
        .collect();
    revisions.sort_by_key(|(revision, _)| *revision);
    let current = revisions.pop()?.0;
    revisions.retain(|(revision, _)| *revision < current);
    revisions.pop()
}

async fn roll_back(
    client: &Client,
    namespace: &str,
    name: &str,
    mut deployment: Deployment,
) -> Result<i64> {
    let deployments: Api<Deployment> = Api::namespaced(client.clone(), namespace);
    let sets: Api<ReplicaSet> = Api::namespaced(client.clone(), namespace);
    if deployment.spec.paused == Some(true) {
        bail!("rollouts of {name} are paused; resume them first");
    }
    let sets = sets.list(&ListParams::default()).await.map_err(explain)?;
    let Some((revision, set)) = previous_revision(&deployment, sets.items) else {
        bail!("there is no earlier revision of {name}");
    };
    let Some(mut template) = set.spec.template else {
        bail!("revision {revision} of {name} has no pod template");
    };
    if let Some(labels) = template.metadata.as_mut().and_then(|m| m.labels.as_mut()) {
        labels.remove("pod-template-hash");
    }
    deployment.spec.template = template;
    // Rejected if the Deployment changed since it was read.
    deployments
        .replace(name, &PostParams::default(), &deployment)
        .await
        .map_err(explain)?;
    Ok(revision)
}

// --------------------------------------------------------------- drain ---

const DRAIN_TIME: Duration = Duration::from_secs(120);

fn is_owned_by(pod: &Pod, kind: &str) -> bool {
    pod.owner_references()
        .iter()
        .any(|owner| owner.controller == Some(true) && owner.kind == kind)
}

/// Whether draining a node has to move this pod. Static pods and those of
/// DaemonSets would come straight back, and finished ones no longer run.
fn must_leave(pod: &Pod) -> bool {
    let phase = pod.status.as_ref().and_then(|s| s.phase.as_deref());
    !pod.annotations()
        .contains_key("kubernetes.io/config.mirror")
        && !is_owned_by(pod, "DaemonSet")
        && !matches!(phase, Some("Succeeded" | "Failed"))
}

/// Up to five pods by name, for a message.
fn name_some(pods: &[&Pod]) -> String {
    let mut names: Vec<String> = pods
        .iter()
        .take(5)
        .map(|p| format!("{}/{}", p.namespace().unwrap_or_default(), p.name_any()))
        .collect();
    if pods.len() > 5 {
        names.push(format!("{} more", pods.len() - 5));
    }
    names.join(", ")
}

async fn pods_to_move(client: &Client, node: &str) -> Result<Vec<Pod>> {
    let on_node = ListParams::default().fields(&format!("spec.nodeName={node}"));
    let list = Api::<Pod>::all(client.clone())
        .list(&on_node)
        .await
        .map_err(explain)?;
    Ok(list.items.into_iter().filter(must_leave).collect())
}

/// The pods that no controller would create again elsewhere.
fn unmanaged(pods: &[Pod]) -> Vec<&Pod> {
    let is_managed = |pod: &&Pod| {
        let mut owners = pod.owner_references().iter();
        owners.any(|owner| owner.controller == Some(true))
    };
    pods.iter().filter(|pod| !is_managed(pod)).collect()
}

/// Refuse to drain a node when that would lose a pod for good.
async fn check_drain(client: &Client, node: &str) -> Result<()> {
    let moving = pods_to_move(client, node).await?;
    let lost = unmanaged(&moving);
    if !lost.is_empty() {
        bail!(
            "Nothing was changed. No controller would recreate {}. Delete or move what you do \
             not need there first.",
            name_some(&lost)
        );
    }
    Ok(())
}

async fn is_cordoned(client: &Client, node: &str) -> Result<bool> {
    let node = Api::<Node>::all(client.clone())
        .get(node)
        .await
        .map_err(explain)?;
    Ok(node.spec.and_then(|s| s.unschedulable) == Some(true))
}

/// Evict the pods of a node and wait until they are gone. Returns how many.
async fn evict_all(client: &Client, node: &str) -> Result<usize> {
    let started = std::time::Instant::now();
    let mut evicted = std::collections::HashSet::new();
    loop {
        let left = pods_to_move(client, node).await?;
        if left.is_empty() {
            return Ok(evicted.len());
        }
        // Pods could come back to the node now, only to be evicted again.
        if !is_cordoned(client, node).await? {
            bail!(
                "Stopped draining node {node}, because it was uncordoned. {} pods were evicted.",
                evicted.len()
            );
        }
        // One can have been created since the check before the drain.
        let lost = unmanaged(&left);
        if !lost.is_empty() {
            bail!(
                "Stopped draining node {node}, which is still cordoned, because no controller \
                 would recreate {}. {} pods were evicted.",
                name_some(&lost),
                evicted.len()
            );
        }
        let mut blocked: Vec<&Pod> = Vec::new();
        for pod in &left {
            if pod.metadata.deletion_timestamp.is_some() {
                continue;
            }
            let namespace = pod.namespace().unwrap_or_default();
            let eviction = pods(client, &namespace)
                .evict(&pod.name_any(), &evict_params(pod.metadata.uid.as_deref()))
                .await;
            match eviction {
                Ok(_) => {
                    evicted.insert(pod.uid());
                }
                // It is gone, or another pod has its name and is next.
                Err(kube::Error::Api(e))
                    if e.code == 404 || is_other_object(e.code, &e.message) => {}
                // A disruption budget does not allow it yet.
                Err(kube::Error::Api(e)) if e.code == 429 => blocked.push(pod),
                Err(e) => bail!(
                    "Node {node} is cordoned, but {} could not be evicted: {}",
                    name_some(&[pod]),
                    explain(e)
                ),
            }
        }
        if started.elapsed() > DRAIN_TIME {
            if blocked.is_empty() {
                let left: Vec<&Pod> = left.iter().collect();
                bail!(
                    "Node {node} is cordoned, but these pods are still stopping: {}",
                    name_some(&left)
                );
            }
            bail!(
                "Node {node} is cordoned, but a PodDisruptionBudget keeps these pods there: {}",
                name_some(&blocked)
            );
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::{DiscoveryCache, NavEntry};

    #[test]
    fn generic_action_resource_uses_the_selected_connections_discovery() {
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
        first.replace(&[entry("widgets")]);
        second.replace(&[entry("widgetresources")]);
        let kind = ResourceKind::Generic("example.io/v1/Widget".into());
        assert_eq!(resource_for(&kind, &first).unwrap().plural, "widgets");
        assert_eq!(
            resource_for(&kind, &second).unwrap().plural,
            "widgetresources"
        );
        assert!(resource_for(&kind, &DiscoveryCache::default()).is_err());
    }

    fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn actions_follow_the_state_of_the_object() {
        use Action::*;
        let on = |group, kind, object| more_actions(group, kind, &object);
        assert_eq!(on("", "Pod", json!({})), []);
        let stuck = json!({"metadata": {"deletionTimestamp": "2026-01-01T00:00:00Z"}});
        assert_eq!(on("", "Pod", stuck), [ForceDelete]);
        assert_eq!(on("", "Node", json!({})), [Cordon(true), Drain]);
        let cordoned = json!({"spec": {"unschedulable": true}});
        assert_eq!(on("", "Node", cordoned), [Cordon(false), Drain]);
        assert_eq!(
            on("apps", "Deployment", json!({})),
            [PauseRollout(true), RollBack]
        );
        let paused = json!({"spec": {"paused": true}});
        assert_eq!(on("apps", "Deployment", paused), [PauseRollout(false)]);
        let suspended = json!({"spec": {"suspend": true}});
        assert_eq!(
            on("batch", "CronJob", suspended.clone()),
            [RunNow, Suspend(false)]
        );
        assert_eq!(on("batch", "Job", json!({})), [Suspend(true)]);
        let failed = json!({"status": {"conditions": [{"type": "Failed", "status": "True"}]}});
        assert_eq!(on("batch", "Job", failed), [RunAgain]);

        let kustomize = "kustomize.toolkit.fluxcd.io";
        assert_eq!(
            on(kustomize, "Kustomization", json!({})),
            [Reconcile, Suspend(true)]
        );
        assert_eq!(on(kustomize, "Kustomization", suspended), [Suspend(false)]);
        let oci = json!({"spec": {"type": "oci"}});
        let source = "source.toolkit.fluxcd.io";
        assert_eq!(on(source, "HelmRepository", oci), [Suspend(true)]);
        assert_eq!(on(source, "ExternalArtifact", json!({})), []);
        // Another project's kind with the same name.
        assert_eq!(on("example.io", "Kustomization", json!({})), []);
        assert_eq!(
            on("external-secrets.io", "ExternalSecret", json!({})),
            [Refresh]
        );
        assert_eq!(on("", "ConfigMap", json!({})), []);
    }

    fn owned_by(kind: &str) -> Value {
        json!({"kind": "Pod", "metadata": {"name": "p", "namespace": "a", "ownerReferences": [
            {"apiVersion": "apps/v1", "kind": kind, "name": "web", "uid": "o", "controller": true}
        ]}})
    }

    // Restarting a pod deletes it.
    #[test]
    fn restart_is_only_offered_when_something_starts_again() {
        let pod = |object: &Value| can_restart(&ResourceKind::Pods, object);
        assert!(pod(&owned_by("ReplicaSet")));
        assert!(!pod(&json!({"metadata": {"name": "bare"}})));
        assert!(!pod(&owned_by("Node")));
        let mut done = owned_by("Job");
        assert!(pod(&done));
        done["status"] = json!({"phase": "Succeeded"});
        assert!(!pod(&done));

        let deployment = |object| can_restart(&ResourceKind::Deployments, &object);
        assert!(deployment(json!({"spec": {}})));
        assert!(!deployment(json!({"spec": {"paused": true}})));
        assert!(!can_restart(&ResourceKind::ConfigMaps, &json!({})));
    }

    #[test]
    fn requests_name_the_object_that_was_on_screen() {
        let delete = serde_json::to_value(delete_params(Some("u")).grace_period(0)).unwrap();
        assert_eq!(delete["preconditions"], json!({"uid": "u"}));
        assert_eq!(delete["gracePeriodSeconds"], 0);
        assert!(delete_params(None).preconditions.is_none());
        let evict = evict_params(Some("u")).delete_options.unwrap();
        assert_eq!(evict.preconditions.unwrap().uid.as_deref(), Some("u"));
        assert_eq!(
            with_uid(json!({"metadata": {"annotations": {"a": "b"}}}), Some("u")),
            json!({"metadata": {"annotations": {"a": "b"}, "uid": "u"}})
        );
        assert_eq!(
            with_uid(json!({"spec": {"replicas": 1}}), Some("u")),
            json!({"spec": {"replicas": 1}, "metadata": {"uid": "u"}})
        );
        // As answered by Kubernetes 1.37.
        assert!(is_other_object(
            409,
            "Operation cannot be fulfilled on Pod \"p\": the UID in the precondition (a) does \
             not match the UID in record (b). The object might have been deleted and then recreated"
        ));
        assert!(is_other_object(
            422,
            "The Node \"n\" is invalid: metadata.uid: Invalid value: \"a\": field is immutable"
        ));
        assert!(!is_other_object(
            409,
            "the object has been modified; please apply your changes"
        ));
    }

    #[test]
    fn deleting_says_what_else_goes() {
        let on = |api_version: &str, kind: &str, spec: Value| {
            let metadata = json!({"name": "x", "namespace": "a"});
            let object = json!({"apiVersion": api_version, "kind": kind, "metadata": metadata,
                "spec": spec});
            also_deleted(&object).unwrap_or_default()
        };
        let flux = "kustomize.toolkit.fluxcd.io/v1";
        let kustomization = |spec: Value| on(flux, "Kustomization", spec);
        assert!(kustomization(json!({"prune": true})).contains("also deletes everything"));
        assert_eq!(kustomization(json!({"prune": false})), "");
        assert_eq!(
            kustomization(json!({"prune": true, "deletionPolicy": "Orphan"})),
            ""
        );
        assert!(!kustomization(json!({"prune": false, "deletionPolicy": "Delete"})).is_empty());
        assert!(kustomization(json!({"prune": true, "suspend": true})).contains("may delete"));

        let release = |spec: Value| on("helm.toolkit.fluxcd.io/v2", "HelmRelease", spec);
        assert!(release(json!({})).contains("uninstalls"));
        assert_eq!(release(json!({"suspend": true})), "");

        let secret = |spec: Value| on("external-secrets.io/v1", "ExternalSecret", spec);
        assert!(secret(json!({})).contains("Secret \"x\""));
        assert!(secret(json!({"target": {"name": "t"}})).contains("Secret \"t\""));
        assert_eq!(secret(json!({"target": {"creationPolicy": "Orphan"}})), "");

        assert!(on("v1", "Namespace", json!({})).contains("Everything"));
        assert_eq!(on("v1", "ConfigMap", json!({})), "");
        assert_eq!(on("example.io/v1", "Namespace", json!({})), "");
        let names = json!({"names": {"kind": "Widget"}});
        let crd = on("apiextensions.k8s.io/v1", "CustomResourceDefinition", names);
        assert!(crd.contains("Every Widget"));
    }

    #[test]
    fn dialogs_say_what_becomes_of_a_pod() {
        let managed = owned_by("ReplicaSet");
        let bare = json!({"kind": "Pod", "metadata": {"name": "p", "namespace": "a"}});
        let delete = Action::Delete.confirm_text(&managed);
        assert!(delete.contains("Pod \"p\" in namespace a."));
        assert!(delete.contains("ReplicaSet \"web\" can create it again."));
        assert!(!Action::Delete.confirm_text(&bare).contains("again"));
        assert!(Action::Evict.confirm_text(&bare).contains("gone for good"));
        assert!(!Action::Evict
            .confirm_text(&managed)
            .contains("gone for good"));
    }

    #[test]
    fn titles_read_as_sentences() {
        assert_eq!(Action::RollBack.label("Deployment"), "Roll back Deployment");
        assert_eq!(Action::ForceDelete.label("Pod"), "Force delete Pod");
        assert_eq!(Action::Cordon(false).label("Node"), "Uncordon Node");
        assert_eq!(Action::RunNow.label("CronJob"), "Run CronJob");
    }

    #[test]
    fn a_manual_run_is_the_job_of_the_schedule() {
        let cron: CronJob = from(json!({
            "metadata": {"name": "backup", "uid": "u1"},
            "spec": {"schedule": "0 0 * * *", "jobTemplate": {
                "metadata": {"labels": {"app": "backup"}, "annotations": {"a": "b"}},
                "spec": {"backoffLimit": 2, "template": {}}
            }}
        }));
        let job = serde_json::to_value(job_from_cron(&cron)).unwrap();
        assert_eq!(job["metadata"]["generateName"], "backup-manual-");
        assert_eq!(job["metadata"]["labels"]["app"], "backup");
        assert_eq!(
            job["metadata"]["annotations"],
            json!({"a": "b", "cron.kubernetes.io/instantiate": "manual"})
        );
        let owner = &job["metadata"]["ownerReferences"][0];
        assert_eq!(
            (&owner["kind"], &owner["uid"]),
            (&json!("CronJob"), &json!("u1"))
        );
        assert_eq!(owner["controller"], true);
        assert_eq!(job["spec"]["backoffLimit"], 2);
    }

    #[test]
    fn a_job_is_copied_without_what_ties_pods_to_the_old_one() {
        let labels = json!({
            "app": "x", "job-name": "import", "controller-uid": "u",
            "batch.kubernetes.io/job-name": "import", "batch.kubernetes.io/controller-uid": "u"
        });
        let job: Job = from(json!({
            "metadata": {"name": "import", "uid": "u", "labels": labels,
                "ownerReferences": [{"apiVersion": "v1", "kind": "X", "name": "x", "uid": "x"}]},
            "spec": {"selector": {"matchLabels": {"controller-uid": "u"}}, "completions": 3,
                "template": {"metadata": {"labels": labels}}},
            "status": {"succeeded": 3}
        }));
        let copy = serde_json::to_value(job_again(job)).unwrap();
        assert_eq!(
            copy["metadata"],
            json!({"generateName": "import-again-", "labels": {"app": "x"}})
        );
        assert_eq!(copy["spec"]["completions"], 3);
        assert!(copy["spec"].get("selector").is_none());
        assert_eq!(
            copy["spec"]["template"]["metadata"]["labels"],
            json!({"app": "x"})
        );
        assert!(copy.get("status").is_none());
    }

    #[test]
    fn job_names_stay_short_enough() {
        assert_eq!(job_name_start("a-again-x7k2p", "-again-"), "a-again-");
        assert_eq!(
            job_name_start("play-again-tomorrow", "-again-"),
            "play-again-tomorrow-again-"
        );
        let long = format!("{}-{}", "a".repeat(49), "b".repeat(13));
        let start = job_name_start(&long, "-manual-");
        assert_eq!(start, format!("{}-manual-", "a".repeat(49)));
        assert!(start.len() + 5 <= 63);
    }

    #[test]
    fn rolling_back_takes_the_revision_before_the_current_one() {
        let deployment: Deployment = from(json!({"metadata": {"name": "web", "uid": "d"}}));
        let set = |name: &str, revision: &str, owner: &str| -> ReplicaSet {
            from(json!({"metadata": {
                "name": name,
                "annotations": {REVISION: revision},
                "ownerReferences": [{"apiVersion": "apps/v1", "kind": "Deployment", "name": "web", "uid": owner}]
            }}))
        };
        let sets = vec![
            set("nine", "9", "d"),
            set("eleven", "11", "d"),
            set("ten", "10", "d"),
            set("other", "10", "another"),
            set("odd", "?", "d"),
        ];
        let (revision, found) = previous_revision(&deployment, sets).unwrap();
        assert_eq!((revision, found.name_any().as_str()), (10, "ten"));
        assert!(previous_revision(&deployment, vec![set("one", "1", "d")]).is_none());
        assert!(previous_revision(&deployment, Vec::new()).is_none());
    }

    #[test]
    fn draining_leaves_pods_that_would_come_back() {
        let pod = |extra: Value| -> Pod {
            let mut pod = json!({"metadata": {"name": "p"}, "status": {"phase": "Running"}});
            for (key, value) in extra.as_object().unwrap() {
                pod[key] = value.clone();
            }
            from(pod)
        };
        let owned = |kind: &str| {
            json!({"metadata": {"ownerReferences": [
                {"apiVersion": "apps/v1", "kind": kind, "name": "o", "uid": "o", "controller": true}
            ]}})
        };
        assert!(must_leave(&pod(json!({}))));
        assert!(must_leave(&pod(owned("ReplicaSet"))));
        assert!(!must_leave(&pod(owned("DaemonSet"))));
        assert!(!must_leave(&pod(json!({"status": {"phase": "Succeeded"}}))));
        let mirror = json!({"metadata": {"annotations": {"kubernetes.io/config.mirror": "x"}}});
        assert!(!must_leave(&pod(mirror)));
    }
}
