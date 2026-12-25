//! Debug containers: the form that adds one to a Pod, and how it ends with its
//! terminal. What goes to the cluster is in [`podscope_kube::debug`].

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use anyhow::Result;
use k8s_openapi::api::core::v1::Pod;
use kube::{Api, Client};
use podscope_kube::debug::{self, DebugRequest, DEFAULT_IMAGE};
use serde_json::Value;

use crate::blocked;
use crate::k8s::ClusterConn;
use crate::model::{self, Context, Model};
use crate::object_menu::container_names_of;
use crate::settings;

pub const IMAGE: &str = "Image";
pub const LOOK_INTO: &str = "Look into";
/// Instead of a container to look into.
pub const LOOK_INTO_NOTHING: &str = "No container";
pub const WITHOUT_ROOT: &str = "Run without root";
pub const WITHOUT_ROOT_HINT: &str = "For namespaces that demand it";
pub const ADD: &str = "Add and Open Terminal";
pub const ADDING: &str = "Adding…";
/// What one should know before.
pub const STAYS: &str = "Kubernetes cannot remove a debug container from a Pod. It ends with the \
                         terminal, but stays listed until the Pod is deleted.";
/// Below the error of a cluster that refuses the container for its security
/// settings.
pub const TRY_WITHOUT_ROOT: &str =
    "The cluster refuses it for its security settings. Try it again with \"Run without root\".";
pub const LOADING: &str = "Loading containers…";

// ------------------------------------------------------- one that runs ---

/// How long to try to tell a container to end. Without a connection, its time
/// limit ends it.
const END_WITHIN: Duration = Duration::from_secs(10);

struct Running {
    client: Client,
    /// The context of its cluster.
    context: String,
    namespace: String,
    pod: String,
    name: String,
    is_ended: AtomicBool,
}

/// Those that have a terminal, for the end of Podscope.
static RUNNING: Mutex<Vec<Weak<Running>>> = Mutex::new(Vec::new());

/// How many are being told to end.
static ENDING: AtomicUsize = AtomicUsize::new(0);

impl Running {
    fn end(self: &Running) {
        if self.is_ended.swap(true, Ordering::Relaxed) {
            return;
        }
        let client = self.client.clone();
        let (namespace, pod) = (self.namespace.clone(), self.pod.clone());
        let name = self.name.clone();
        ENDING.fetch_add(1, Ordering::Relaxed);
        model::handle().spawn(async move {
            let end = debug::end(&client, &namespace, &pod, &name);
            // It can have ended by itself.
            let _ = tokio::time::timeout(END_WITHIN, end).await;
            ENDING.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.end();
    }
}

/// A debug container that was added for a terminal. It ends when the last of
/// these is gone.
#[derive(Clone)]
pub struct DebugContainer(Arc<Running>);

impl DebugContainer {
    pub fn new(conn: &ClusterConn, namespace: &str, pod: &str, name: &str) -> Self {
        let running = Arc::new(Running {
            client: conn.client.clone(),
            context: conn.context.name.clone(),
            namespace: namespace.to_string(),
            pod: pod.to_string(),
            name: name.to_string(),
            is_ended: AtomicBool::new(false),
        });
        let mut all = RUNNING.lock().unwrap();
        all.retain(|one| one.strong_count() > 0);
        all.push(Arc::downgrade(&running));
        Self(running)
    }

    pub fn context(&self) -> &str {
        &self.0.context
    }

    pub fn namespace(&self) -> &str {
        &self.0.namespace
    }

    pub fn pod(&self) -> &str {
        &self.0.pod
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }

    /// Tells it to end now.
    pub fn end(&self) {
        self.0.end();
    }

    pub fn is_ended(&self) -> bool {
        self.0.is_ended.load(Ordering::Relaxed)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl DebugContainer {
    /// Says whether nobody has it any more.
    pub fn test_watch(&self) -> impl Fn() -> bool {
        let running = Arc::downgrade(&self.0);
        move || running.strong_count() == 0
    }
}

impl PartialEq for DebugContainer {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for DebugContainer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let running = &self.0;
        write!(f, "{}/{}/{}", running.namespace, running.pod, running.name)
    }
}

/// Ends all that are left, and waits for it. For the end of Podscope, which does
/// not close its tabs one by one.
pub fn end_all() {
    let all = std::mem::take(&mut *RUNNING.lock().unwrap());
    for running in all.iter().filter_map(Weak::upgrade) {
        running.end();
    }
    let start = Instant::now();
    while ENDING.load(Ordering::Relaxed) > 0 && start.elapsed() < END_WITHIN {
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ------------------------------------------------------------ the form ---

/// What a Pod says about the debug container that it can have.
#[derive(Debug, PartialEq)]
pub struct Choices {
    pub containers: Vec<String>,
    /// The one that `kubectl` uses when none is named.
    first: Option<String>,
    /// The Pod does not let any container run as root.
    is_without_root: bool,
}

impl Choices {
    /// An error says why the Pod cannot have one.
    pub fn of(pod: &Value) -> Result<Self, String> {
        if !debug::can_debug(pod) {
            return Err("This Pod is over, being deleted, or static. \
                        No debug container can be added to it."
                .into());
        }
        let containers = container_names_of(pod, "containers");
        let annotation = &pod["metadata"]["annotations"]["kubectl.kubernetes.io/default-container"];
        let named = annotation.as_str().map(String::from);
        let named = named.filter(|name| containers.contains(name));
        Ok(Self {
            first: named.or_else(|| containers.first().cloned()),
            is_without_root: pod["spec"]["securityContext"]["runAsNonRoot"] == true,
            containers,
        })
    }
}

/// The form for a debug container.
pub struct DebugForm {
    conn: ClusterConn,
    namespace: String,
    pub pod: String,
    /// The container that the user came from.
    wanted: Option<String>,
    pub containers: Vec<String>,
    pub is_loaded: bool,
    pub image: String,
    /// Empty for none.
    pub target: String,
    pub without_root: bool,
    pub busy: bool,
    pub error: Option<String>,
    /// The error is about security settings, and there is an option for that.
    pub is_root_refused: bool,
}

pub enum DebugMessage {
    Loaded(Result<Choices, String>),
    Image(String),
    Target(String),
    WithoutRoot(bool),
    Add,
    Added(Result<DebugContainer>),
    Close,
}

#[derive(Debug, PartialEq)]
pub enum DebugFormRequest {
    OpenTerminal(DebugContainer),
    Close,
}

impl DebugForm {
    pub fn new(conn: ClusterConn, namespace: &str, pod: &str, wanted: Option<String>) -> Self {
        let image = settings::load_debug_image().filter(|image| !image.is_empty());
        Self {
            conn,
            namespace: namespace.to_string(),
            pod: pod.to_string(),
            wanted,
            containers: Vec::new(),
            is_loaded: false,
            image: image.unwrap_or_else(|| DEFAULT_IMAGE.to_string()),
            target: String::new(),
            without_root: false,
            busy: false,
            error: None,
            is_root_refused: false,
        }
    }

    pub fn title(&self) -> String {
        format!("Debug \"{}\"", self.pod)
    }

    /// The containers to look into with their labels.
    pub fn targets(&self) -> Vec<(String, String)> {
        let names = self.containers.iter().cloned();
        let mut all: Vec<_> = names.map(|name| (name.clone(), name)).collect();
        all.push((String::new(), LOOK_INTO_NOTHING.to_string()));
        all
    }

    pub fn can_add(&self) -> bool {
        self.is_loaded && !self.busy && !self.image.trim().is_empty()
    }

    /// Why nothing can be added now, if the cluster was made read-only.
    pub fn blocked(&self) -> Option<String> {
        blocked::change(&self.conn).map(|blocked| blocked.reason())
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        if !self.can_add() || self.blocked().is_some() {
            return;
        }
        self.busy = true;
        self.error = None;
        self.is_root_refused = false;
        let request = DebugRequest {
            image: self.image.trim().to_string(),
            target: Some(self.target.clone()).filter(|name| !name.is_empty()),
            without_root: self.without_root,
        };
        let conn = self.conn.clone();
        let (namespace, pod) = (self.namespace.clone(), self.pod.clone());
        let added = async move {
            let name = debug::add(&conn.client, &namespace, &pod, &request).await?;
            Ok(DebugContainer::new(&conn, &namespace, &pod, &name))
        };
        // Without the form there is no terminal, and the container ends again.
        let describe = |added: &Result<DebugContainer>| match added {
            Ok(container) => {
                let (pod, name) = (container.pod(), container.name());
                let text = format!("Pod {pod}: debug container {name} was added and ends again.");
                (true, text)
            }
            Err(e) => (false, format!("{e:#}")),
        };
        let cluster = self.conn.context.name.clone();
        cx.finish(&cluster, added, describe, DebugMessage::Added);
    }
}

impl Model for DebugForm {
    type Message = DebugMessage;
    type Request = DebugFormRequest;

    fn start(&mut self, cx: &mut Context<Self>) {
        let pods: Api<Pod> = Api::namespaced(self.conn.client.clone(), &self.namespace);
        let pod = self.pod.clone();
        cx.start("pod to debug", move |out| async move {
            let choices = match pods.get(&pod).await {
                Ok(pod) => serde_json::to_value(&pod)
                    .map_err(|e| e.to_string())
                    .and_then(|pod| Choices::of(&pod)),
                Err(e) => Err(format!("{e:#}")),
            };
            out.send(DebugMessage::Loaded(choices));
        });
    }

    fn update(&mut self, message: DebugMessage, cx: &mut Context<Self>) {
        use DebugMessage as M;
        match message {
            M::Loaded(Ok(choices)) => {
                let wanted = self.wanted.take();
                let wanted = wanted.filter(|name| choices.containers.contains(name));
                self.target = wanted.or(choices.first).unwrap_or_default();
                self.containers = choices.containers;
                self.without_root |= choices.is_without_root;
                self.is_loaded = true;
            }
            M::Loaded(Err(e)) => self.error = Some(e),
            M::Image(image) => self.image = image,
            M::Target(target) => self.target = target,
            M::WithoutRoot(without_root) => self.without_root = without_root,
            M::Add => self.add(cx),
            M::Added(Ok(container)) => {
                let image = self.image.trim().to_string();
                cx.save(move || settings::save_debug_image(&image));
                cx.request(DebugFormRequest::OpenTerminal(container));
                cx.request(DebugFormRequest::Close);
            }
            M::Added(Err(e)) => {
                let text = format!("{e:#}");
                self.busy = false;
                self.is_root_refused = !self.without_root && debug::is_security_refusal(&text);
                self.error = Some(text);
            }
            M::Close => cx.request(DebugFormRequest::Close),
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use serde_json::json;

    use super::*;
    use crate::test_support::conn;

    fn send(form: &mut DebugForm, message: DebugMessage) -> Context<DebugForm> {
        let mut cx = Context::default();
        form.update(message, &mut cx);
        cx
    }

    fn pod() -> Value {
        json!({
            "metadata": {"annotations": {"kubectl.kubernetes.io/default-container": "web"}},
            "spec": {"containers": [{"name": "side"}, {"name": "web"}]},
            "status": {"phase": "Running"}
        })
    }

    fn loaded(pod: &Value, wanted: Option<&str>) -> DebugForm {
        let mut form = DebugForm::new(conn(), "shop", "web-1", wanted.map(String::from));
        form.image = DEFAULT_IMAGE.into();
        send(&mut form, DebugMessage::Loaded(Choices::of(pod)));
        form
    }

    #[test]
    fn it_looks_into_the_container_that_the_user_came_from() {
        assert_eq!(loaded(&pod(), Some("side")).target, "side");
        assert_eq!(loaded(&pod(), Some("gone")).target, "web");
        let form = loaded(&pod(), None);
        assert_eq!(form.target, "web");
        assert_eq!(form.targets().last().unwrap().1, LOOK_INTO_NOTHING);
        let mut plain = pod();
        plain["metadata"] = json!({});
        assert_eq!(loaded(&plain, None).target, "side");
    }

    #[test]
    fn a_pod_that_allows_no_root_starts_without() {
        assert!(!loaded(&pod(), None).without_root);
        let mut strict = pod();
        strict["spec"]["securityContext"] = json!({"runAsNonRoot": true});
        assert!(loaded(&strict, None).without_root);
    }

    #[test]
    fn nothing_is_added_to_a_pod_that_cannot_have_one() {
        let mut over = pod();
        over["status"]["phase"] = json!("Succeeded");
        let mut form = loaded(&over, None);
        assert!(form.error.is_some() && !form.can_add());
        assert_eq!(send(&mut form, DebugMessage::Add).changes(), 0);

        let mut form = loaded(&pod(), None);
        send(&mut form, DebugMessage::Image("  ".into()));
        assert_eq!(send(&mut form, DebugMessage::Add).changes(), 0);
        send(&mut form, DebugMessage::Image("alpine:3".into()));
        assert_eq!(send(&mut form, DebugMessage::Add).changes(), 1);
        // Not twice.
        assert_eq!(send(&mut form, DebugMessage::Add).changes(), 0);
    }

    #[test]
    fn a_refusal_for_security_settings_points_to_the_option() {
        let refusal = || {
            let text = "violates PodSecurity \"restricted:latest\"";
            DebugMessage::Added(Err(anyhow!(text)))
        };
        let mut form = loaded(&pod(), None);
        send(&mut form, DebugMessage::Add);
        let mut cx = send(&mut form, refusal());
        assert!(cx.take_requests().is_empty(), "the dialog stays open");
        assert!(form.is_root_refused && form.can_add());
        assert!(form.error.as_ref().unwrap().contains("PodSecurity"));

        send(&mut form, DebugMessage::WithoutRoot(true));
        send(&mut form, DebugMessage::Add);
        assert!(form.error.is_none() && !form.is_root_refused);
        // The option did not help.
        send(&mut form, refusal());
        assert!(form.error.is_some() && !form.is_root_refused);
    }

    #[test]
    fn a_new_one_gets_a_terminal() {
        let mut form = loaded(&pod(), None);
        let container = DebugContainer::new(&conn(), "shop", "web-1", "debug-abc");
        let mut cx = send(&mut form, DebugMessage::Added(Ok(container.clone())));
        assert_eq!(
            cx.take_requests(),
            [
                DebugFormRequest::OpenTerminal(container),
                DebugFormRequest::Close
            ]
        );
    }

    #[test]
    fn it_ends_with_the_last_one_who_has_it() {
        let container = DebugContainer::new(&conn(), "shop", "web-1", "debug-abc");
        let is_gone = container.test_watch();
        let other = container.clone();
        drop(container);
        assert!(!other.is_ended() && !is_gone());
        other.end();
        assert!(other.is_ended());
        drop(other);
        assert!(is_gone());
    }
}
