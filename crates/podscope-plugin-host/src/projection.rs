//! Minimal read-only response projection for a future cluster broker.
//!
//! This module performs no API calls. It deliberately exposes only object
//! names and namespaces, not raw manifests, labels, annotations or status.

use podscope_plugin_api::MAX_UI_BYTES;
use serde::Serialize;
use serde_json::Value;

use crate::{Denied, PluginSession, ReadRequest};

const MAX_ITEMS: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ResourceIdentity {
    pub name: String,
    pub namespace: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectionError {
    Denied(Denied),
    TooManyItems,
    InvalidResource,
    ResponseTooLarge,
}

/// Project a single, already-scoped API response. Never use a plugin-provided
/// session or connection identity: the trusted host must bind both first.
pub fn project_resource_list(
    session: &PluginSession,
    request: ReadRequest<'_>,
    items: &[Value],
) -> Result<Vec<ResourceIdentity>, ProjectionError> {
    session
        .authorize_read(request)
        .map_err(ProjectionError::Denied)?;
    if items.len() > MAX_ITEMS {
        return Err(ProjectionError::TooManyItems);
    }
    let mut output = Vec::with_capacity(items.len());
    let mut total_bytes = 0usize;
    for item in items {
        let metadata = item
            .get("metadata")
            .and_then(Value::as_object)
            .ok_or(ProjectionError::InvalidResource)?;
        let name = metadata
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| {
                !name.is_empty() && name.len() <= 253 && !name.chars().any(char::is_control)
            })
            .ok_or(ProjectionError::InvalidResource)?;
        let namespace = match metadata.get("namespace") {
            None | Some(Value::Null) => None,
            Some(Value::String(namespace)) if !namespace.is_empty() => Some(namespace.as_str()),
            _ => return Err(ProjectionError::InvalidResource),
        };
        if namespace != request.namespace {
            return Err(ProjectionError::InvalidResource);
        }
        total_bytes = total_bytes.saturating_add(name.len() + namespace.map_or(0, str::len));
        if total_bytes > MAX_UI_BYTES {
            return Err(ProjectionError::ResponseTooLarge);
        }
        output.push(ResourceIdentity {
            name: name.to_owned(),
            namespace: namespace.map(str::to_owned),
        });
    }
    // The transport must still reject stale results if revocation races with
    // delivery after this check.
    session
        .authorize_read(request)
        .map_err(ProjectionError::Denied)?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use podscope_plugin_api::parse_manifest;
    use semver::Version;
    use serde_json::json;

    fn session() -> PluginSession {
        let manifest = json!({
            "id":"example.viewer", "publisher":"example", "name":"Viewer",
            "description":"Read-only view", "version":"1.0.0",
            "api":{"min":"0.1.0", "max":"0.1.0"},
            "permissions":[{"type":"read-resource", "group":"", "resource":"pods",
                "scope":{"type":"namespaces", "names":["default"]}}],
            "contributions":[]
        });
        let version = Version::new(0, 1, 0);
        let manifest = parse_manifest(&serde_json::to_vec(&manifest).unwrap(), &version).unwrap();
        PluginSession::after_user_approval(
            &manifest,
            &version,
            "cluster-a",
            manifest.permissions.clone(),
        )
        .unwrap()
    }

    fn request<'a>(namespace: Option<&'a str>) -> ReadRequest<'a> {
        ReadRequest {
            cluster: "cluster-a",
            group: "",
            resource: "pods",
            namespace,
        }
    }

    #[test]
    fn projects_only_safe_identity_not_labels_annotations_or_content() {
        let result = project_resource_list(
            &session(),
            request(Some("default")),
            &[json!({
                "metadata":{"name":"web", "namespace":"default", "labels":{"token":"sensitive"},
                    "annotations":{"credential":"sensitive"}},
                "spec":{"secret":"sensitive"}, "status":{"message":"sensitive"}
            })],
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            json!([{"name":"web", "namespace":"default"}])
        );
    }

    #[test]
    fn rejects_scope_mismatch_missing_names_excess_and_revocation() {
        let session = session();
        let wrong_scope = json!({"metadata":{"name":"web", "namespace":"other"}});
        assert_eq!(
            project_resource_list(&session, request(Some("default")), &[wrong_scope]),
            Err(ProjectionError::InvalidResource)
        );
        assert_eq!(
            project_resource_list(
                &session,
                request(Some("default")),
                &[json!({"metadata":{}})]
            ),
            Err(ProjectionError::InvalidResource)
        );
        assert_eq!(
            project_resource_list(&session, request(None), &[]),
            Err(ProjectionError::Denied(Denied::NotGranted))
        );
        assert_eq!(
            project_resource_list(
                &session,
                request(Some("default")),
                &vec![Value::Null; MAX_ITEMS + 1]
            ),
            Err(ProjectionError::TooManyItems)
        );
        session.revoke();
        assert_eq!(
            project_resource_list(&session, request(Some("default")), &[]),
            Err(ProjectionError::Denied(Denied::Revoked))
        );
    }
}
