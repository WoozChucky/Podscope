//! Experimental host-side grants and one-shot worker supervision.
//!
//! The desktop must create a session only after user approval, bind it to a
//! verified worker identity and cancel outstanding work on revocation. These
//! checks are not a substitute for sandboxing, RBAC or response redaction.

use std::collections::HashSet;
use tokio::sync::watch;

mod job;
pub mod projection;
pub mod worker;

use podscope_plugin_api::{Manifest, Permission, ResourceScope};
use semver::Version;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrantError {
    InvalidManifest(String),
    InvalidCluster,
    DuplicateGrant,
    UndeclaredPermission,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denied {
    Revoked,
    WrongCluster,
    ForbiddenResource,
    NotGranted,
}

/// The host associates this value with a worker through a private channel;
/// no plugin-provided ID in a request is used to select the session.
#[derive(Clone)]
pub struct PluginSession {
    plugin_id: String,
    cluster: String,
    grants: Vec<Permission>,
    revoked: watch::Sender<bool>,
}

/// The only supported request types at this stage are reads. This data does
/// not itself contain a plugin identity and cannot authorize a request.
#[derive(Clone, Copy, Debug)]
pub struct ReadRequest<'a> {
    pub cluster: &'a str,
    pub group: &'a str,
    pub resource: &'a str,
    /// None means a cluster-scoped resource, not all namespaces.
    pub namespace: Option<&'a str>,
}

impl PluginSession {
    /// Create a session after the user approves the selected, declared grants.
    /// The caller must bind `cluster` to the actual live connection identity.
    pub fn after_user_approval(
        manifest: &Manifest,
        host_api: &Version,
        cluster: &str,
        grants: Vec<Permission>,
    ) -> Result<Self, GrantError> {
        manifest
            .validate(host_api)
            .map_err(GrantError::InvalidManifest)?;
        if cluster.trim().is_empty()
            || cluster.len() > 1024
            || cluster.chars().any(char::is_control)
        {
            return Err(GrantError::InvalidCluster);
        }
        let mut unique = HashSet::new();
        for grant in &grants {
            if !unique.insert(grant) {
                return Err(GrantError::DuplicateGrant);
            }
            if !manifest.permissions.contains(grant) {
                return Err(GrantError::UndeclaredPermission);
            }
        }
        Ok(Self {
            plugin_id: manifest.id.clone(),
            cluster: cluster.to_owned(),
            grants,
            revoked: watch::channel(false).0,
        })
    }

    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    /// Invalidate this session and notify its in-flight worker calls.
    pub fn revoke(&self) {
        self.revoked.send_replace(true);
    }

    pub fn is_revoked(&self) -> bool {
        *self.revoked.borrow()
    }

    async fn revoked(&self) {
        let mut receiver = self.revoked.subscribe();
        loop {
            if *receiver.borrow_and_update() {
                return;
            }
            if receiver.changed().await.is_err() {
                return;
            }
        }
    }

    pub fn authorize_read(&self, request: ReadRequest<'_>) -> Result<(), Denied> {
        if self.is_revoked() {
            return Err(Denied::Revoked);
        }
        if request.cluster != self.cluster {
            return Err(Denied::WrongCluster);
        }
        if request.resource.eq_ignore_ascii_case("secrets") {
            return Err(Denied::ForbiddenResource);
        }
        let allowed = self.grants.iter().any(|grant| match grant {
            Permission::ReadResource {
                group,
                resource,
                scope,
            } if group == request.group && resource == request.resource => {
                match (scope, request.namespace) {
                    (ResourceScope::Cluster, None) => true,
                    (ResourceScope::Namespaces { names }, Some(namespace)) => {
                        names.iter().any(|name| name == namespace)
                    }
                    _ => false,
                }
            }
            _ => false,
        });
        if allowed {
            Ok(())
        } else {
            Err(Denied::NotGranted)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use podscope_plugin_api::parse_manifest;
    use serde_json::json;

    fn manifest() -> Manifest {
        let value = json!({
            "id":"example.viewer", "publisher":"example", "name":"Viewer",
            "description":"Read-only view", "version":"1.0.0",
            "api":{"min":"0.1.0", "max":"0.1.0"},
            "permissions":[
                {"type":"read-resource", "group":"", "resource":"pods",
                 "scope":{"type":"namespaces", "names":["default"]}},
                {"type":"read-resource", "group":"", "resource":"nodes",
                 "scope":{"type":"cluster"}}
            ],
            "contributions":[]
        });
        parse_manifest(&serde_json::to_vec(&value).unwrap(), &Version::new(0, 1, 0)).unwrap()
    }

    fn request<'a>(
        cluster: &'a str,
        resource: &'a str,
        namespace: Option<&'a str>,
    ) -> ReadRequest<'a> {
        ReadRequest {
            cluster,
            group: "",
            resource,
            namespace,
        }
    }

    #[test]
    fn exact_user_grants_do_not_extend_to_other_scopes_or_clusters() {
        let manifest = manifest();
        let session = PluginSession::after_user_approval(
            &manifest,
            &Version::new(0, 1, 0),
            "cluster-a",
            manifest.permissions.clone(),
        )
        .unwrap();
        assert_eq!(
            session.authorize_read(request("cluster-a", "pods", Some("default"))),
            Ok(())
        );
        assert_eq!(
            session.authorize_read(request("cluster-a", "nodes", None)),
            Ok(())
        );
        assert_eq!(
            session.authorize_read(request("cluster-b", "pods", Some("default"))),
            Err(Denied::WrongCluster)
        );
        assert_eq!(
            session.authorize_read(request("cluster-a", "pods", None)),
            Err(Denied::NotGranted)
        );
        assert_eq!(
            session.authorize_read(request("cluster-a", "pods", Some("other"))),
            Err(Denied::NotGranted)
        );
        assert_eq!(
            session.authorize_read(request("cluster-a", "nodes", Some("default"))),
            Err(Denied::NotGranted)
        );
        assert_eq!(
            session.authorize_read(request("cluster-a", "secrets", Some("default"))),
            Err(Denied::ForbiddenResource)
        );
        assert_eq!(
            session.authorize_read(ReadRequest {
                group: "other.example",
                ..request("cluster-a", "pods", Some("default"))
            }),
            Err(Denied::NotGranted)
        );
    }

    #[tokio::test]
    async fn revoked_sessions_notify_existing_and_late_waiters() {
        let manifest = manifest();
        let session = PluginSession::after_user_approval(
            &manifest,
            &Version::new(0, 1, 0),
            "cluster-a",
            vec![],
        )
        .unwrap();
        let waiter_session = session.clone();
        let waiter = tokio::spawn(async move { waiter_session.revoked().await });
        tokio::task::yield_now().await;
        session.revoke();
        tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), session.revoked())
            .await
            .unwrap();
    }

    #[test]
    fn independent_sessions_do_not_share_grants_or_revocation() {
        let manifest = manifest();
        let api = Version::new(0, 1, 0);
        let first = PluginSession::after_user_approval(
            &manifest,
            &api,
            "cluster-a",
            manifest.permissions.clone(),
        )
        .unwrap();
        let second =
            PluginSession::after_user_approval(&manifest, &api, "cluster-a", vec![]).unwrap();
        let other_cluster = PluginSession::after_user_approval(
            &manifest,
            &api,
            "cluster-b",
            manifest.permissions.clone(),
        )
        .unwrap();
        let mut other_manifest = manifest.clone();
        other_manifest.id = "another.viewer".into();
        other_manifest.publisher = "another".into();
        let other_plugin = PluginSession::after_user_approval(
            &other_manifest,
            &api,
            "cluster-a",
            other_manifest.permissions.clone(),
        )
        .unwrap();
        let pods_a = || request("cluster-a", "pods", Some("default"));
        assert_eq!(first.authorize_read(pods_a()), Ok(()));
        assert_eq!(second.authorize_read(pods_a()), Err(Denied::NotGranted));
        assert_eq!(
            other_cluster.authorize_read(pods_a()),
            Err(Denied::WrongCluster)
        );
        first.revoke();
        assert_eq!(first.authorize_read(pods_a()), Err(Denied::Revoked));
        assert_eq!(second.authorize_read(pods_a()), Err(Denied::NotGranted));
        assert_eq!(other_plugin.authorize_read(pods_a()), Ok(()));
        assert_eq!(
            other_cluster.authorize_read(request("cluster-b", "pods", Some("default"))),
            Ok(())
        );
    }

    #[test]
    fn grants_are_subset_only_and_revocation_affects_all_clones() {
        let manifest = manifest();
        let session = PluginSession::after_user_approval(
            &manifest,
            &Version::new(0, 1, 0),
            "cluster-a",
            vec![manifest.permissions[0].clone()],
        )
        .unwrap();
        assert_eq!(
            session.authorize_read(request("cluster-a", "nodes", None)),
            Err(Denied::NotGranted)
        );
        let clone = session.clone();
        session.revoke();
        assert_eq!(
            clone.authorize_read(request("cluster-a", "pods", Some("default"))),
            Err(Denied::Revoked)
        );

        let undeclared = Permission::ReadResource {
            group: "".into(),
            resource: "configmaps".into(),
            scope: ResourceScope::Cluster,
        };
        assert!(matches!(
            PluginSession::after_user_approval(
                &manifest,
                &Version::new(0, 1, 0),
                "cluster-a",
                vec![undeclared]
            ),
            Err(GrantError::UndeclaredPermission)
        ));
        assert!(matches!(
            PluginSession::after_user_approval(
                &manifest,
                &Version::new(0, 1, 0),
                "cluster-a",
                vec![
                    manifest.permissions[0].clone(),
                    manifest.permissions[0].clone()
                ]
            ),
            Err(GrantError::DuplicateGrant)
        ));
    }
}
