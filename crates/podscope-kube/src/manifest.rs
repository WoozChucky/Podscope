//! Create / update cluster resources from raw YAML manifests.
//!
//! The manifest's `apiVersion`/`kind` are resolved to a real REST endpoint via
//! the discovery API (so the correct plural *and* namespaced/cluster scope are
//! used — this also works for CRDs), then the object is sent as generic JSON:
//! POST to create, PUT to update. A [`review`] asks what a PUT would do first.

use anyhow::{anyhow, bail, Result};
use k8s_openapi::ByteString;
use kube::api::{Api, DynamicObject, GetParams, PostParams};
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
    /// The same as it was written, also with fields that the API server will
    /// refuse.
    value: Value,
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

    let object: DynamicObject = serde_json::from_value(obj.clone())
        .map_err(|e| anyhow!("manifest is not a valid Kubernetes object: {e}"))?;

    Ok(Manifest {
        gvk,
        kind,
        name,
        namespace,
        object,
        value: obj,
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
    Ok(resolve_kind(client, m, default_ns).await?.0)
}

/// Like [`resolve`], with whether the kind has a status of its own that a PUT
/// of the object does not change. If discovery does not name it, it does not.
async fn resolve_kind(
    client: &Client,
    m: &Manifest,
    default_ns: Option<&str>,
) -> Result<(Api<DynamicObject>, bool)> {
    let (ar, caps) = discovery::pinned_kind(client, &m.gvk)
        .await
        .map_err(|e| anyhow!("could not resolve {} on this cluster: {e:#}", m.kind))?;
    let has_status = caps.subresources.iter().any(|(r, _)| r.plural == "status");
    let api = if caps.scope == Scope::Namespaced {
        let ns = m.namespace.as_deref().or(default_ns).ok_or_else(|| {
            anyhow!(
                "{} is namespaced — set metadata.namespace or pick a namespace",
                m.kind
            )
        })?;
        Api::namespaced_with(client.clone(), ns, &ar)
    } else {
        Api::all_with(client.clone(), &ar)
    };
    Ok((api, has_status))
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

/// What a manifest would do to the object that it replaces.
pub struct Proposal {
    /// Such as "Deployment web".
    pub object: String,
    /// The object in the cluster, and what becomes of it. Both without what
    /// changes by itself, like in [`visible`].
    pub now: Value,
    pub after: Value,
    /// Whether the API server has tried it. If not, `after` is only what was
    /// sent, and the cluster can still change it.
    pub is_tried: bool,
    has_status: bool,
    url: String,
    name: String,
    body: Vec<u8>,
}

/// Outcome of [`review`].
pub enum Review {
    Ready(Proposal),
    /// The object is not any more what it was when the editor was opened.
    Outdated {
        object: String,
        opened: Value,
        now: Value,
    },
}

/// Outcome of [`save`].
#[derive(Debug, PartialEq)]
pub enum Saved {
    Saved {
        text: String,
        /// Whether the object became what the review said.
        as_reviewed: bool,
    },
    /// Nothing was changed, because the object has changed since the review.
    Outdated(String),
}

/// How often a dry run is made again because the object changed right before.
const TRIES: usize = 5;

/// The object without the fields that change by themselves. The status counts
/// for kinds that keep it in the object itself.
fn visible(mut object: Value, has_status: bool) -> Value {
    if let Some(map) = object.as_object_mut() {
        map.retain(|key, _| key != "status" || !has_status);
    }
    let metadata = object.get_mut("metadata").and_then(Value::as_object_mut);
    if let Some(metadata) = metadata {
        let hidden = ["managedFields", "resourceVersion", "generation"];
        metadata.retain(|key, _| !hidden.contains(&key.as_str()));
    }
    object
}

/// What tells an object apart from all others.
fn identity(object: &Value) -> [&str; 4] {
    let text = |path| object.pointer(path).and_then(Value::as_str);
    [
        "/apiVersion",
        "/kind",
        "/metadata/namespace",
        "/metadata/name",
    ]
    .map(|path| text(path).unwrap_or_default())
}

/// The fields of `object` in the order that they have in `model`, and after
/// them those that only `object` has.
fn in_order_of(model: &Value, object: Value) -> Value {
    match (model, object) {
        (Value::Object(model), Value::Object(mut fields)) => {
            let mut ordered = serde_json::Map::new();
            for (key, model) in model {
                if let Some(value) = fields.get_mut(key) {
                    let value = std::mem::take(value);
                    ordered.insert(key.clone(), in_order_of(model, value));
                }
            }
            for (key, value) in fields {
                ordered.entry(key).or_insert(value);
            }
            Value::Object(ordered)
        }
        (Value::Array(model), Value::Array(items)) => {
            let items = items.into_iter().enumerate();
            let ordered = items.map(|(at, item)| match model.get(at) {
                Some(model) => in_order_of(model, item),
                None => item,
            });
            Value::Array(ordered.collect())
        }
        (_, object) => object,
    }
}

/// What probably becomes of `now` if the API server does not say it: what is
/// sent, with what every API server fills in.
fn untried(now: &Value, mut sent: Value) -> Value {
    for field in ["uid", "creationTimestamp"] {
        if let Some(value) = now["metadata"].get(field) {
            sent["metadata"][field] = value.clone();
        }
    }
    if sent["kind"] == "Secret" && sent["apiVersion"] == "v1" {
        let texts = sent["stringData"].take();
        if let Some(map) = sent.as_object_mut() {
            map.retain(|key, _| key != "stringData");
        }
        let texts = texts.as_object().into_iter().flatten();
        for (key, text) in texts {
            let bytes = ByteString(text.as_str().unwrap_or_default().into());
            let is_map = sent["data"].is_null() || sent["data"].is_object();
            if let (true, Ok(value)) = (is_map, serde_json::to_value(bytes)) {
                sent["data"][key] = value;
            }
        }
    }
    in_order_of(now, sent)
}

/// The object that a manifest is about, as it is in the cluster.
async fn get(client: &Client, url: &str, m: &Manifest) -> Result<Value> {
    let request = Request::new(url).get(&m.name, &GetParams::default())?;
    let mut object: Value = client.request(request).await.map_err(explain)?;
    // The answer to a single GET names the type, but does not have to.
    if object["kind"].is_null() {
        object["apiVersion"] = m.gvk.api_version().into();
        object["kind"] = m.kind.clone().into();
    }
    Ok(object)
}

/// Asks the API server what a manifest would make of the object in the cluster,
/// without changing it. `opened` is the object that was edited, if one was: the
/// review is about this one, and not about what somebody else did to it since.
pub async fn review(
    client: &Client,
    yaml: &str,
    default_ns: Option<&str>,
    opened: Option<&Value>,
) -> Result<Review> {
    let m = parse(yaml)?;
    if opened.is_some_and(|opened| identity(opened) != identity(&m.value)) {
        bail!("The version, kind, name and namespace of an object cannot be changed. Create a new one instead.");
    }
    let (api, has_status) = resolve_kind(client, &m, default_ns).await?;
    let url = api.resource_url().to_string();
    let object = format!("{} {}", m.kind, m.name);
    let mut tries = 0;
    loop {
        tries += 1;
        let live = get(client, &url, &m).await?;
        let version = live["metadata"]["resourceVersion"].clone();
        let now = visible(live, has_status);
        if let Some(opened) = opened {
            let opened = visible(opened.clone(), has_status);
            if opened != now {
                return Ok(Review::Outdated {
                    object,
                    opened,
                    now,
                });
            }
        }
        // Nothing that counts is different from what the text started from, so
        // that it can replace this version.
        let mut sent = m.value.clone();
        sent["metadata"]["resourceVersion"] = version;
        let body = serde_json::to_vec(&sent)?;
        let dry_run = PostParams {
            dry_run: true,
            ..PostParams::default()
        };
        let request = Request::new(&url).replace(&m.name, &dry_run, body.clone())?;
        let (after, is_tried) = match client.request::<Value>(strict(request)?).await {
            Ok(after) => (after, true),
            Err(kube::Error::Api(e)) if e.code == 409 && tries < TRIES => continue,
            Err(kube::Error::Api(e))
                if e.code == 400 && e.message.contains("does not support dry run") =>
            {
                (untried(&now, sent), false)
            }
            Err(e) => return Err(explain(e)),
        };
        return Ok(Review::Ready(Proposal {
            object,
            now,
            after: visible(after, has_status),
            is_tried,
            has_status,
            url,
            name: m.name,
            body,
        }));
    }
}

/// Does what was reviewed. The API server refuses it if the object is not any
/// more what the review was made for.
pub async fn save(client: &Client, proposal: &Proposal) -> Result<Saved> {
    let body = proposal.body.clone();
    let request = Request::new(&proposal.url);
    let request = request.replace(&proposal.name, &PostParams::default(), body)?;
    match client.request::<Value>(strict(request)?).await {
        Ok(saved) => Ok(Saved::Saved {
            text: format!("Updated {}", proposal.object),
            as_reviewed: visible(saved, proposal.has_status) == proposal.after,
        }),
        Err(kube::Error::Api(e)) if e.code == 409 => Ok(Saved::Outdated(proposal.object.clone())),
        Err(e) => Err(explain(e)),
    }
}

/// The endpoint of an object that names its kind, such as that of a table row.
pub(crate) async fn api_for(client: &Client, object: &Value) -> Result<Api<DynamicObject>> {
    resolve(client, &parse(&serde_json::to_string(object)?)?, None).await
}

/// An object as it was when the editor was opened.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Opened {
    pub yaml: String,
    /// All that the API server said, for [`review`].
    pub object: Value,
}

/// The whole object, for editing. `shown` is the object of a table row, which
/// can be out of date and leaves out the values of Secrets.
pub async fn open(client: &Client, shown: &Value) -> Result<Opened> {
    let m = parse(&serde_json::to_string(shown)?)?;
    let api = resolve(client, &m, None).await?;
    let object = get(client, api.resource_url(), &m).await?;
    let mut edited: DynamicObject = serde_json::from_value(object.clone())?;
    edited.metadata.managed_fields = None;
    let yaml = serde_yaml_ng::to_string(&edited)?;
    Ok(Opened { yaml, object })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use http::{Method, Response};
    use kube::client::Body;
    use serde_json::json;

    use super::*;

    /// An API server with one object, which counts its versions.
    #[derive(Default)]
    struct Cluster {
        object: Value,
        /// Whether the kind has a status subresource.
        has_status: bool,
        /// What each PUT is answered with first: code, reason and message.
        refuses: Vec<(u16, &'static str, &'static str)>,
        /// The query of each PUT.
        puts: Vec<String>,
        /// Added to each object that is saved, but not in a dry run.
        surprise: Option<&'static str>,
    }

    type Shared = Arc<Mutex<Cluster>>;

    fn cluster(object: Value) -> (Client, Shared) {
        let shared = Arc::new(Mutex::new(Cluster {
            object,
            has_status: true,
            ..Cluster::default()
        }));
        let state = shared.clone();
        let service = tower::service_fn(move |request: http::Request<Body>| {
            let state = state.clone();
            async move {
                let (parts, body) = request.into_parts();
                let body = body.collect_bytes().await?;
                let (code, answer) = state.lock().unwrap().answer(&parts, &body);
                let body = Body::from(serde_json::to_vec(&answer)?);
                Ok::<_, tower::BoxError>(Response::builder().status(code).body(body)?)
            }
        });
        (Client::new(service, "default"), shared)
    }

    impl Cluster {
        fn answer(&mut self, parts: &http::request::Parts, body: &[u8]) -> (u16, Value) {
            let path = parts.uri.path();
            if path == "/apis/apps/v1" || path == "/api/v1" {
                return (200, self.kinds());
            }
            let query = parts.uri.query().unwrap_or_default();
            if parts.method == Method::GET {
                return (200, self.object.clone());
            }
            assert_eq!(parts.method, Method::PUT);
            self.puts.push(query.to_string());
            if !self.refuses.is_empty() {
                let (code, reason, message) = self.refuses.remove(0);
                let status = json!({
                    "kind": "Status", "apiVersion": "v1", "status": "Failure",
                    "code": code, "reason": reason, "message": message,
                });
                return (code, status);
            }
            let mut object: Value = serde_json::from_slice(body).unwrap();
            assert_eq!(
                object["metadata"]["resourceVersion"],
                self.object["metadata"]["resourceVersion"]
            );
            object["spec"]["filledIn"] = true.into();
            if query.contains("dryRun=All") {
                return (200, object);
            }
            if let Some(surprise) = self.surprise {
                object["spec"][surprise] = true.into();
            }
            object["metadata"]["resourceVersion"] = "9".into();
            self.object = object.clone();
            (200, object)
        }

        fn kinds(&self) -> Value {
            let kind = |name: &str, kind: &str| json!({"name": name, "singularName": "", "namespaced": true, "kind": kind, "verbs": []});
            let mut kinds = vec![kind("deployments", "Deployment"), kind("secrets", "Secret")];
            if self.has_status {
                kinds.push(kind("deployments/status", "Deployment"));
            }
            json!({"kind": "APIResourceList", "groupVersion": "apps/v1", "resources": kinds})
        }
    }

    fn web(replicas: u32) -> Value {
        json!({
            "apiVersion": "apps/v1",
            "kind": "Deployment",
            "metadata": {
                "name": "web", "namespace": "shop", "resourceVersion": "1", "generation": 1,
                "managedFields": [{"manager": "a"}],
            },
            "spec": {"replicas": replicas},
            "status": {"replicas": 1},
        })
    }

    fn yaml(object: &Value) -> String {
        serde_yaml_ng::to_string(object).unwrap()
    }

    fn ready(review: Review) -> Proposal {
        match review {
            Review::Ready(proposal) => proposal,
            Review::Outdated { .. } => panic!("outdated"),
        }
    }

    #[tokio::test]
    async fn a_review_changes_nothing_and_saving_does_what_it_said() {
        let (client, cluster) = cluster(web(2));
        let review = super::review(&client, &yaml(&web(5)), None, Some(&web(2))).await;
        let proposal = ready(review.unwrap());
        assert_eq!(proposal.now["spec"], json!({"replicas": 2}));
        assert_eq!(
            proposal.after["spec"],
            json!({"replicas": 5, "filledIn": true})
        );
        for object in [&proposal.now, &proposal.after] {
            assert_eq!(object["status"], Value::Null);
            assert_eq!(
                object["metadata"],
                json!({"name": "web", "namespace": "shop"})
            );
        }
        assert!(proposal.is_tried);
        assert_eq!(cluster.lock().unwrap().object, web(2));

        let saved = save(&client, &proposal).await.unwrap();
        let text = "Updated Deployment web".to_string();
        assert_eq!(
            saved,
            Saved::Saved {
                text,
                as_reviewed: true
            }
        );
        let cluster = cluster.lock().unwrap();
        assert_eq!(cluster.object["spec"]["replicas"], 5);
        assert_eq!(cluster.puts.len(), 2);
        assert!(cluster.puts[0].contains("dryRun=All"));
        assert!(!cluster.puts[1].contains("dryRun"));
        let is_strict = |query: &String| query.contains("fieldValidation=Strict");
        assert!(cluster.puts.iter().all(is_strict));
    }

    #[tokio::test]
    async fn only_what_a_review_shows_makes_it_outdated() {
        let mut busy = web(2);
        busy["metadata"]["resourceVersion"] = "7".into();
        busy["metadata"]["generation"] = 7.into();
        busy["status"]["replicas"] = 7.into();
        let (client, cluster) = cluster(busy);
        let review = || super::review(&client, "", None, None);
        assert!(review().await.is_err());
        let (text, opened) = (yaml(&web(5)), web(2));
        let review = || super::review(&client, &text, None, Some(&opened));
        ready(review().await.unwrap());

        // The same new status in a kind that keeps it in the object.
        cluster.lock().unwrap().has_status = false;
        match review().await.unwrap() {
            Review::Outdated {
                object,
                opened,
                now,
            } => {
                assert_eq!(object, "Deployment web");
                assert_eq!(opened["status"]["replicas"], 1);
                assert_eq!(now["status"]["replicas"], 7);
            }
            Review::Ready(_) => panic!("the status is not left out"),
        }

        cluster.lock().unwrap().has_status = true;
        cluster.lock().unwrap().object["spec"]["replicas"] = 3.into();
        let outdated = matches!(review().await.unwrap(), Review::Outdated { .. });
        assert!(outdated);
        assert_eq!(cluster.lock().unwrap().puts.len(), 1);

        // What replaces an object without having been opened from it.
        let review = super::review(&client, &text, None, None).await;
        assert_eq!(ready(review.unwrap()).now["spec"]["replicas"], 3);
    }

    #[tokio::test]
    async fn an_object_that_changes_during_a_dry_run_is_read_again() {
        let conflict = (409, "Conflict", "the object has been modified");
        let (client, cluster) = cluster(web(2));
        cluster.lock().unwrap().refuses = vec![conflict; 2];
        let (text, opened) = (yaml(&web(5)), web(2));
        let review = || super::review(&client, &text, None, Some(&opened));
        let proposal = ready(review().await.unwrap());
        assert_eq!(cluster.lock().unwrap().puts.len(), 3);

        cluster.lock().unwrap().refuses = vec![conflict];
        let saved = save(&client, &proposal).await.unwrap();
        assert_eq!(saved, Saved::Outdated("Deployment web".into()));
        assert_eq!(cluster.lock().unwrap().object, web(2));

        // It ends at some time.
        cluster.lock().unwrap().refuses = vec![conflict; 100];
        let error = review().await.err().unwrap().to_string();
        assert_eq!(error, conflict.2);
    }

    #[tokio::test]
    async fn without_a_dry_run_the_text_is_compared() {
        let refusal = (
            400,
            "BadRequest",
            r#"admission webhook "a.example.com" does not support dry run"#,
        );
        let (client, cluster) = cluster(web(2));
        cluster.lock().unwrap().refuses = vec![refusal];
        let (text, opened) = (yaml(&web(5)), web(2));
        let review = || super::review(&client, &text, None, Some(&opened));
        let proposal = ready(review().await.unwrap());
        assert!(!proposal.is_tried);
        assert_eq!(proposal.after["spec"], json!({"replicas": 5}));
        let saved = save(&client, &proposal).await.unwrap();
        // The server has filled something in.
        assert!(matches!(
            saved,
            Saved::Saved {
                as_reviewed: false,
                ..
            }
        ));

        let invalid = (422, "Invalid", "spec.replicas: Invalid value");
        cluster.lock().unwrap().object = web(2);
        cluster.lock().unwrap().refuses = vec![invalid];
        assert_eq!(review().await.err().unwrap().to_string(), invalid.2);
    }

    #[tokio::test]
    async fn a_result_that_no_review_showed_is_noticed() {
        let (client, cluster) = cluster(web(2));
        let review = super::review(&client, &yaml(&web(5)), None, Some(&web(2))).await;
        cluster.lock().unwrap().surprise = Some("injected");
        let saved = save(&client, &ready(review.unwrap())).await.unwrap();
        assert!(matches!(
            saved,
            Saved::Saved {
                as_reviewed: false,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn an_edited_object_stays_the_same_object() {
        let (client, cluster) = cluster(web(2));
        for (field, value) in [("name", "web2"), ("namespace", "other")] {
            let mut other = web(5);
            other["metadata"][field] = value.into();
            let review = super::review(&client, &yaml(&other), None, Some(&web(2))).await;
            let error = review.err().unwrap().to_string();
            assert!(error.contains("cannot be changed"), "{error}");
        }
        assert!(cluster.lock().unwrap().puts.is_empty());
    }

    #[test]
    fn a_text_is_completed_like_the_server_would() {
        let now = json!({
            "apiVersion": "v1", "kind": "Secret",
            "metadata": {"name": "a", "uid": "u", "creationTimestamp": "t"},
            "data": {"a": "MQ==", "b": "MQ=="},
        });
        let sent = json!({
            "data": {"b": "MQ=="},
            "stringData": {"a": "2"},
            "kind": "Secret", "apiVersion": "v1",
            "metadata": {"name": "a"},
        });
        let mut wanted = now.clone();
        wanted["data"]["a"] = "Mg==".into();
        let after = untried(&now, sent);
        assert_eq!(after, wanted);
        // The order counts for a comparison line by line.
        assert_eq!(after.to_string(), wanted.to_string());
        let broken = json!({"apiVersion": "v1", "kind": "Secret", "metadata": {}, "data": 1, "stringData": {"a": "2"}});
        assert_eq!(untried(&now, broken)["data"], 1);
    }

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
