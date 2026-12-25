//! Create / update cluster resources from raw YAML manifests.
//!
//! The manifest's `apiVersion`/`kind` are resolved to a real REST endpoint via
//! the discovery API (so the correct plural *and* namespaced/cluster scope are
//! used — this also works for CRDs), then the object is sent as generic JSON:
//! POST to create, PUT to update.

use anyhow::{anyhow, Result};
use kube::api::{Api, DynamicObject, PostParams};
use kube::core::{GroupVersionKind, Request};
use kube::discovery::{self, Scope};
use kube::Client;
use serde_json::Value;

use crate::lock::ReadOnly;

/// A parsed manifest: its GVK plus the object as a generic k8s object.
struct Manifest {
    gvk: GroupVersionKind,
    kind: String,
    name: String,
    namespace: Option<String>,
    object: DynamicObject,
}

/// Parse raw YAML into a [`Manifest`], validating `apiVersion`/`kind`/name.
fn parse(yaml: &str) -> Result<Manifest> {
    // By way of a YAML value, which does not accept a key that is there twice.
    let obj: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(yaml).map_err(|e| anyhow!("YAML parse error: {e}"))?;
    let obj = serde_json::to_value(obj).map_err(|e| anyhow!("YAML parse error: {e}"))?;

    let api_version = obj
        .get("apiVersion")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("manifest is missing `apiVersion`"))?;
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("manifest is missing `kind`"))?
        .to_string();
    // `apps/v1` -> group "apps", version "v1"; bare `v1` -> core group.
    let (group, version) = match api_version.rsplit_once('/') {
        Some((g, v)) => (g, v),
        None => ("", api_version),
    };
    let gvk = GroupVersionKind::gvk(group, version, &kind);

    let name = obj
        .get("metadata")
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("manifest `metadata.name` is required"))?
        .to_string();
    let namespace = obj
        .get("metadata")
        .and_then(|m| m.get("namespace"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let object: DynamicObject = serde_json::from_value(obj)
        .map_err(|e| anyhow!("manifest is not a valid Kubernetes object: {e}"))?;

    Ok(Manifest {
        gvk,
        kind,
        name,
        namespace,
        object,
    })
}

/// Resolve the manifest's GVK to a REST endpoint, picking the right scope.
/// `default_ns` supplies the namespace for namespaced resources whose manifest
/// omits `metadata.namespace`.
async fn resolve(
    client: &Client,
    m: &Manifest,
    default_ns: Option<&str>,
) -> Result<Api<DynamicObject>> {
    let (ar, caps) = discovery::pinned_kind(client, &m.gvk)
        .await
        .map_err(|e| anyhow!("could not resolve {} on this cluster: {e:#}", m.kind))?;
    if caps.scope == Scope::Namespaced {
        let ns = m.namespace.as_deref().or(default_ns).ok_or_else(|| {
            anyhow!(
                "{} is namespaced — set metadata.namespace or pick a namespace",
                m.kind
            )
        })?;
        Ok(Api::namespaced_with(client.clone(), ns, &ar))
    } else {
        Ok(Api::all_with(client.clone(), &ar))
    }
}

/// What the API server said, without the rest of its status object.
pub(crate) fn explain(error: kube::Error) -> anyhow::Error {
    match error {
        kube::Error::Api(status) if !status.message.is_empty() => anyhow!(status.message),
        kube::Error::Service(error) if error.is::<ReadOnly>() => anyhow!("{error}"),
        other => anyhow!("{other:#}"),
    }
}

/// Makes the API server refuse fields that it does not know. It would leave
/// them out without a word otherwise, so that a typo looks like a success.
fn strict(request: http::Request<Vec<u8>>) -> Result<http::Request<Vec<u8>>> {
    let (mut parts, body) = request.into_parts();
    let sign = if parts.uri.query().is_some() {
        '&'
    } else {
        '?'
    };
    parts.uri = format!("{}{sign}fieldValidation=Strict", parts.uri).parse()?;
    Ok(http::Request::from_parts(parts, body))
}

/// Outcome of [`create`].
#[derive(Debug, PartialEq)]
pub enum Created {
    Created(String),
    /// Nothing was changed, because there already is an object with that
    /// kind and name.
    Exists(String),
}

/// Create a resource from a YAML manifest (POST).
pub async fn create(client: &Client, yaml: &str, default_ns: Option<&str>) -> Result<Created> {
    let m = parse(yaml)?;
    let api = resolve(client, &m, default_ns).await?;
    let object = format!("{} {}", m.kind, m.name);
    let body = serde_json::to_vec(&m.object)?;
    let request = Request::new(api.resource_url()).create(&PostParams::default(), body)?;
    match client.request::<DynamicObject>(strict(request)?).await {
        Ok(_) => Ok(Created::Created(format!("Created {object}"))),
        Err(kube::Error::Api(e)) if e.reason == "AlreadyExists" => Ok(Created::Exists(object)),
        Err(e) => Err(explain(e)),
    }
}

/// Replace an existing resource with a YAML manifest (PUT). A manifest that
/// carries a `resourceVersion`, as an edited object does, is rejected by the
/// API server when the resource changed in the meantime. Without one, the
/// resource is overwritten as it is now.
pub async fn update(client: &Client, yaml: &str, default_ns: Option<&str>) -> Result<String> {
    let mut m = parse(yaml)?;
    let api = resolve(client, &m, default_ns).await?;
    let (kind, name) = (m.kind.clone(), m.name.clone());
    if m.object.metadata.resource_version.is_none() {
        // Custom resources cannot be replaced without it.
        let live = api.get_metadata(&name).await.map_err(explain)?;
        m.object.metadata.resource_version = live.metadata.resource_version;
    }
    let body = serde_json::to_vec(&m.object)?;
    let request = Request::new(api.resource_url()).replace(&name, &PostParams::default(), body)?;
    client
        .request::<DynamicObject>(strict(request)?)
        .await
        .map_err(explain)?;
    Ok(format!("Updated {kind} {name}"))
}

/// The endpoint of an object that names its kind, such as that of a table row.
pub(crate) async fn api_for(client: &Client, object: &Value) -> Result<Api<DynamicObject>> {
    resolve(client, &parse(&serde_json::to_string(object)?)?, None).await
}

/// The whole object as YAML, for editing. `shown` is the object of a table
/// row, which can be out of date and leaves out the values of Secrets.
pub async fn fetch_yaml(client: &Client, shown: &Value) -> Result<String> {
    let m = parse(&serde_json::to_string(shown)?)?;
    let api = resolve(client, &m, None).await?;
    let mut object = api.get(&m.name).await.map_err(explain)?;
    object.metadata.managed_fields = None;
    // The answer to a single GET names the type, but does not have to.
    object.types.get_or_insert_with(|| kube::core::TypeMeta {
        api_version: m.gvk.api_version(),
        kind: m.kind.clone(),
    });
    Ok(serde_yaml_ng::to_string(&object)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_is_there_twice_is_an_error() {
        let yaml = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: a\n";
        assert_eq!(parse(yaml).unwrap().name, "a");
        let twice = format!("{yaml}data:\n  k: '1'\n  k: '2'\n");
        let error = parse(&twice).err().unwrap().to_string();
        assert!(error.contains("duplicate"), "{error}");
    }

    #[test]
    fn unknown_fields_are_not_accepted() {
        let api = Request::new("/api/v1/namespaces/a/configmaps");
        let create = api.create(&PostParams::default(), Vec::new()).unwrap();
        let uri = strict(create).unwrap().uri().to_string();
        assert!(uri.starts_with("/api/v1/namespaces/a/configmaps?"), "{uri}");
        assert!(uri.ends_with("&fieldValidation=Strict"), "{uri}");
        let replace = api.replace("b", &PostParams::default(), b"{}".to_vec());
        let uri = strict(replace.unwrap()).unwrap().uri().to_string();
        assert!(uri.contains("/configmaps/b?"), "{uri}");
        assert!(uri.ends_with("fieldValidation=Strict"), "{uri}");
    }
}
