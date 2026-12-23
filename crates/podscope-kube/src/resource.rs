//! Resource identities understood by Kubernetes list and watch services.
//!
//! Desktop-only destinations (dashboards, terminals, integrations) do not
//! have a resource identity and cannot accidentally target a Pod.

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ResourceKind {
    Pods,
    Deployments,
    StatefulSets,
    DaemonSets,
    ReplicaSets,
    Jobs,
    CronJobs,
    HPAs,
    ConfigMaps,
    Secrets,
    Services,
    Ingresses,
    PersistentVolumes,
    PersistentVolumeClaims,
    Nodes,
    Events,
    /// A discovered `group/version/Kind` or core `version/Kind` identity.
    Generic(String),
}
