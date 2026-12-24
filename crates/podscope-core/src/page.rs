//! The pages of the navigator.

use crate::eso::EsoView;
use crate::flux::FluxView;

/// Navigator pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page {
    Overview,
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
    Metrics,
    CostMonitoring,
    HelmReleases,
    PortForwards,
    /// One page of the Flux section (dashboard or a single CRD kind).
    Flux(FluxView),
    /// One page of the External Secrets subgroup (dashboard or a kind
    /// list), shown when the cluster has the ESO CRDs.
    ExternalSecrets(EsoView),
    /// A discovery-driven page: the id of a [`crate::discovery::NavEntry`]
    /// (`group/version/Kind`, core group without the group part). Covers
    /// every listable kind without a dedicated page, CRDs included.
    Generic(String),
}

impl Page {
    /// Resource services reject desktop-only pages rather than guessing a kind.
    pub fn resource_kind(&self) -> Option<podscope_kube::ResourceKind> {
        use podscope_kube::ResourceKind as R;
        Some(match self {
            Self::Pods => R::Pods,
            Self::Deployments => R::Deployments,
            Self::StatefulSets => R::StatefulSets,
            Self::DaemonSets => R::DaemonSets,
            Self::ReplicaSets => R::ReplicaSets,
            Self::Jobs => R::Jobs,
            Self::CronJobs => R::CronJobs,
            Self::HPAs => R::HPAs,
            Self::ConfigMaps => R::ConfigMaps,
            Self::Secrets => R::Secrets,
            Self::Services => R::Services,
            Self::Ingresses => R::Ingresses,
            Self::PersistentVolumes => R::PersistentVolumes,
            Self::PersistentVolumeClaims => R::PersistentVolumeClaims,
            Self::Nodes => R::Nodes,
            Self::Events => R::Events,
            Self::Generic(id) => R::Generic(id.clone()),
            _ => return None,
        })
    }

    pub fn title(&self) -> String {
        use Page::*;
        let static_title: &'static str = match self {
            Overview => "Overview",
            Pods => "Pods",
            Deployments => "Deployments",
            StatefulSets => "StatefulSets",
            DaemonSets => "DaemonSets",
            ReplicaSets => "ReplicaSets",
            Jobs => "Jobs",
            CronJobs => "CronJobs",
            HPAs => "HPAs",
            ConfigMaps => "ConfigMaps",
            Secrets => "Secrets",
            Services => "Services",
            Ingresses => "Ingresses",
            PersistentVolumes => "PersistentVolumes",
            PersistentVolumeClaims => "PersistentVolumeClaims",
            Nodes => "Nodes",
            Events => "Events",
            Metrics => "Metrics",
            CostMonitoring => "Cost Monitoring",
            HelmReleases => "Helm Releases",
            PortForwards => "Port Forwards",
            Flux(v) => v.title(),
            ExternalSecrets(v) => v.title(),
            // Generic IDs include the kind, independently of any cluster cache.
            Generic(id) => {
                return crate::discovery::plural(&crate::discovery::parse_gvk(id).2);
            }
        };
        static_title.to_string()
    }
}

impl From<podscope_kube::ResourceKind> for Page {
    fn from(kind: podscope_kube::ResourceKind) -> Self {
        use podscope_kube::ResourceKind as R;
        match kind {
            R::Pods => Self::Pods,
            R::Deployments => Self::Deployments,
            R::StatefulSets => Self::StatefulSets,
            R::DaemonSets => Self::DaemonSets,
            R::ReplicaSets => Self::ReplicaSets,
            R::Jobs => Self::Jobs,
            R::CronJobs => Self::CronJobs,
            R::HPAs => Self::HPAs,
            R::ConfigMaps => Self::ConfigMaps,
            R::Secrets => Self::Secrets,
            R::Services => Self::Services,
            R::Ingresses => Self::Ingresses,
            R::PersistentVolumes => Self::PersistentVolumes,
            R::PersistentVolumeClaims => Self::PersistentVolumeClaims,
            R::Nodes => Self::Nodes,
            R::Events => Self::Events,
            R::Generic(id) => Self::Generic(id),
        }
    }
}
