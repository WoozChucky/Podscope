//! Which stores an ExternalSecret reads from, what it writes, and which
//! Secrets a pod uses.
//!
//! References:
//! - <https://external-secrets.io/latest/api/externalsecret/>
//! - <https://kubernetes.io/docs/concepts/configuration/secret/#using-a-secret>

use std::collections::BTreeSet;

use k8s_openapi::api::core::v1::{EnvFromSource, EnvVar, Pod, Volume};
use kube::api::DynamicObject;
use serde_json::Value;

/// Identity of a SecretStore or ClusterSecretStore. The kind is part of it:
/// both kinds can have a store of the same name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StoreRef {
    pub kind: &'static str,
    /// Empty for a ClusterSecretStore.
    pub namespace: String,
    pub name: String,
}

impl StoreRef {
    /// Reads a `storeRef`. Without a name it is only the empty object the API
    /// server keeps for ExternalSecrets that do not use the field.
    fn read(reference: &Value, namespace: &str) -> Option<Self> {
        let name = reference["name"].as_str().filter(|name| !name.is_empty())?;
        let cluster_wide = reference["kind"] == "ClusterSecretStore";
        Some(Self {
            kind: if cluster_wide {
                "ClusterSecretStore"
            } else {
                "SecretStore"
            },
            namespace: if cluster_wide { "" } else { namespace }.to_string(),
            name: name.to_string(),
        })
    }
}

/// "SecretStore/name": within one ExternalSecret the namespace is clear.
impl std::fmt::Display for StoreRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.kind, self.name)
    }
}

/// The stores an ExternalSecret reads from, each once, in spec order.
pub fn stores_of(external_secret: &DynamicObject) -> Vec<StoreRef> {
    let spec = &external_secret.data["spec"];
    let namespace = external_secret
        .metadata
        .namespace
        .as_deref()
        .unwrap_or_default();
    let overrides = ["data", "dataFrom"]
        .into_iter()
        .filter_map(|field| spec[field].as_array())
        .flatten()
        .map(|entry| &entry["sourceRef"]["storeRef"]);

    let mut stores = Vec::new();
    for reference in std::iter::once(&spec["secretStoreRef"]).chain(overrides) {
        if let Some(store) = StoreRef::read(reference, namespace) {
            if !stores.contains(&store) {
                stores.push(store);
            }
        }
    }
    stores
}

/// Kind and name of what an ExternalSecret writes.
pub fn target_of(external_secret: &DynamicObject) -> (String, String) {
    let target = &external_secret.data["spec"]["target"];
    let kind = target["manifest"]["kind"].as_str().unwrap_or("Secret");
    let name = target["name"]
        .as_str()
        .filter(|name| !name.is_empty())
        .or(external_secret.metadata.name.as_deref())
        .unwrap_or_default();
    (kind.to_string(), name.to_string())
}

/// Name of the Kubernetes Secret an ExternalSecret writes, if it writes one.
pub fn managed_secret(external_secret: &DynamicObject) -> Option<String> {
    let target = &external_secret.data["spec"]["target"];
    // Any manifest target is another kind: the operator rejects core Secrets
    // there.
    if target["manifest"].is_object() || target["creationPolicy"] == "None" {
        return None;
    }
    Some(target_of(external_secret).1)
}

/// Names of the Secrets a pod refers to, all in its own namespace.
pub fn secrets_used_by(pod: &Pod) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let Some(spec) = &pod.spec else {
        return names;
    };
    for container in spec
        .containers
        .iter()
        .chain(spec.init_containers.iter().flatten())
    {
        add_from_environment(&container.env, &container.env_from, &mut names);
    }
    for container in spec.ephemeral_containers.iter().flatten() {
        add_from_environment(&container.env, &container.env_from, &mut names);
    }
    for volume in spec.volumes.iter().flatten() {
        names.extend(secrets_of_volume(volume));
    }
    names.extend(
        spec.image_pull_secrets
            .iter()
            .flatten()
            .map(|r| r.name.clone()),
    );
    // Kubernetes allows references without a name.
    names.remove("");
    names
}

fn add_from_environment(
    env: &Option<Vec<EnvVar>>,
    env_from: &Option<Vec<EnvFromSource>>,
    names: &mut BTreeSet<String>,
) {
    let keys = env
        .iter()
        .flatten()
        .filter_map(|var| var.value_from.as_ref()?.secret_key_ref.as_ref())
        .map(|key| key.name.clone());
    let whole = env_from
        .iter()
        .flatten()
        .filter_map(|source| source.secret_ref.as_ref())
        .map(|secret| secret.name.clone());
    names.extend(keys.chain(whole));
}

fn secrets_of_volume(volume: &Volume) -> Vec<String> {
    let mut names = Vec::new();
    names.extend(volume.secret.as_ref().and_then(|v| v.secret_name.clone()));
    let projected = volume.projected.iter().flat_map(|v| v.sources.iter());
    names.extend(
        projected
            .flatten()
            .filter_map(|source| source.secret.as_ref())
            .map(|secret| secret.name.clone()),
    );
    names.extend(volume.azure_file.as_ref().map(|v| v.secret_name.clone()));

    // Credentials for mounting the storage.
    let credentials = [
        volume.cephfs.as_ref().map(|v| &v.secret_ref),
        volume.csi.as_ref().map(|v| &v.node_publish_secret_ref),
        volume.flex_volume.as_ref().map(|v| &v.secret_ref),
        volume.iscsi.as_ref().map(|v| &v.secret_ref),
        volume.rbd.as_ref().map(|v| &v.secret_ref),
        volume.storageos.as_ref().map(|v| &v.secret_ref),
    ];
    names.extend(
        credentials
            .into_iter()
            .flatten()
            .flatten()
            .map(|r| r.name.clone()),
    );
    names.extend(volume.scale_io.as_ref().map(|v| v.secret_ref.name.clone()));
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn external_secret(spec: Value) -> DynamicObject {
        serde_json::from_value(json!({
            "apiVersion": "external-secrets.io/v1",
            "kind": "ExternalSecret",
            "metadata": {"name": "db", "namespace": "shop"},
            "spec": spec
        }))
        .unwrap()
    }

    fn store(kind: &'static str, namespace: &str, name: &str) -> StoreRef {
        StoreRef {
            kind,
            namespace: namespace.into(),
            name: name.into(),
        }
    }

    #[test]
    fn stores_are_found_in_every_place_and_listed_once() {
        let object = external_secret(json!({
            "secretStoreRef": {"kind": "SecretStore", "name": "main"},
            "data": [
                {"secretKey": "a", "remoteRef": {"key": "a"}},
                {"secretKey": "b", "remoteRef": {"key": "b"},
                 "sourceRef": {"storeRef": {"kind": "ClusterSecretStore", "name": "shared"}}},
                {"secretKey": "c", "remoteRef": {"key": "c"},
                 "sourceRef": {"storeRef": {"name": "main"}}}
            ],
            "dataFrom": [
                {"extract": {"key": "all"},
                 "sourceRef": {"storeRef": {"kind": "SecretStore", "name": "extra"}}},
                {"find": {"name": {"regexp": ".*"}},
                 "sourceRef": {"storeRef": {"kind": "ClusterSecretStore", "name": "shared"}}},
                {"sourceRef": {"generatorRef": {
                    "apiVersion": "generators.external-secrets.io/v1alpha1",
                    "kind": "Password", "name": "random"
                }}}
            ]
        }));
        assert_eq!(
            stores_of(&object),
            [
                store("SecretStore", "shop", "main"),
                store("ClusterSecretStore", "", "shared"),
                store("SecretStore", "shop", "extra"),
            ]
        );
    }

    #[test]
    fn same_name_in_both_kinds_is_two_stores() {
        let object = external_secret(json!({
            "secretStoreRef": {"kind": "ClusterSecretStore", "name": "vault"},
            "dataFrom": [{"extract": {"key": "k"},
                "sourceRef": {"storeRef": {"kind": "SecretStore", "name": "vault"}}}]
        }));
        assert_eq!(
            stores_of(&object),
            [
                store("ClusterSecretStore", "", "vault"),
                store("SecretStore", "shop", "vault"),
            ]
        );
    }

    #[test]
    fn generator_only_secret_has_no_store() {
        let object = external_secret(json!({
            "secretStoreRef": {},
            "dataFrom": [{"sourceRef": {"generatorRef": {"kind": "Password", "name": "random"}}}]
        }));
        assert!(stores_of(&object).is_empty());
    }

    #[test]
    fn target_is_named_after_the_external_secret_by_default() {
        let object = external_secret(json!({"target": {"creationPolicy": "Owner"}}));
        assert_eq!(target_of(&object), ("Secret".into(), "db".into()));
        assert_eq!(managed_secret(&object).as_deref(), Some("db"));

        let object = external_secret(json!({"target": {"name": "db-login"}}));
        assert_eq!(managed_secret(&object).as_deref(), Some("db-login"));
    }

    #[test]
    fn other_target_kinds_and_no_creation_are_not_managed_secrets() {
        let object = external_secret(json!({"target": {
            "name": "settings", "manifest": {"apiVersion": "v1", "kind": "ConfigMap"}
        }}));
        assert_eq!(target_of(&object), ("ConfigMap".into(), "settings".into()));
        assert_eq!(managed_secret(&object), None);

        let object = external_secret(json!({"target": {"creationPolicy": "None"}}));
        assert_eq!(managed_secret(&object), None);
    }

    #[test]
    fn pod_secrets_are_found_in_every_place() {
        let container = |name: &str| {
            json!({
                "name": name,
                "env": [
                    {"name": "PLAIN", "value": "x"},
                    {"name": "MAP", "valueFrom": {"configMapKeyRef": {"name": "not-a-secret", "key": "k"}}},
                    {"name": "KEY", "valueFrom": {"secretKeyRef": {"name": format!("{name}-env"), "key": "k"}}}
                ],
                "envFrom": [
                    {"configMapRef": {"name": "not-a-secret"}},
                    {"secretRef": {"name": format!("{name}-env-from")}}
                ]
            })
        };
        let pod: Pod = serde_json::from_value(json!({
            "metadata": {"name": "api", "namespace": "shop"},
            "spec": {
                "containers": [container("main")],
                "initContainers": [container("init")],
                "ephemeralContainers": [container("debug")],
                "imagePullSecrets": [{"name": "registry"}],
                "volumes": [
                    {"name": "tmp", "emptyDir": {}},
                    {"name": "certs", "secret": {"secretName": "volume"}},
                    {"name": "all", "projected": {"sources": [
                        {"configMap": {"name": "not-a-secret"}},
                        {"secret": {"name": "projected"}}
                    ]}},
                    {"name": "csi", "csi": {"driver": "d", "nodePublishSecretRef": {"name": "csi"}}},
                    {"name": "share", "azureFile": {"shareName": "s", "secretName": "azure-file"}},
                    {"name": "block", "iscsi": {
                        "iqn": "i", "lun": 0, "targetPortal": "p", "secretRef": {"name": "iscsi"}
                    }}
                ]
            }
        }))
        .unwrap();
        let expected = [
            "azure-file",
            "csi",
            "debug-env",
            "debug-env-from",
            "init-env",
            "init-env-from",
            "iscsi",
            "main-env",
            "main-env-from",
            "projected",
            "registry",
            "volume",
        ];
        assert_eq!(
            secrets_used_by(&pod),
            expected.map(String::from).into_iter().collect()
        );
        assert!(secrets_used_by(&Pod::default()).is_empty());
    }
}
