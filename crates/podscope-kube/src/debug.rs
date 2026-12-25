//! Debug containers: a container that is added to a running Pod, to look into
//! it with programs that the Pod does not have. See
//! <https://kubernetes.io/docs/concepts/workloads/pods/ephemeral-containers/>.
//!
//! Its main process only waits, and the terminal runs a shell beside it. A shell
//! as the main process would go on without end when the connection breaks.

use std::hash::{BuildHasher, RandomState};

use anyhow::{bail, Result};
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, Patch, PatchParams};
use kube::{Client, ResourceExt};
use serde_json::{json, Value};

use crate::exec;
use crate::manifest::explain;

pub const DEFAULT_IMAGE: &str = "busybox:1.37";

/// What the names of these containers start with.
const PREFIX: &str = "debug-";

/// The kubelet puts this on the copy of a static Pod that the API server has.
const MIRROR: &str = "kubernetes.io/config.mirror";

/// The waiting process ends when this file is there. No signal is needed for
/// that, which could hit a process of the user: in a container that looks into
/// another one, process 1 is the user's application.
const END: &str = "/tmp/.podscope-end";
/// There as soon as a terminal has come.
const USED: &str = "/tmp/.podscope-used";

/// How long it sleeps between two looks at the files.
const PAUSE_SECONDS: u32 = 2;
/// It ends by itself after a little less than 8 hours, because the looks take
/// some time too.
const ROUNDS: u32 = 14_100;
/// Without a terminal it ends after a minute. The image can take so long that
/// nobody waits for it any more.
const ROUNDS_UNUSED: u32 = 30;

/// The user "nobody", for a container that must not run as root.
const NOBODY: i64 = 65534;

#[derive(Clone, Debug, PartialEq)]
pub struct DebugRequest {
    pub image: String,
    /// The container whose processes can be seen.
    pub target: Option<String>,
    /// What a namespace with the `restricted` Pod security level demands.
    pub without_root: bool,
}

/// Whether a debug container can be added to a Pod.
pub fn can_debug(pod: &Value) -> bool {
    let is_over = matches!(
        pod["status"]["phase"].as_str(),
        Some("Succeeded" | "Failed")
    );
    let is_deleted = !pod["metadata"]["deletionTimestamp"].is_null();
    let is_static = !pod["metadata"]["annotations"][MIRROR].is_null();
    !is_over && !is_deleted && !is_static
}

/// The debug containers of a Pod that run now.
pub fn running(pod: &Value) -> Vec<String> {
    let all = pod["status"]["ephemeralContainerStatuses"].as_array();
    let running = all.into_iter().flatten().filter(|container| {
        // It has the start time in it.
        !container["state"]["running"].is_null()
    });
    let names = running.filter_map(|container| container["name"].as_str());
    names.map(String::from).collect()
}

/// Waits until it is told to end, at most 8 hours. It works with every shell.
fn waiting_command() -> [String; 3] {
    let script = format!(
        "mkdir -p /tmp; trap 'exit 0' TERM; n=0; \
         while [ ! -e {END} ] && [ $n -lt {ROUNDS} ]; do \
         if [ $n -ge {ROUNDS_UNUSED} ] && [ ! -e {USED} ]; then exit 0; fi; \
         n=$((n+1)); sleep {PAUSE_SECONDS}; done"
    );
    ["/bin/sh".into(), "-c".into(), script]
}

/// The shell of the terminal, which tells the waiting process that it is there.
pub fn shell_command() -> [String; 3] {
    let script = format!("touch {USED} 2>/dev/null; exec /bin/sh");
    ["/bin/sh".into(), "-c".into(), script]
}

/// The user that a container runs as, if the Pod says so and it is not root.
/// The files of the application can then be read.
fn user_of(pod: &Value, container: Option<&str>) -> Option<i64> {
    let all = pod["spec"]["containers"].as_array();
    let own = all
        .into_iter()
        .flatten()
        .find(|one| one["name"].as_str() == container)
        .and_then(|one| one["securityContext"]["runAsUser"].as_i64());
    let user = own.or_else(|| pod["spec"]["securityContext"]["runAsUser"].as_i64());
    user.filter(|user| *user > 0)
}

fn new_container(pod: &Value, name: &str, request: &DebugRequest) -> Value {
    let mut container = json!({
        "name": name,
        "image": request.image,
        "command": waiting_command(),
        "stdin": false,
        "tty": false,
    });
    if let Some(target) = &request.target {
        container["targetContainerName"] = json!(target);
    }
    if request.without_root {
        let user = user_of(pod, request.target.as_deref()).unwrap_or(NOBODY);
        container["securityContext"] = json!({
            "runAsNonRoot": true,
            "runAsUser": user,
            "allowPrivilegeEscalation": false,
            "capabilities": {"drop": ["ALL"]},
            "seccompProfile": {"type": "RuntimeDefault"},
        });
    }
    container
}

/// Five letters and digits, like those that Kubernetes puts at the end of a
/// name.
pub(crate) fn random_ending() -> String {
    const LETTERS: &[u8] = b"bcdfghjklmnpqrstvwxz2456789";
    // Its keys are random.
    let mut number = RandomState::new().hash_one(0) as usize;
    let letter = |_| {
        let letter = LETTERS[number % LETTERS.len()];
        number /= LETTERS.len();
        char::from(letter)
    };
    (0..5).map(letter).collect()
}

/// Adds a debug container to a Pod and returns its name.
pub async fn add(
    client: &Client,
    namespace: &str,
    pod: &str,
    request: &DebugRequest,
) -> Result<String> {
    let pods: Api<Pod> = Api::namespaced(client.clone(), namespace);
    let live = pods.get(pod).await.map_err(explain)?;
    let name = format!("{PREFIX}{}", random_ending());
    let object = serde_json::to_value(&live)?;
    if !can_debug(&object) {
        bail!("Pod {pod} is over, being deleted, or static. No debug container can be added.");
    }
    let container = new_container(&object, &name, request);
    // A list of containers is merged by their names.
    let change = Patch::Strategic(json!({
        "metadata": {"uid": live.uid()},
        "spec": {"ephemeralContainers": [container]},
    }));
    pods.patch_ephemeral_containers(pod, &PatchParams::default(), &change)
        .await
        .map_err(explain)?;
    Ok(name)
}

/// Tells the waiting process of a debug container to end, and with it the
/// container.
pub async fn end(client: &Client, namespace: &str, pod: &str, name: &str) -> Result<()> {
    let command = ["touch", END];
    match exec::run(client, namespace, pod, name, &command).await? {
        Ok(()) => Ok(()),
        Err(problem) => bail!("{problem:?}"),
    }
}

/// Whether a request to run a program is that of [`end`]. It only stops what
/// Podscope has started, so it is allowed when nothing may be changed.
pub(crate) fn is_end(query: &str) -> bool {
    let values = |key: &'static str| {
        let pairs = query.split('&').filter_map(|pair| pair.split_once('='));
        let own = pairs.filter(move |(name, _)| *name == key);
        own.map(|(_, value)| value.replace("%2F", "/"))
    };
    let is_ours = |name: String| name.starts_with(PREFIX);
    values("command").eq(["touch", END]) && values("container").next().is_some_and(is_ours)
}

/// How far a debug container is.
#[derive(Clone, Debug, PartialEq)]
pub enum DebugState {
    /// It does not run yet, perhaps for this reason.
    Starting(Option<String>),
    Running,
    /// It has ended, or never comes.
    Ended(String),
}

pub fn state(pod: &Pod, name: &str) -> DebugState {
    let said = |reason: &Option<String>, message: &Option<String>| {
        let parts = [reason, message].into_iter().flatten();
        let parts: Vec<&str> = parts
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .collect();
        (!parts.is_empty()).then(|| parts.join(": "))
    };
    let status = pod.status.as_ref();
    let all = status.and_then(|status| status.ephemeral_container_statuses.as_ref());
    let own = all.and_then(|all| all.iter().find(|one| one.name == name));
    let state = own.and_then(|own| own.state.as_ref());
    if let Some(ended) = state.and_then(|state| state.terminated.as_ref()) {
        let why = said(&ended.reason, &ended.message);
        let code = format!("exit code {}", ended.exit_code);
        return DebugState::Ended(format!(
            "The debug container has ended: {}",
            why.unwrap_or(code)
        ));
    }
    if pod.metadata.deletion_timestamp.is_some() {
        return DebugState::Ended("The Pod is being deleted.".into());
    }
    let phase = status.and_then(|status| status.phase.as_deref());
    if matches!(phase, Some("Succeeded" | "Failed")) {
        return DebugState::Ended("The Pod has ended.".into());
    }
    if state.is_some_and(|state| state.running.is_some()) {
        return DebugState::Running;
    }
    let waiting = state.and_then(|state| state.waiting.as_ref());
    let waiting = waiting.filter(|waiting| {
        // This is what every container goes through.
        !matches!(
            waiting.reason.as_deref(),
            Some("ContainerCreating" | "PodInitializing")
        )
    });
    DebugState::Starting(waiting.and_then(|waiting| said(&waiting.reason, &waiting.message)))
}

/// Whether the cluster refused a container for what it is allowed to do. It can
/// be the Pod security level of the namespace, or a policy of somebody else.
pub fn is_security_refusal(message: &str) -> bool {
    let message = message.to_lowercase();
    [
        "violates podsecurity",
        "securitycontext",
        "runasnonroot",
        "runasuser",
        "allowprivilegeescalation",
        "seccomp",
        "capabilities",
        "privileged",
        "as root",
        "non-root",
    ]
    .iter()
    .any(|sign| message.contains(sign))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(target: Option<&str>, without_root: bool) -> DebugRequest {
        DebugRequest {
            image: DEFAULT_IMAGE.into(),
            target: target.map(String::from),
            without_root,
        }
    }

    #[test]
    fn only_a_pod_that_runs_can_have_a_debug_container() {
        assert!(can_debug(&json!({"status": {"phase": "Running"}})));
        assert!(can_debug(&json!({"status": {"phase": "Pending"}})));
        for pod in [
            json!({"status": {"phase": "Succeeded"}}),
            json!({"status": {"phase": "Failed"}}),
            json!({"metadata": {"deletionTimestamp": "2026-01-01T00:00:00Z"}}),
            json!({"metadata": {"annotations": {MIRROR: "abc"}}}),
        ] {
            assert!(!can_debug(&pod), "{pod}");
        }
    }

    #[test]
    fn it_waits_without_input_and_looks_into_the_container() {
        let container = new_container(&json!({}), "debug-abc", &request(Some("web"), false));
        assert_eq!(container["name"], "debug-abc");
        assert_eq!(container["image"], DEFAULT_IMAGE);
        assert_eq!(container["targetContainerName"], "web");
        assert_eq!(container["stdin"], false);
        assert_eq!(container["tty"], false);
        assert!(container["securityContext"].is_null());
        let alone = new_container(&json!({}), "debug-abc", &request(None, false));
        assert!(alone["targetContainerName"].is_null());
    }

    #[test]
    fn it_ends_by_a_file_and_never_sends_a_signal() {
        let [shell, flag, script] = waiting_command();
        assert_eq!((shell.as_str(), flag.as_str()), ("/bin/sh", "-c"));
        assert!(script.contains(&format!("[ ! -e {END} ]")));
        assert!(!script.contains("kill"));
        // The time of the looks comes on top of the pauses.
        let hours = f64::from(ROUNDS * PAUSE_SECONDS) / 3600.0;
        assert!((7.5..8.0).contains(&hours), "{hours}");
        assert!(shell_command()[2].contains(USED));
    }

    #[test]
    fn without_root_it_is_what_the_restricted_level_demands() {
        let user = |pod: &Value| {
            let container = new_container(pod, "debug-abc", &request(Some("web"), true));
            let security = container["securityContext"].clone();
            assert_eq!(security["runAsNonRoot"], true);
            assert_eq!(security["allowPrivilegeEscalation"], false);
            assert_eq!(security["capabilities"]["drop"], json!(["ALL"]));
            assert_eq!(security["seccompProfile"]["type"], "RuntimeDefault");
            security["runAsUser"].as_i64().unwrap()
        };
        assert_eq!(user(&json!({})), NOBODY);
        // It can read what the application can.
        let mut pod = json!({"spec": {
            "securityContext": {"runAsUser": 1000}, "containers": [{"name": "web"}]
        }});
        assert_eq!(user(&pod), 1000);
        pod["spec"]["containers"][0]["securityContext"] = json!({"runAsUser": 2000});
        assert_eq!(user(&pod), 2000);
        pod["spec"]["containers"][0]["securityContext"] = json!({"runAsUser": 0});
        assert_eq!(user(&pod), NOBODY);
    }

    #[test]
    fn names_differ() {
        let names: std::collections::HashSet<_> = (0..50).map(|_| random_ending()).collect();
        assert!(names.len() > 45);
        assert!(names.iter().all(|name| name.len() == 5));
    }

    fn pod(state: Value) -> Pod {
        serde_json::from_value(json!({"status": {"phase": "Running",
        "ephemeralContainerStatuses": [
            {"name": "debug-other", "state": {"running": {}}, "ready": false,
             "restartCount": 0, "image": "", "imageID": ""},
            {"name": "debug-abc", "state": state, "ready": false,
             "restartCount": 0, "image": "", "imageID": ""}
        ]}}))
        .unwrap()
    }

    #[test]
    fn it_says_why_it_does_not_run() {
        let of = |value| state(&pod(value), "debug-abc");
        assert_eq!(
            state(&pod(json!({})), "debug-new"),
            DebugState::Starting(None)
        );
        let creating = json!({"waiting": {"reason": "ContainerCreating"}});
        assert_eq!(of(creating), DebugState::Starting(None));
        let pull = json!({"waiting": {"reason": "ImagePullBackOff", "message": "Back-off"}});
        assert_eq!(
            of(pull),
            DebugState::Starting(Some("ImagePullBackOff: Back-off".into()))
        );
        assert_eq!(of(json!({"running": {}})), DebugState::Running);
        let ended = json!({"terminated": {"exitCode": 127, "reason": "StartError",
            "message": "no /bin/sh"}});
        assert_eq!(
            of(ended),
            DebugState::Ended("The debug container has ended: StartError: no /bin/sh".into())
        );
        let mut over = pod(json!({}));
        over.status.as_mut().unwrap().phase = Some("Failed".into());
        assert!(matches!(state(&over, "debug-abc"), DebugState::Ended(_)));
    }

    #[test]
    fn running_ones_are_known_by_their_state() {
        let pod = json!({"status": {"ephemeralContainerStatuses": [
            {"name": "debug-a", "state": {"running": {"startedAt": "2026-01-01T00:00:00Z"}}},
            {"name": "debug-b", "state": {"terminated": {"exitCode": 0}}},
            {"name": "debug-c", "state": {"waiting": {"reason": "ImagePullBackOff"}}},
        ]}});
        assert_eq!(running(&pod), ["debug-a"]);
        assert!(running(&json!({})).is_empty());
    }

    #[test]
    fn refusals_about_security_settings_are_recognized() {
        for message in [
            r#"pods "web" is forbidden: violates PodSecurity "restricted:latest": allowPrivilegeEscalation != false"#,
            r#"admission webhook "validate.kyverno.svc" denied the request: spec.ephemeralContainers[*].securityContext.capabilities.drop"#,
            "Running as root is not allowed",
        ] {
            assert!(is_security_refusal(message), "{message}");
        }
        for message in [
            r#"pods "web" is forbidden: User "me" cannot patch resource "pods/ephemeralcontainers""#,
            "timed out",
        ] {
            assert!(!is_security_refusal(message), "{message}");
        }
    }
}
