//! How resources relate to each other: which pods belong to one, and which
//! other resources it refers to.

use k8s_openapi::api::core::v1::{Pod, Service, ServicePort};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::LabelSelector;
use k8s_openapi::apimachinery::pkg::util::intstr::IntOrString;
use kube::api::{Api, ListParams};
use kube::{Client, ResourceExt};
use serde_json::Value;

use anyhow::{anyhow, bail, Result};

use crate::manifest::explain;

fn text<'a>(object: &'a Value, path: &str) -> &'a str {
    object
        .pointer(path)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// A set of resources that belong to another one.
#[derive(Clone, Debug, PartialEq)]
pub enum Members {
    /// In this namespace, with matching labels.
    Selected(String, LabelSelector),
    /// Those with this owner, by UID.
    OwnedBy(String),
    /// Pods on this node.
    OnNode(String),
    /// Pods that use this claim: namespace and name.
    UsingClaim(String, String),
}

fn selector_matches(selector: &LabelSelector, labels: &Value) -> bool {
    let label = |key: &str| labels.get(key).and_then(Value::as_str);
    let equal = selector.match_labels.iter().flatten();
    let rules = selector.match_expressions.iter().flatten();
    equal
        .into_iter()
        .all(|(key, value)| label(key) == Some(value))
        && rules.into_iter().all(|rule| {
            let listed = |value: &str| rule.values.iter().flatten().any(|v| v == value);
            let found = label(&rule.key);
            match rule.operator.as_str() {
                "In" => found.is_some_and(listed),
                "NotIn" => !found.is_some_and(listed),
                "Exists" => found.is_some(),
                "DoesNotExist" => found.is_none(),
                _ => false,
            }
        })
}

impl Members {
    pub fn contains(&self, object: &Value) -> bool {
        let namespace = text(object, "/metadata/namespace");
        match self {
            Members::Selected(ns, selector) => {
                ns == namespace && selector_matches(selector, &object["metadata"]["labels"])
            }
            Members::OwnedBy(uid) => object["metadata"]["ownerReferences"]
                .as_array()
                .is_some_and(|owners| owners.iter().any(|o| o["uid"] == **uid)),
            Members::OnNode(node) => text(object, "/spec/nodeName") == node,
            Members::UsingClaim(ns, claim) => {
                ns == namespace
                    && object["spec"]["volumes"].as_array().is_some_and(|all| {
                        all.iter()
                            .any(|v| text(v, "/persistentVolumeClaim/claimName") == claim)
                    })
            }
        }
    }
}

/// The pods of a workload, Service, claim or node. `None` for other kinds, and
/// for a Service without a selector.
pub fn pods_of(group: &str, kind: &str, object: &Value) -> Option<Members> {
    let namespace = text(object, "/metadata/namespace").to_string();
    let name = text(object, "/metadata/name").to_string();
    let selector = &object["spec"]["selector"];
    match (group, kind) {
        ("apps", "Deployment" | "StatefulSet" | "DaemonSet" | "ReplicaSet") | ("batch", "Job") => {
            let selector: LabelSelector = serde_json::from_value(selector.clone()).ok()?;
            Some(Members::Selected(namespace, selector))
        }
        ("", "Service") => {
            let labels: std::collections::BTreeMap<String, String> =
                serde_json::from_value(selector.clone()).ok()?;
            (!labels.is_empty()).then(|| {
                let selector = LabelSelector {
                    match_labels: Some(labels),
                    ..Default::default()
                };
                Members::Selected(namespace, selector)
            })
        }
        ("", "PersistentVolumeClaim") => Some(Members::UsingClaim(namespace, name)),
        ("", "Node") => Some(Members::OnNode(name)),
        _ => None,
    }
}

/// The Jobs of a CronJob or the ReplicaSets of a Deployment.
pub fn owned_by(object: &Value) -> Option<Members> {
    let uid = text(object, "/metadata/uid");
    (!uid.is_empty()).then(|| Members::OwnedBy(uid.to_string()))
}

/// A resource that another one refers to.
#[derive(Clone, Debug, PartialEq)]
pub struct Reference {
    pub group: String,
    pub kind: String,
    /// The namespace to look in. Not used if the kind is cluster-scoped.
    pub namespace: String,
    pub name: String,
}

fn group_of(api_version: &str) -> &str {
    api_version.rsplit_once('/').map_or("", |(group, _)| group)
}

/// Group and kind of what an ExternalSecret creates. That is a Secret, unless
/// it names something else.
pub(crate) fn external_secret_target(object: &Value) -> (String, String) {
    let manifest = &object["spec"]["target"]["manifest"];
    match text(manifest, "/kind") {
        "" => (String::new(), "Secret".to_string()),
        kind => (
            group_of(text(manifest, "/apiVersion")).to_string(),
            kind.to_string(),
        ),
    }
}

/// What made this object and looks after it.
pub fn controller(object: &Value) -> Option<Reference> {
    let owners = object["metadata"]["ownerReferences"].as_array()?;
    let owner = owners.iter().find(|owner| owner["controller"] == true)?;
    Some(Reference {
        group: group_of(text(owner, "/apiVersion")).to_string(),
        kind: text(owner, "/kind").to_string(),
        namespace: text(object, "/metadata/namespace").to_string(),
        name: text(owner, "/name").to_string(),
    })
}

/// The resources that this one refers to, its controller first.
pub fn references(group: &str, kind: &str, object: &Value) -> Vec<Reference> {
    let namespace = text(object, "/metadata/namespace");
    let mut found: Vec<Reference> = Vec::new();
    let mut add = |group: &str, kind: &str, namespace: &str, name: &str| {
        let reference = Reference {
            group: group.to_string(),
            kind: kind.to_string(),
            namespace: namespace.to_string(),
            name: name.to_string(),
        };
        if !kind.is_empty() && !name.is_empty() && !found.contains(&reference) {
            found.push(reference);
        }
    };
    // `{kind, name}`, in the group or with the defaults of the field.
    let or = |value: &str, default: &str| {
        let value = if value.is_empty() { default } else { value };
        value.to_string()
    };

    if let Some(owner) = controller(object) {
        add(&owner.group, &owner.kind, namespace, &owner.name);
    }

    let spec = &object["spec"];
    match (group, kind) {
        ("", "Pod") => add("", "Node", "", text(spec, "/nodeName")),
        ("", "PersistentVolumeClaim") => {
            add("", "PersistentVolume", "", text(spec, "/volumeName"));
        }
        ("", "PersistentVolume") => {
            let claim = &spec["claimRef"];
            let namespace = text(claim, "/namespace");
            add("", "PersistentVolumeClaim", namespace, text(claim, "/name"));
        }
        ("", "Event") => {
            let on = &object["involvedObject"];
            let group = group_of(text(on, "/apiVersion"));
            add(
                group,
                text(on, "/kind"),
                text(on, "/namespace"),
                text(on, "/name"),
            );
        }
        ("autoscaling", "HorizontalPodAutoscaler") => {
            let target = &spec["scaleTargetRef"];
            let group = group_of(text(target, "/apiVersion"));
            add(
                group,
                text(target, "/kind"),
                namespace,
                text(target, "/name"),
            );
        }
        ("networking.k8s.io", "Ingress") => {
            add(
                "",
                "Service",
                namespace,
                text(spec, "/defaultBackend/service/name"),
            );
            for rule in spec["rules"].as_array().into_iter().flatten() {
                for path in rule["http"]["paths"].as_array().into_iter().flatten() {
                    add(
                        "",
                        "Service",
                        namespace,
                        text(path, "/backend/service/name"),
                    );
                }
            }
        }
        ("external-secrets.io", "ExternalSecret") => {
            let target = or(text(spec, "/target/name"), text(object, "/metadata/name"));
            let (target_group, target_kind) = external_secret_target(object);
            // Creating the Secret can be turned off, or be up to someone else.
            if text(spec, "/target/creationPolicy") != "None" {
                add(&target_group, &target_kind, namespace, &target);
            }
            let store = &spec["secretStoreRef"];
            let kind = or(text(store, "/kind"), "SecretStore");
            add(group, &kind, namespace, text(store, "/name"));
        }
        _ if group.ends_with(".toolkit.fluxcd.io") => {
            for path in ["/sourceRef", "/chart/spec/sourceRef", "/chartRef"] {
                let Some(source) = spec.pointer(path) else {
                    continue;
                };
                let namespace = or(text(source, "/namespace"), namespace);
                let (kind, name) = (text(source, "/kind"), text(source, "/name"));
                add("source.toolkit.fluxcd.io", kind, &namespace, name);
            }
        }
        _ => {}
    }
    found
}

// ------------------------------------------------------------ addresses ---

/// The web addresses of an Ingress. Only plain host names and paths are used:
/// the text comes from the cluster and ends up in the browser.
pub fn ingress_urls(ingress: &Value) -> Vec<String> {
    let spec = &ingress["spec"];
    let tls: Vec<&str> = spec["tls"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|entry| entry["hosts"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    let covered = |host: &str| {
        tls.iter().any(|name| {
            let parent = host.split_once('.').map(|(_, parent)| parent);
            *name == host || (parent.is_some() && name.strip_prefix("*.") == parent)
        })
    };
    let mut urls = Vec::new();
    for rule in spec["rules"].as_array().into_iter().flatten() {
        let host = text(rule, "/host");
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.');
        if host.is_empty() || !host.chars().all(plain) || !host.starts_with(char::is_alphanumeric) {
            continue;
        }
        let scheme = if covered(host) { "https" } else { "http" };
        let paths = rule["http"]["paths"].as_array();
        let mut added = false;
        for path in paths.into_iter().flatten() {
            let path_text = text(path, "/path");
            let plain = |c: char| c.is_ascii_alphanumeric() || "/-._~".contains(c);
            // Some controllers use regular expressions here.
            if path_text.starts_with('/') && path_text.chars().all(plain) {
                urls.push(format!("{scheme}://{host}{path_text}"));
                added = true;
            }
        }
        if !added {
            urls.push(format!("{scheme}://{host}/"));
        }
    }
    let mut seen = std::collections::HashSet::new();
    urls.retain(|url| seen.insert(url.clone()));
    urls
}

// ----------------------------------------------------------------- pods ---

fn is_ready(pod: &Pod) -> bool {
    pod.status
        .iter()
        .flat_map(|s| s.conditions.iter().flatten())
        .any(|c| c.type_ == "Ready" && c.status == "True")
}

/// The pod to use when one of several will do: ready before running before any
/// other, and one that is not about to go away.
fn best_pod(pods: Vec<Pod>) -> Option<Pod> {
    pods.into_iter().max_by_key(|pod| {
        let running = pod.status.as_ref().and_then(|s| s.phase.as_deref()) == Some("Running");
        (
            pod.metadata.deletion_timestamp.is_none(),
            is_ready(pod),
            running,
        )
    })
}

/// One of the pods of a workload or Service, see [`best_pod`].
pub async fn one_pod_of(client: &Client, group: &str, kind: &str, object: &Value) -> Result<Pod> {
    let name = text(object, "/metadata/name");
    let Some(members) = pods_of(group, kind, object) else {
        bail!("{kind} {name} does not select any pods");
    };
    let pods: Api<Pod> = Api::namespaced(client.clone(), text(object, "/metadata/namespace"));
    let list = pods.list(&ListParams::default()).await.map_err(explain)?;
    let own = list
        .items
        .into_iter()
        .filter(|pod| serde_json::to_value(pod).is_ok_and(|pod| members.contains(&pod)))
        .collect();
    best_pod(own).ok_or_else(|| anyhow!("{kind} {name} has no pods"))
}

/// The TCP ports of a Service. Others cannot be forwarded.
pub fn service_ports(service: &Value) -> Vec<ServicePort> {
    let service: Option<Service> = serde_json::from_value(service.clone()).ok();
    service
        .and_then(|s| s.spec)
        .and_then(|s| s.ports)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.protocol.as_deref().unwrap_or("TCP") == "TCP")
        .collect()
}

/// The port of `pod` that a Service port leads to.
pub fn pod_port(pod: &Pod, port: &ServicePort) -> Option<u16> {
    let number = match &port.target_port {
        None => port.port,
        Some(IntOrString::Int(number)) => *number,
        Some(IntOrString::String(name)) => {
            let containers = &pod.spec.as_ref()?.containers;
            let mut ports = containers.iter().flat_map(|c| c.ports.iter().flatten());
            let named = ports.find(|p| p.name.as_ref() == Some(name))?;
            named.container_port
        }
    };
    u16::try_from(number).ok().filter(|port| *port > 0)
}

/// Namespace and name of a pod.
pub fn pod_id(pod: &Pod) -> (String, String) {
    (pod.namespace().unwrap_or_default(), pod.name_any())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn pods_are_found_by_selector_node_and_claim() {
        let pod = json!({
            "metadata": {"namespace": "shop", "labels": {"app": "web", "tier": "front"}},
            "spec": {"nodeName": "n1",
                "volumes": [{"persistentVolumeClaim": {"claimName": "data"}}]}
        });
        let belongs = |group: &str, kind: &str, object: Value| {
            pods_of(group, kind, &object).map(|members| members.contains(&pod))
        };
        let web = |ns: &str, selector: Value| json!({"metadata": {"namespace": ns, "name": "x"}, "spec": {"selector": selector}});
        let labels = json!({"matchLabels": {"app": "web"}});
        assert_eq!(
            belongs("apps", "Deployment", web("shop", labels.clone())),
            Some(true)
        );
        assert_eq!(
            belongs("apps", "Deployment", web("other", labels)),
            Some(false)
        );
        for (rule, expected) in [
            (
                json!({"key": "tier", "operator": "In", "values": ["front", "x"]}),
                true,
            ),
            (
                json!({"key": "tier", "operator": "NotIn", "values": ["front"]}),
                false,
            ),
            (
                json!({"key": "none", "operator": "NotIn", "values": ["x"]}),
                true,
            ),
            (json!({"key": "tier", "operator": "Exists"}), true),
            (json!({"key": "tier", "operator": "DoesNotExist"}), false),
        ] {
            let selector = json!({"matchLabels": {"app": "web"}, "matchExpressions": [rule]});
            assert_eq!(
                belongs("apps", "DaemonSet", web("shop", selector)),
                Some(expected),
                "{rule}"
            );
        }
        assert_eq!(
            belongs("", "Service", web("shop", json!({"app": "web"}))),
            Some(true)
        );
        assert_eq!(belongs("", "Service", web("shop", Value::Null)), None);
        assert_eq!(belongs("", "Service", web("shop", json!({}))), None);
        let named = |ns: &str, name: &str| json!({"metadata": {"namespace": ns, "name": name}});
        assert_eq!(belongs("", "Node", named("", "n1")), Some(true));
        assert_eq!(belongs("", "Node", named("", "n2")), Some(false));
        let claim = "PersistentVolumeClaim";
        assert_eq!(belongs("", claim, named("shop", "data")), Some(true));
        assert_eq!(belongs("", claim, named("other", "data")), Some(false));
        assert_eq!(belongs("", "ConfigMap", named("shop", "data")), None);
    }

    #[test]
    fn references_lead_to_the_right_kind_and_namespace() {
        let found = |group: &str, kind: &str, object: Value| -> Vec<String> {
            references(group, kind, &object)
                .iter()
                .map(|r| format!("{}/{} {}/{}", r.group, r.kind, r.namespace, r.name))
                .collect()
        };
        let pod = json!({
            "metadata": {"namespace": "shop", "ownerReferences": [
                {"apiVersion": "example.io/v1", "kind": "Other", "name": "o"},
                {"apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "web-1", "controller": true}
            ]},
            "spec": {"nodeName": "n1"}
        });
        assert_eq!(
            found("", "Pod", pod),
            ["apps/ReplicaSet shop/web-1", "/Node /n1"]
        );
        assert!(found(
            "",
            "Pod",
            json!({"metadata": {"namespace": "a"}, "spec": {}})
        )
        .is_empty());

        let ingress = json!({"metadata": {"namespace": "shop"}, "spec": {"rules": [
            {"http": {"paths": [{"backend": {"service": {"name": "a"}}}, {"backend": {"service": {"name": "a"}}}]}},
            {"http": {"paths": [{"backend": {"service": {"name": "b"}}}]}}
        ]}});
        assert_eq!(
            found("networking.k8s.io", "Ingress", ingress),
            ["/Service shop/a", "/Service shop/b"]
        );
        let event = json!({"involvedObject":
            {"apiVersion": "apps/v1", "kind": "Deployment", "namespace": "x", "name": "d"}});
        assert_eq!(found("", "Event", event), ["apps/Deployment x/d"]);

        let secret = |spec: Value| {
            let object = json!({"metadata": {"namespace": "a", "name": "db"}, "spec": spec});
            found("external-secrets.io", "ExternalSecret", object)
        };
        assert_eq!(
            secret(json!({"secretStoreRef": {"name": "vault"}})),
            ["/Secret a/db", "external-secrets.io/SecretStore a/vault"]
        );
        assert_eq!(
            secret(json!({"target": {"name": "t", "creationPolicy": "None"},
                "secretStoreRef": {"name": "v", "kind": "ClusterSecretStore"}})),
            ["external-secrets.io/ClusterSecretStore a/v"]
        );
        assert_eq!(
            secret(json!({"secretStoreRef": {"name": "v"},
                "target": {"manifest": {"apiVersion": "v1", "kind": "ConfigMap"}}})),
            ["/ConfigMap a/db", "external-secrets.io/SecretStore a/v"]
        );
        let release = json!({"metadata": {"namespace": "a"}, "spec": {"chart": {"spec":
            {"sourceRef": {"kind": "HelmRepository", "name": "r", "namespace": "flux-system"}}}}});
        assert_eq!(
            found("helm.toolkit.fluxcd.io", "HelmRelease", release),
            ["source.toolkit.fluxcd.io/HelmRepository flux-system/r"]
        );
    }

    #[test]
    fn ingress_addresses_are_plain_web_addresses() {
        let rule =
            |host: &str, path: &str| json!({"host": host, "http": {"paths": [{"path": path}]}});
        let ingress = json!({"spec": {
            "tls": [{"hosts": ["shop.example.com", "*.apps.example.com"]}],
            "rules": [
                rule("shop.example.com", "/"),
                rule("shop.example.com", "/"),
                rule("a.apps.example.com", "/api(/|$)(.*)"),
                rule("plain.example.com", "/docs"),
                rule("*.example.com", "/"),
                rule("x\" & calc", "/"),
                rule("-flag.example.com", "/"),
                {"http": {"paths": [{"path": "/"}]}},
                {"host": "bare.example.com"}
            ]
        }});
        assert_eq!(
            ingress_urls(&ingress),
            [
                "https://shop.example.com/",
                "https://a.apps.example.com/",
                "http://plain.example.com/docs",
                "http://bare.example.com/",
            ]
        );
        assert!(ingress_urls(&json!({})).is_empty());
    }

    #[test]
    fn a_service_port_leads_to_the_port_of_the_pod() {
        let service = json!({"spec": {"ports": [
            {"port": 80, "targetPort": "http"},
            {"port": 81, "targetPort": 8081, "protocol": "TCP"},
            {"port": 82},
            {"port": 83, "targetPort": "missing"},
            {"port": 53, "protocol": "UDP"}
        ]}});
        let pod: Pod = from(json!({"spec": {"containers": [
            {"name": "a", "ports": [{"containerPort": 9000, "name": "metrics"}]},
            {"name": "b", "ports": [{"containerPort": 8080, "name": "http"}]}
        ]}}));
        let ports: Vec<Option<u16>> = service_ports(&service)
            .iter()
            .map(|port| pod_port(&pod, port))
            .collect();
        assert_eq!(ports, [Some(8080), Some(8081), Some(82), None]);
    }

    #[test]
    fn a_ready_pod_is_preferred() {
        let pod = |name: &str, phase: &str, ready: &str, leaving: bool| -> Pod {
            let mut pod = json!({"metadata": {"name": name}, "status": {"phase": phase,
                "conditions": [{"type": "Ready", "status": ready}]}});
            if leaving {
                pod["metadata"]["deletionTimestamp"] = json!("2026-01-01T00:00:00Z");
            }
            from(pod)
        };
        let pods = vec![
            pod("leaving", "Running", "True", true),
            pod("pending", "Pending", "False", false),
            pod("good", "Running", "True", false),
            pod("starting", "Running", "False", false),
        ];
        assert_eq!(best_pod(pods).unwrap().name_any(), "good");
        assert!(best_pod(Vec::new()).is_none());
    }
}
