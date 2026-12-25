//! What the user may do in a cluster, by asking the API server.
//!
//! Without an answer, everything counts as allowed: the API server decides
//! anyway, and refuses what is not.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use futures::stream::{self, StreamExt};
use k8s_openapi::api::authorization::v1::{
    ResourceAttributes, SelfSubjectAccessReview, SelfSubjectAccessReviewSpec,
};
use kube::api::PostParams;
use kube::discovery::ApiResource;
use kube::{Api, Client};

use crate::actions::Action;

/// How long a yes counts.
const KEPT: Duration = Duration::from_secs(10 * 60);
const AT_ONCE: usize = 8;

/// What a request is made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum On {
    /// The object that the user chose.
    Object,
    /// Others in its namespace, or a new one.
    Namespace,
    Cluster,
}

/// A request that a command makes, as far as permissions go.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Need {
    pub verb: &'static str,
    pub group: String,
    pub resource: String,
    pub subresource: &'static str,
    pub on: On,
}

impl Need {
    pub fn new(verb: &'static str, group: &str, resource: &str, on: On) -> Self {
        Self {
            verb,
            group: group.to_string(),
            resource: resource.to_string(),
            subresource: "",
            on,
        }
    }

    /// For a part of a Pod, such as its log.
    pub fn of_pod(verb: &'static str, subresource: &'static str, on: On) -> Self {
        Self {
            subresource,
            ..Self::new(verb, "", "pods", on)
        }
    }

    /// Such as "delete pods".
    pub fn text(&self) -> String {
        let Self { verb, resource, .. } = self;
        match self.subresource {
            "" => format!("{verb} {resource}"),
            part => format!("{verb} {resource}/{part}"),
        }
    }

    fn everywhere(&self) -> Question {
        Question {
            verb: self.verb,
            group: self.group.clone(),
            resource: self.resource.clone(),
            subresource: self.subresource,
            namespace: String::new(),
            name: String::new(),
        }
    }

    fn here(&self, namespace: &str, name: &str) -> Question {
        let (namespace, name) = match self.on {
            On::Object => (namespace, name),
            On::Namespace => (namespace, ""),
            On::Cluster => ("", ""),
        };
        Question {
            namespace: namespace.to_string(),
            name: name.to_string(),
            ..self.everywhere()
        }
    }
}

/// What opening a stream to a pod needs. The API server started to ask for
/// `create` as well in Kubernetes 1.35.
pub fn stream_needs(subresource: &'static str, on: On, version: Option<&str>) -> Vec<Need> {
    let mut needs = vec![Need::of_pod("get", subresource, on)];
    if version.and_then(minor_of).is_some_and(|minor| minor >= 35) {
        needs.push(Need::of_pod("create", subresource, on));
    }
    needs
}

/// What it takes to add a debug container to a Pod and to open its terminal.
pub fn debug_needs(version: Option<&str>) -> Vec<Need> {
    let mut needs = vec![
        Need::of_pod("get", "", On::Object),
        Need::of_pod("patch", "ephemeralcontainers", On::Object),
    ];
    needs.extend(stream_needs("exec", On::Object, version));
    needs
}

/// The second number of a version such as `v1.37` or `v1.35+`.
fn minor_of(version: &str) -> Option<u32> {
    let minor = version.trim_start_matches('v').split('.').nth(1)?;
    let end = minor.find(|c: char| !c.is_ascii_digit());
    minor[..end.unwrap_or(minor.len())].parse().ok()
}

/// What an action needs for an object of this kind.
pub fn action_needs(action: Action, resource: &ApiResource) -> Vec<Need> {
    let object = |verb| Need::new(verb, &resource.group, &resource.plural, On::Object);
    let new_job = || Need::new("create", "batch", "jobs", On::Namespace);
    match action {
        Action::Delete | Action::ForceDelete => vec![object("delete")],
        Action::Restart if resource.kind == "Pod" => vec![object("delete")],
        Action::Restart
        | Action::Scale(_)
        | Action::Cordon(_)
        | Action::Suspend(_)
        | Action::PauseRollout(_)
        | Action::Reconcile
        | Action::Refresh => vec![object("patch")],
        Action::Evict => vec![Need::of_pod("create", "eviction", On::Object)],
        Action::Drain => vec![
            object("patch"),
            Need::new("list", "", "pods", On::Cluster),
            Need::of_pod("create", "eviction", On::Cluster),
        ],
        Action::RunNow | Action::RunAgain => vec![new_job()],
        Action::RollBack => vec![
            Need::new("list", "apps", "replicasets", On::Namespace),
            object("update"),
        ],
    }
}

/// One question to the API server. Without a namespace it is about all of them,
/// and without a name about every object.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Question {
    verb: &'static str,
    group: String,
    resource: String,
    subresource: &'static str,
    namespace: String,
    name: String,
}

impl Question {
    /// `None` if the API server could not tell.
    async fn ask(&self, client: &Client) -> Result<Option<bool>> {
        let filled = |text: &str| Some(text.to_string()).filter(|text| !text.is_empty());
        let review = SelfSubjectAccessReview {
            spec: SelfSubjectAccessReviewSpec {
                resource_attributes: Some(ResourceAttributes {
                    verb: filled(self.verb),
                    group: Some(self.group.clone()),
                    resource: filled(&self.resource),
                    subresource: filled(self.subresource),
                    namespace: filled(&self.namespace),
                    name: filled(&self.name),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        let api = Api::<SelfSubjectAccessReview>::all(client.clone());
        let answer = api.create(&PostParams::default(), &review).await?;
        let status = answer.status.unwrap_or_default();
        let is_sure = status.allowed || status.evaluation_error.is_none();
        Ok(is_sure.then_some(status.allowed))
    }
}

/// What the API server answered on one connection. Clones share it.
#[derive(Clone, Default)]
pub struct Access(Arc<Mutex<HashMap<Question, (bool, Instant)>>>);

impl Access {
    fn answer(&self, question: &Question) -> Option<bool> {
        let known = self.0.lock().unwrap();
        let (is_allowed, at) = known.get(question)?;
        (at.elapsed() < KEPT).then_some(*is_allowed)
    }

    /// Whether the user is known not to be allowed this for an object.
    pub fn refuses(&self, need: &Need, namespace: &str, name: &str) -> bool {
        self.answer(&need.everywhere()) != Some(true)
            && self.answer(&need.here(namespace, name)) == Some(false)
    }

    /// Asks what is not known to be allowed. First for everything, which
    /// answers it for most users at once, and otherwise for this object.
    pub async fn ask(&self, client: &Client, needs: &[Need], namespace: &str, name: &str) {
        let one = |need: &Need| {
            let (everywhere, here) = (need.everywhere(), need.here(namespace, name));
            async move {
                let known = self.answer(&everywhere);
                let is_allowed = match known {
                    None => self.find_out(client, &everywhere).await,
                    known => known,
                };
                if is_allowed == Some(false) && here != everywhere {
                    if self.answer(&here) != Some(true) {
                        self.find_out(client, &here).await;
                    }
                } else if known == Some(false) {
                    // It may be allowed by now.
                    self.find_out(client, &everywhere).await;
                }
            }
        };
        let all: Vec<_> = needs.iter().map(one).collect();
        stream::iter(all)
            .buffer_unordered(AT_ONCE)
            .collect::<()>()
            .await;
    }

    async fn find_out(&self, client: &Client, question: &Question) -> Option<bool> {
        let answer = question.ask(client).await.ok()??;
        let mut known = self.0.lock().unwrap();
        known.insert(question.clone(), (answer, Instant::now()));
        Some(answer)
    }

    /// Permissions may have changed: the cluster refused something.
    pub fn forget(&self) {
        self.0.lock().unwrap().clear();
    }

    /// Takes in an answer without asking, for tests.
    #[doc(hidden)]
    pub fn learn(&self, need: &Need, namespace: &str, name: &str, is_allowed: bool) {
        let question = need.here(namespace, name);
        let mut known = self.0.lock().unwrap();
        known.insert(question, (is_allowed, Instant::now()));
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use http::{Request, Response};
    use kube::client::Body;
    use serde_json::{json, Value};
    use tower::service_fn;

    use super::*;

    type Asked = Arc<Mutex<Vec<String>>>;

    /// An API server that allows what `rule` says, by verb, namespace and name.
    fn server(rule: fn(&str, &str, &str) -> Option<bool>) -> (Client, Asked) {
        let asked = Asked::default();
        let seen = asked.clone();
        let service = service_fn(move |request: Request<Body>| {
            let seen = seen.clone();
            async move {
                let body = request.into_body().collect_bytes().await.unwrap();
                let mut review: Value = serde_json::from_slice(&body).unwrap();
                let text = |key: &str| {
                    let value = &review["spec"]["resourceAttributes"][key];
                    value.as_str().unwrap_or_default().to_string()
                };
                let (verb, namespace, name) = (text("verb"), text("namespace"), text("name"));
                seen.lock()
                    .unwrap()
                    .push(format!("{verb} {namespace}/{name}"));
                review["status"] = match rule(&verb, &namespace, &name) {
                    Some(allowed) => json!({ "allowed": allowed }),
                    None => json!({ "allowed": false, "evaluationError": "no idea" }),
                };
                let body = serde_json::to_vec(&review).unwrap();
                Ok::<_, Infallible>(Response::new(Body::from(body)))
            }
        });
        (Client::new(service, "default"), asked)
    }

    fn taken(asked: &Asked) -> Vec<String> {
        std::mem::take(&mut asked.lock().unwrap())
    }

    fn delete_pods() -> Need {
        Need::new("delete", "", "pods", On::Object)
    }

    #[tokio::test]
    async fn an_administrator_is_asked_about_once() {
        let (client, asked) = server(|_, _, _| Some(true));
        let access = Access::default();
        let need = delete_pods();
        access
            .ask(&client, std::slice::from_ref(&need), "a", "b")
            .await;
        access
            .ask(&client, std::slice::from_ref(&need), "c", "d")
            .await;
        assert_eq!(taken(&asked), ["delete /"]);
        assert!(!access.refuses(&need, "x", "y"));
    }

    #[tokio::test]
    async fn a_rule_can_be_for_one_namespace_or_one_object() {
        let (client, asked) = server(|_, namespace, name| Some((namespace, name) == ("a", "mine")));
        let access = Access::default();
        let need = delete_pods();
        for name in ["mine", "other"] {
            // Not known yet, so it is offered.
            assert!(!access.refuses(&need, "a", name));
            access
                .ask(&client, std::slice::from_ref(&need), "a", name)
                .await;
        }
        assert!(!access.refuses(&need, "a", "mine"));
        assert!(access.refuses(&need, "a", "other"));
        assert!(!access.refuses(&need, "b", "other"));
        assert_eq!(
            taken(&asked),
            ["delete /", "delete a/mine", "delete a/other"]
        );
        // A yes is kept and a no is asked again.
        for name in ["mine", "other"] {
            access
                .ask(&client, std::slice::from_ref(&need), "a", name)
                .await;
        }
        assert_eq!(taken(&asked), ["delete a/other"]);
    }

    #[tokio::test]
    async fn without_an_answer_everything_is_offered() {
        let (client, _) = server(|_, _, _| None);
        let access = Access::default();
        let need = delete_pods();
        access
            .ask(&client, std::slice::from_ref(&need), "a", "b")
            .await;
        assert!(!access.refuses(&need, "a", "b"));

        let broken = service_fn(|_: Request<Body>| async {
            let answer = Response::builder().status(500).body(Body::empty());
            Ok::<_, Infallible>(answer.unwrap())
        });
        let client = Client::new(broken, "default");
        access
            .ask(&client, std::slice::from_ref(&need), "a", "b")
            .await;
        assert!(!access.refuses(&need, "a", "b"));
    }

    #[test]
    fn a_new_no_counts_after_everything_was_forgotten() {
        let access = Access::default();
        let need = delete_pods();
        access.learn(&need, "a", "b", false);
        assert!(access.refuses(&need, "a", "b"));
        access.forget();
        assert!(!access.refuses(&need, "a", "b"));
    }

    #[test]
    fn streams_need_more_from_kubernetes_1_35_on() {
        let count = |version| stream_needs("exec", On::Object, version).len();
        assert_eq!(count(Some("v1.34")), 1);
        assert_eq!(count(Some("v1.35")), 2);
        assert_eq!(count(Some("v1.36+")), 2);
        assert_eq!(count(Some("v1.x")), 1);
        assert_eq!(count(None), 1);
    }
}
