//! What the details of an object say about it: its state in a few words, and
//! the fields that matter for its kind. Follows the Kubernetes API reference,
//! <https://kubernetes.io/docs/reference/kubernetes-api/>.

use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::jiff::Timestamp;
use serde_json::Value;

use crate::deployment_status::DeploymentStatus;
use crate::related::{self, Reference};
use crate::rows::format_age;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    Ok,
    Warning,
    Error,
    Neutral,
}

/// How the object is doing.
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub tone: Tone,
    pub text: String,
    /// Why, if the cluster says so.
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub label: String,
    pub value: String,
    /// The object that the value names.
    pub link: Option<Reference>,
    /// The exact value, when `value` is a short form.
    pub exact: String,
}

/// Something with a name and fields of its own, like a container.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub title: String,
    pub state: Option<State>,
    pub fields: Vec<Field>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Condition {
    pub name: String,
    pub tone: Tone,
    pub status: String,
    pub reason: String,
    pub message: String,
    pub since: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    Fields(Vec<Field>),
    Cards(Vec<Card>),
    Conditions(Vec<Condition>),
    /// Column names and rows.
    Table(Vec<&'static str>, Vec<Vec<Field>>),
    Tags(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub title: &'static str,
    pub content: Content,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub state: Option<State>,
    pub sections: Vec<Section>,
    /// Whether the sections are made for this kind. Otherwise the columns of
    /// its table say more.
    pub known_kind: bool,
}

// ------------------------------------------------------------- reading ---

fn text<'a>(value: &'a Value, path: &str) -> &'a str {
    value
        .pointer(path)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn number(value: &Value, path: &str) -> i64 {
    value
        .pointer(path)
        .and_then(Value::as_i64)
        .unwrap_or_default()
}

fn list<'a>(value: &'a Value, path: &str) -> &'a [Value] {
    let list = value.pointer(path).and_then(Value::as_array);
    list.map_or(&[], Vec::as_slice)
}

/// A string or a number, as fields such as ports and percentages can be both.
fn plain(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(_) | Value::Bool(_) => value.to_string(),
        _ => String::new(),
    }
}

fn plain_at(value: &Value, path: &str) -> String {
    value.pointer(path).map(plain).unwrap_or_default()
}

fn strings(value: &Value, path: &str) -> String {
    let items: Vec<String> = list(value, path).iter().map(plain).collect();
    items.join(", ")
}

fn unix(time: &str) -> Option<i64> {
    time.parse::<Timestamp>().ok().map(|t| t.as_second())
}

fn ago(time: &str) -> String {
    match unix(time) {
        Some(_) => format!("{} ago", format_age(unix(time))),
        None => String::new(),
    }
}

fn duration(seconds: i64) -> String {
    match seconds {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m {}s", s / 60, s % 60),
        s => format!("{}h {}m", s / 3600, s % 3600 / 60),
    }
}

fn field(label: &str, value: impl Into<String>) -> Field {
    Field {
        label: label.to_string(),
        value: value.into(),
        link: None,
        exact: String::new(),
    }
}

fn time_field(label: &str, time: &str) -> Field {
    Field {
        exact: time.to_string(),
        ..field(label, ago(time))
    }
}

fn link(label: &str, group: &str, kind: &str, namespace: &str, name: &str) -> Field {
    Field {
        link: Some(Reference {
            group: group.to_string(),
            kind: kind.to_string(),
            namespace: namespace.to_string(),
            name: name.to_string(),
        }),
        ..field(label, name)
    }
}

/// A link to an object in a field with `apiVersion`, `kind` and `name`.
fn typed_link(label: &str, target: &Value, namespace: &str) -> Field {
    let api_version = text(target, "/apiVersion");
    let group = api_version.rsplit_once('/').map_or("", |(group, _)| group);
    let (kind, name) = (text(target, "/kind"), text(target, "/name"));
    Field {
        value: format!("{kind} {name}"),
        ..link(label, group, kind, namespace, name)
    }
}

fn state(tone: Tone, text: impl Into<String>, reason: &str) -> State {
    State {
        tone,
        text: text.into(),
        reason: reason.to_string(),
    }
}

/// Collects sections and leaves out what is empty.
#[derive(Default)]
struct Sections(Vec<Section>);

impl Sections {
    fn fields(&mut self, title: &'static str, fields: Vec<Field>) {
        let fields: Vec<Field> = fields.into_iter().filter(|f| !f.value.is_empty()).collect();
        if !fields.is_empty() {
            self.push(title, Content::Fields(fields));
        }
    }

    fn cards(&mut self, title: &'static str, mut cards: Vec<Card>) {
        for card in &mut cards {
            card.fields.retain(|f| !f.value.is_empty());
        }
        if !cards.is_empty() {
            self.push(title, Content::Cards(cards));
        }
    }

    fn table(&mut self, title: &'static str, columns: Vec<&'static str>, rows: Vec<Vec<Field>>) {
        if !rows.is_empty() {
            self.push(title, Content::Table(columns, rows));
        }
    }

    fn tags(&mut self, title: &'static str, tags: Vec<String>) {
        if !tags.is_empty() {
            self.push(title, Content::Tags(tags));
        }
    }

    fn conditions(&mut self, object: &Value) {
        let conditions = conditions(object);
        if !conditions.is_empty() {
            self.push("Conditions", Content::Conditions(conditions));
        }
    }

    fn links_to(&self, to: &Reference) -> bool {
        let is = |fields: &[Field]| fields.iter().any(|f| f.link.as_ref() == Some(to));
        self.0.iter().any(|section| match &section.content {
            Content::Fields(fields) => is(fields),
            Content::Cards(cards) => cards.iter().any(|card| is(&card.fields)),
            Content::Table(_, rows) => rows.iter().any(|row| is(row)),
            Content::Conditions(_) | Content::Tags(_) => false,
        })
    }

    fn push(&mut self, title: &'static str, content: Content) {
        self.0.push(Section { title, content });
    }
}

// ---------------------------------------------------------- conditions ---

/// Whether a condition is good news. Most are when they are true.
fn condition_tone(name: &str, status: &str, reason: &str) -> Tone {
    // The pod is done, so it is not ready on purpose.
    if status == "False" && matches!(reason, "PodCompleted" | "JobComplete") {
        return Tone::Neutral;
    }
    let bad_when_true = name.ends_with("Pressure")
        || name.ends_with("Failure")
        || matches!(
            name,
            "Failed" | "FailureTarget" | "Stalled" | "NetworkUnavailable" | "DisruptionTarget"
        );
    let passing = matches!(
        name,
        "Reconciling"
            | "Suspended"
            | "ScalingLimited"
            | "ScaledToZero"
            | "Complete"
            | "SuccessCriteriaMet"
    );
    match (status, bad_when_true) {
        ("True", true) => Tone::Error,
        ("False", true) => Tone::Ok,
        ("True", _) if name == "ScalingLimited" => Tone::Warning,
        ("True", _) if matches!(name, "Reconciling" | "Suspended") => Tone::Neutral,
        ("True", _) => Tone::Ok,
        ("False", _) if passing => Tone::Neutral,
        ("False", _) => Tone::Error,
        _ => Tone::Warning,
    }
}

fn conditions(object: &Value) -> Vec<Condition> {
    list(object, "/status/conditions")
        .iter()
        .map(|c| {
            let (name, status) = (text(c, "/type"), text(c, "/status"));
            Condition {
                name: name.to_string(),
                tone: condition_tone(name, status, text(c, "/reason")),
                status: status.to_string(),
                reason: text(c, "/reason").to_string(),
                message: text(c, "/message").to_string(),
                since: ago(text(c, "/lastTransitionTime")),
            }
        })
        .collect()
}

fn condition<'a>(object: &'a Value, name: &str) -> Option<&'a Value> {
    let mut all = list(object, "/status/conditions").iter();
    all.find(|c| text(c, "/type") == name)
}

/// For kinds that report a "Ready" condition, as custom resources often do.
fn ready_state(object: &Value) -> Option<State> {
    if object.pointer("/spec/suspend") == Some(&Value::Bool(true)) {
        return Some(state(Tone::Neutral, "Suspended", ""));
    }
    let ready = condition(object, "Ready")?;
    let message = text(ready, "/message");
    Some(match text(ready, "/status") {
        "True" => state(Tone::Ok, "Ready", message),
        "False" => state(Tone::Error, "Not ready", message),
        _ => state(Tone::Warning, "Readiness unknown", message),
    })
}

// ---------------------------------------------------------- containers ---

fn exit_text(terminated: &Value) -> String {
    let mut out = format!("Exit code {}", number(terminated, "/exitCode"));
    let reason = text(terminated, "/reason");
    if !reason.is_empty() && !matches!(reason, "Error" | "Completed") {
        out.push_str(&format!(" ({reason})"));
    }
    let when = ago(text(terminated, "/finishedAt"));
    if !when.is_empty() {
        out.push_str(&format!(", {when}"));
    }
    out
}

/// Reasons a container waits for that are a part of every start.
fn is_starting(reason: &str) -> bool {
    matches!(reason, "" | "ContainerCreating" | "PodInitializing")
}

fn container_state(status: &Value, app: bool) -> State {
    if let Some(waiting) = status.pointer("/state/waiting") {
        let reason = text(waiting, "/reason");
        return if is_starting(reason) {
            state(Tone::Warning, "Starting", "")
        } else {
            state(Tone::Error, reason, text(waiting, "/message"))
        };
    }
    if let Some(ended) = status.pointer("/state/terminated") {
        return if number(ended, "/exitCode") == 0 {
            state(Tone::Neutral, "Completed", "")
        } else {
            let reason = text(ended, "/reason");
            let reason = if reason.is_empty() { "Failed" } else { reason };
            state(Tone::Error, reason, text(ended, "/message"))
        };
    }
    if status.pointer("/state/running").is_some() {
        return if status["ready"] == true || !app {
            state(Tone::Ok, "Running", "")
        } else {
            state(Tone::Warning, "Not ready", "")
        };
    }
    state(Tone::Neutral, "Not started", "")
}

fn probe_text(probe: &Value) -> String {
    let what = if let Some(http) = probe.get("httpGet") {
        format!("GET :{}{}", plain_at(http, "/port"), text(http, "/path"))
    } else if let Some(tcp) = probe.get("tcpSocket") {
        format!("TCP :{}", plain_at(tcp, "/port"))
    } else if let Some(grpc) = probe.get("grpc") {
        format!("gRPC :{}", plain_at(grpc, "/port"))
    } else if probe.get("exec").is_some() {
        "runs a command".to_string()
    } else {
        return String::new();
    };
    // Kubernetes checks every 10 seconds unless told otherwise.
    let every = match number(probe, "/periodSeconds") {
        0 => 10,
        seconds => seconds,
    };
    format!("{what}, every {every}s")
}

/// "100m, at most 500m": what is requested and the limit.
fn resource_text(container: &Value, resource: &str) -> String {
    let get = |kind: &str| plain_at(container, &format!("/resources/{kind}/{resource}"));
    match (get("requests"), get("limits")) {
        (request, limit) if request.is_empty() && limit.is_empty() => String::new(),
        (request, limit) if limit.is_empty() => format!("{request}, no limit"),
        (request, limit) if request.is_empty() || request == limit => format!("at most {limit}"),
        (request, limit) => format!("{request}, at most {limit}"),
    }
}

fn container_card(container: &Value, status: Option<&Value>, app: bool) -> Card {
    let ports: Vec<String> = list(container, "/ports")
        .iter()
        .map(|port| {
            let protocol = match text(port, "/protocol") {
                "" | "TCP" => String::new(),
                other => format!("/{other}"),
            };
            let number = plain_at(port, "/containerPort");
            match text(port, "/name") {
                "" => format!("{number}{protocol}"),
                name => format!("{number}{protocol} ({name})"),
            }
        })
        .collect();
    let mounts: Vec<String> = list(container, "/volumeMounts")
        .iter()
        .map(|m| format!("{} at {}", text(m, "/name"), text(m, "/mountPath")))
        // Added to every container by the cluster.
        .filter(|m| !m.ends_with("/var/run/secrets/kubernetes.io/serviceaccount"))
        .collect();
    let mut fields = vec![field("Image", text(container, "/image"))];
    if let Some(status) = status {
        if let Some(started) = status.pointer("/state/running/startedAt") {
            fields.push(time_field("Started", started.as_str().unwrap_or_default()));
        }
        if let Some(ended) = status.pointer("/state/terminated") {
            fields.push(field("Ended", exit_text(ended)));
        }
        if number(status, "/restartCount") > 0 {
            fields.push(field(
                "Restarts",
                number(status, "/restartCount").to_string(),
            ));
        }
        if let Some(ended) = status.pointer("/lastState/terminated") {
            fields.push(field("Previous run", exit_text(ended)));
        }
    }
    fields.push(field("Ports", ports.join(", ")));
    fields.push(field("CPU", resource_text(container, "cpu")));
    fields.push(field("Memory", resource_text(container, "memory")));
    for (label, name) in [
        ("Startup probe", "startupProbe"),
        ("Readiness probe", "readinessProbe"),
        ("Liveness probe", "livenessProbe"),
    ] {
        fields.push(field(label, probe_text(&container[name])));
    }
    fields.push(field("Mounts", mounts.join("\n")));
    Card {
        title: text(container, "/name").to_string(),
        state: status.map(|status| container_state(status, app)),
        fields,
    }
}

/// The containers of a pod, or of the pods that a workload makes.
fn containers(sections: &mut Sections, pod_spec: &Value, status: Option<&Value>) {
    let cards = |containers: &str, statuses: &str, app: bool| -> Vec<Card> {
        list(pod_spec, containers)
            .iter()
            .map(|container| {
                let status = status.and_then(|status| {
                    let mut all = list(status, statuses).iter();
                    all.find(|s| text(s, "/name") == text(container, "/name"))
                });
                container_card(container, status, app)
            })
            .collect()
    };
    sections.cards(
        "Containers",
        cards("/containers", "/containerStatuses", true),
    );
    sections.cards(
        "Init containers",
        cards("/initContainers", "/initContainerStatuses", false),
    );
}

/// The objects that a pod needs: configuration, secrets, claims and identity.
fn uses(pod_spec: &Value, namespace: &str) -> Vec<Field> {
    let mut found: Vec<Field> = Vec::new();
    let mut add = |kind: &str, name: &str| {
        let field = link(kind, "", kind, namespace, name);
        if !name.is_empty() && !found.contains(&field) {
            found.push(field);
        }
    };
    add("ServiceAccount", text(pod_spec, "/serviceAccountName"));
    for volume in list(pod_spec, "/volumes") {
        add(
            "PersistentVolumeClaim",
            text(volume, "/persistentVolumeClaim/claimName"),
        );
        add("ConfigMap", text(volume, "/configMap/name"));
        add("Secret", text(volume, "/secret/secretName"));
        // The certificate that every pod gets for the API server.
        for source in list(volume, "/projected/sources") {
            if text(source, "/configMap/name") != "kube-root-ca.crt" {
                add("ConfigMap", text(source, "/configMap/name"));
            }
            add("Secret", text(source, "/secret/name"));
        }
    }
    let all = ["/initContainers", "/containers"];
    for container in all.iter().flat_map(|path| list(pod_spec, path)) {
        for from in list(container, "/envFrom") {
            add("ConfigMap", text(from, "/configMapRef/name"));
            add("Secret", text(from, "/secretRef/name"));
        }
        for var in list(container, "/env") {
            add("ConfigMap", text(var, "/valueFrom/configMapKeyRef/name"));
            add("Secret", text(var, "/valueFrom/secretKeyRef/name"));
        }
    }
    for secret in list(pod_spec, "/imagePullSecrets") {
        add("Secret", text(secret, "/name"));
    }
    found
}

fn labels_text(value: &Value, path: &str) -> Vec<String> {
    let labels = value.pointer(path).and_then(Value::as_object);
    let labels = labels.into_iter().flatten();
    labels.map(|(k, v)| format!("{k}={}", plain(v))).collect()
}

fn selector(spec: &Value) -> Vec<String> {
    let mut all = labels_text(spec, "/selector/matchLabels");
    for rule in list(spec, "/selector/matchExpressions") {
        let (key, operator) = (text(rule, "/key"), text(rule, "/operator"));
        let values = strings(rule, "/values");
        all.push(format!("{key} {operator} {values}").trim_end().to_string());
    }
    all
}

// ----------------------------------------------------------- the kinds ---

fn pod_state(object: &Value) -> State {
    let status = &object["status"];
    if !text(object, "/metadata/deletionTimestamp").is_empty() {
        return state(Tone::Warning, "Terminating", "");
    }
    let phase = text(status, "/phase");
    let own_reason = text(status, "/reason");
    if phase == "Succeeded" {
        return state(Tone::Ok, "Completed", "");
    }
    if phase == "Failed" && !own_reason.is_empty() {
        // Such as "Evicted".
        return state(Tone::Error, own_reason, text(status, "/message"));
    }
    let of = |path: &str, app: bool| -> Vec<(String, State)> {
        let all = list(status, path).iter();
        all.map(|s| {
            let mut state = container_state(s, app);
            // It has just ended, or waits after its last run did.
            let ended = ["/state/terminated", "/lastState/terminated"];
            if let Some(ended) = ended.iter().find_map(|path| s.pointer(path)) {
                state.reason = exit_text(ended);
            }
            (text(s, "/name").to_string(), state)
        })
        .collect()
    };
    let mut all = of("/initContainerStatuses", false);
    all.extend(of("/containerStatuses", true));
    if let Some((name, failed)) = all.iter().find(|(_, s)| s.tone == Tone::Error) {
        let reason = if failed.reason.is_empty() {
            format!("Container {name}")
        } else {
            format!("Container {name}: {}", failed.reason)
        };
        return state(Tone::Error, failed.text.clone(), &reason);
    }
    match phase {
        "Running" => match all.iter().find(|(_, s)| s.tone == Tone::Warning) {
            Some((name, _)) => state(
                Tone::Warning,
                "Running, but not ready",
                &format!("Waiting for container {name}"),
            ),
            None => state(Tone::Ok, "Running", ""),
        },
        "Pending" => {
            let scheduled = condition(object, "PodScheduled");
            let waiting = scheduled.filter(|c| text(c, "/status") == "False");
            match waiting {
                Some(c) => state(Tone::Warning, "Not scheduled", text(c, "/message")),
                None => state(Tone::Warning, "Starting", ""),
            }
        }
        "Failed" => state(Tone::Error, "Failed", text(status, "/message")),
        _ => state(Tone::Warning, "Unknown", text(status, "/message")),
    }
}

fn pod(object: &Value, namespace: &str, sections: &mut Sections) -> State {
    let (spec, status) = (&object["spec"], &object["status"]);
    let mut runs = vec![
        link("Node", "", "Node", "", text(spec, "/nodeName")),
        field("Pod IP", text(status, "/podIP")),
        time_field("Started", text(status, "/startTime")),
        field("Restart policy", text(spec, "/restartPolicy")),
        field("QoS class", text(status, "/qosClass")),
        field("Priority class", text(spec, "/priorityClassName")),
    ];
    if spec["hostNetwork"] == true {
        runs.push(field("Network", "Uses that of the node"));
    }
    sections.fields("Runs on", runs);
    containers(sections, spec, Some(status));
    sections.fields("Uses", uses(spec, namespace));
    sections.conditions(object);
    pod_state(object)
}

/// "2 of 3 ready", and how good that is.
fn replica_state(ready: i64, wanted: i64) -> State {
    let text = format!("{ready} of {wanted} ready");
    match ready {
        _ if wanted == 0 => state(Tone::Neutral, "Scaled to zero", ""),
        n if n >= wanted => state(Tone::Ok, text, ""),
        0 => state(Tone::Error, text, ""),
        _ => state(Tone::Warning, text, ""),
    }
}

fn workload(kind: &str, object: &Value, namespace: &str, sections: &mut Sections) -> State {
    let (spec, status) = (&object["spec"], &object["status"]);
    let template = &spec["template"]["spec"];
    let count = |path: &str| number(status, path).to_string();
    let is_daemon_set = kind == "DaemonSet";
    // Without the field there is one replica.
    let wanted = if is_daemon_set {
        number(status, "/desiredNumberScheduled")
    } else {
        spec["replicas"].as_i64().unwrap_or(1)
    };
    let ready = if is_daemon_set {
        number(status, "/numberReady")
    } else {
        number(status, "/readyReplicas")
    };
    let mut fields = vec![field("Replicas", format!("{ready} ready of {wanted}"))];
    match kind {
        "Deployment" => {
            fields.push(field("Up to date", count("/updatedReplicas")));
            fields.push(field("Available", count("/availableReplicas")));
            let strategy = text(spec, "/strategy/type");
            let surge = plain_at(spec, "/strategy/rollingUpdate/maxSurge");
            let missing = plain_at(spec, "/strategy/rollingUpdate/maxUnavailable");
            fields.push(field(
                "Strategy",
                if surge.is_empty() && missing.is_empty() {
                    strategy.to_string()
                } else {
                    format!("{strategy}, up to {surge} extra and {missing} missing")
                },
            ));
            fields.push(field(
                "Revision",
                text(
                    object,
                    "/metadata/annotations/deployment.kubernetes.io~1revision",
                ),
            ));
        }
        "DaemonSet" => {
            fields.push(field("Up to date", count("/updatedNumberScheduled")));
            fields.push(field("Available", count("/numberAvailable")));
            fields.push(field("Strategy", text(spec, "/updateStrategy/type")));
        }
        "StatefulSet" => {
            fields.push(field("Up to date", count("/updatedReplicas")));
            fields.push(link(
                "Service",
                "",
                "Service",
                namespace,
                text(spec, "/serviceName"),
            ));
            fields.push(field("Pod management", text(spec, "/podManagementPolicy")));
            fields.push(field("Strategy", text(spec, "/updateStrategy/type")));
        }
        _ => fields.push(field("Available", count("/availableReplicas"))),
    }
    let nodes = labels_text(template, "/nodeSelector");
    fields.push(field("Node selector", nodes.join(", ")));
    sections.fields("Replicas", fields);
    containers(sections, template, None);
    let claims = list(spec, "/volumeClaimTemplates").iter().map(|claim| {
        let size = plain_at(claim, "/spec/resources/requests/storage");
        field(text(claim, "/metadata/name"), size)
    });
    sections.fields("Storage for each pod", claims.collect());
    sections.fields("Uses", uses(template, namespace));
    sections.tags("Pod selector", selector(spec));
    sections.conditions(object);

    let deployment = (kind == "Deployment")
        .then(|| serde_json::from_value::<Deployment>(object.clone()).ok())
        .flatten();
    let mut result = replica_state(ready, wanted);
    if let Some(deployment) = deployment {
        let status = DeploymentStatus::of(&deployment);
        result.reason = status.description().to_string();
        if spec["paused"] == true {
            result.text.push_str(", rollouts paused");
        }
    }
    result
}

fn job(object: &Value, namespace: &str, sections: &mut Sections) -> State {
    let (spec, status) = (&object["spec"], &object["status"]);
    let started = text(status, "/startTime");
    let ended = text(status, "/completionTime");
    let took = match (unix(started), unix(ended)) {
        (Some(from), Some(to)) => duration((to - from).max(0)),
        _ => String::new(),
    };
    let wanted = spec["completions"].as_i64().unwrap_or(1);
    let done = number(status, "/succeeded");
    let some = |path: &str| match number(status, path) {
        0 => String::new(),
        n => n.to_string(),
    };
    sections.fields(
        "Progress",
        vec![
            field("Completions", format!("{done} of {wanted}")),
            field("Running pods", some("/active")),
            field("Failed pods", some("/failed")),
            time_field("Started", started),
            time_field("Finished", ended),
            field("Took", took),
            field("Parallelism", plain_at(spec, "/parallelism")),
            field("Backoff limit", plain_at(spec, "/backoffLimit")),
            field(
                "Time limit",
                match number(spec, "/activeDeadlineSeconds") {
                    0 => String::new(),
                    seconds => duration(seconds),
                },
            ),
        ],
    );
    containers(sections, &spec["template"]["spec"], None);
    sections.fields("Uses", uses(&spec["template"]["spec"], namespace));
    sections.conditions(object);
    let is = |name: &str| condition(object, name).filter(|c| text(c, "/status") == "True");
    if let Some(failed) = is("Failed") {
        state(Tone::Error, "Failed", text(failed, "/message"))
    } else if is("Complete").is_some() {
        state(Tone::Ok, "Completed", "")
    } else if spec["suspend"] == true {
        state(Tone::Neutral, "Suspended", "")
    } else {
        state(Tone::Ok, "Running", "")
    }
}

fn cron_job(object: &Value, namespace: &str, sections: &mut Sections) -> State {
    let (spec, status) = (&object["spec"], &object["status"]);
    let policy = match text(spec, "/concurrencyPolicy") {
        "Forbid" => "Skipped while the last run is still going",
        "Replace" => "Replaces a run that is still going",
        "Allow" => "Can overlap",
        other => other,
    };
    let mut fields = vec![
        field("Schedule", text(spec, "/schedule")),
        field("Time zone", text(spec, "/timeZone")),
        time_field("Last run", text(status, "/lastScheduleTime")),
        time_field("Last success", text(status, "/lastSuccessfulTime")),
        field("Concurrency", policy),
        field(
            "Jobs kept",
            format!(
                "{} successful, {} failed",
                spec["successfulJobsHistoryLimit"].as_i64().unwrap_or(3),
                spec["failedJobsHistoryLimit"].as_i64().unwrap_or(1)
            ),
        ),
    ];
    for job in list(status, "/active") {
        fields.push(link(
            "Running now",
            "batch",
            "Job",
            namespace,
            text(job, "/name"),
        ));
    }
    sections.fields("Schedule", fields);
    let template = &spec["jobTemplate"]["spec"]["template"]["spec"];
    containers(sections, template, None);
    sections.fields("Uses", uses(template, namespace));
    if spec["suspend"] == true {
        state(Tone::Neutral, "Suspended", "No new runs are started")
    } else {
        state(Tone::Ok, "Scheduled", "")
    }
}

fn service(object: &Value, sections: &mut Sections) {
    let spec = &object["spec"];
    let outside: Vec<String> = list(object, "/status/loadBalancer/ingress")
        .iter()
        .map(|i| format!("{}{}", text(i, "/ip"), text(i, "/hostname")))
        .chain(list(spec, "/externalIPs").iter().map(plain))
        .collect();
    let cluster_ip = match text(spec, "/clusterIP") {
        "None" => "None, names lead to the pods",
        ip => ip,
    };
    let (name, namespace) = (
        text(object, "/metadata/name"),
        text(object, "/metadata/namespace"),
    );
    sections.fields(
        "Address",
        vec![
            field("Type", text(spec, "/type")),
            field("Cluster IP", cluster_ip),
            field("DNS name", format!("{name}.{namespace}.svc")),
            field("External address", outside.join(", ")),
            field("External name", text(spec, "/externalName")),
            field(
                "Session affinity",
                match text(spec, "/sessionAffinity") {
                    "ClientIP" => "By client IP",
                    _ => "",
                },
            ),
        ],
    );
    let ports = list(spec, "/ports").iter().map(|port| {
        let or_any = |text: String| if text.is_empty() { "–".into() } else { text };
        vec![
            field("Name", or_any(text(port, "/name").to_string())),
            field("Port", plain_at(port, "/port")),
            field("Pod port", or_any(plain_at(port, "/targetPort"))),
            field("Node port", or_any(plain_at(port, "/nodePort"))),
            field("Protocol", text(port, "/protocol")),
        ]
    });
    sections.table(
        "Ports",
        vec!["Name", "Port", "Pod port", "Node port", "Protocol"],
        ports.collect(),
    );
    sections.tags("Pod selector", labels_text(spec, "/selector"));
}

fn ingress(object: &Value, namespace: &str, sections: &mut Sections) {
    let spec = &object["spec"];
    let addresses = list(object, "/status/loadBalancer/ingress").iter();
    let addresses: Vec<String> = addresses
        .map(|i| format!("{}{}", text(i, "/ip"), text(i, "/hostname")))
        .collect();
    let backend = |backend: &Value| -> Field {
        let port = [
            plain_at(backend, "/service/port/number"),
            plain_at(backend, "/service/port/name"),
        ]
        .concat();
        let name = text(backend, "/service/name");
        if name.is_empty() {
            return field("Service", text(backend, "/resource/name"));
        }
        Field {
            value: format!("{name}:{port}"),
            ..link("Service", "", "Service", namespace, name)
        }
    };
    let mut fields = vec![
        field("Class", text(spec, "/ingressClassName")),
        field("Address", addresses.join(", ")),
    ];
    if spec["defaultBackend"].is_object() {
        fields.push(Field {
            label: "Default backend".into(),
            ..backend(&spec["defaultBackend"])
        });
    }
    for tls in list(spec, "/tls") {
        let mut secret = link(
            "Certificate",
            "",
            "Secret",
            namespace,
            text(tls, "/secretName"),
        );
        secret.exact = strings(tls, "/hosts");
        fields.push(secret);
    }
    sections.fields("Entry point", fields);
    let mut rules = Vec::new();
    for rule in list(spec, "/rules") {
        let host = match text(rule, "/host") {
            "" => "any",
            host => host,
        };
        for path in list(rule, "/http/paths") {
            let at = match text(path, "/path") {
                "" => "/",
                path => path,
            };
            rules.push(vec![
                field("Host", host),
                field("Path", at),
                backend(&path["backend"]),
            ]);
        }
    }
    sections.table("Rules", vec!["Host", "Path", "Service"], rules);
}

fn size_text(bytes: usize) -> String {
    match bytes {
        1 => "1 byte".to_string(),
        n if n < 1024 => format!("{n} bytes"),
        n if n < 1024 * 1024 => format!("{:.1} KiB", n as f64 / 1024.0),
        n => format!("{:.1} MiB", n as f64 / (1024.0 * 1024.0)),
    }
}

/// How many bytes a base64 text stands for.
fn decoded_len(base64: &str) -> usize {
    let digits = base64
        .bytes()
        .filter(|b| !b.is_ascii_whitespace() && *b != b'=');
    digits.count() * 3 / 4
}

/// The names and sizes of the values of a ConfigMap.
fn keys(object: &Value, sections: &mut Sections) {
    let mut rows = Vec::new();
    for (path, base64) in [("/data", false), ("/binaryData", true)] {
        let data = object.pointer(path).and_then(Value::as_object);
        for (key, value) in data.into_iter().flatten() {
            let value = value.as_str().unwrap_or_default();
            let size = if base64 {
                decoded_len(value)
            } else {
                value.len()
            };
            rows.push(vec![
                field("Key", key.as_str()),
                field("Size", size_text(size)),
            ]);
        }
    }
    let mut fields = Vec::new();
    if object["immutable"] == true {
        fields.push(field("Changes", "Not allowed (immutable)"));
    }
    if rows.is_empty() {
        fields.push(field("Keys", "None"));
    }
    sections.fields("Contents", fields);
    sections.table("Keys", vec!["Key", "Size"], rows);
}

fn storage(kind: &str, object: &Value, sections: &mut Sections) -> State {
    let (spec, status) = (&object["spec"], &object["status"]);
    let modes = strings(spec, "/accessModes");
    let class = link(
        "Storage class",
        "storage.k8s.io",
        "StorageClass",
        "",
        text(spec, "/storageClassName"),
    );
    if kind == "PersistentVolumeClaim" {
        sections.fields(
            "Storage",
            vec![
                field("Requested", plain_at(spec, "/resources/requests/storage")),
                field("Capacity", plain_at(status, "/capacity/storage")),
                link(
                    "Volume",
                    "",
                    "PersistentVolume",
                    "",
                    text(spec, "/volumeName"),
                ),
                class,
                field("Access modes", modes),
                field("Volume mode", text(spec, "/volumeMode")),
            ],
        );
    } else {
        let claim = &spec["claimRef"];
        let (namespace, name) = (text(claim, "/namespace"), text(claim, "/name"));
        let mut used_by = link("Claim", "", "PersistentVolumeClaim", namespace, name);
        if !name.is_empty() {
            used_by.value = format!("{namespace}/{name}");
        }
        let source = ["csi", "nfs", "hostPath", "local", "iscsi", "fc"]
            .into_iter()
            .find(|source| spec[*source].is_object());
        let place = source.map(|source| {
            let at = &spec[source];
            let detail = match source {
                "csi" => text(at, "/driver").to_string(),
                "nfs" => format!("{}:{}", text(at, "/server"), text(at, "/path")),
                _ => text(at, "/path").to_string(),
            };
            format!("{source} {detail}").trim_end().to_string()
        });
        sections.fields(
            "Storage",
            vec![
                field("Capacity", plain_at(spec, "/capacity/storage")),
                used_by,
                class,
                field("Access modes", modes),
                field(
                    "Reclaim policy",
                    text(spec, "/persistentVolumeReclaimPolicy"),
                ),
                field("Stored in", place.unwrap_or_default()),
            ],
        );
    }
    sections.conditions(object);
    let phase = text(status, "/phase");
    let tone = match phase {
        "Bound" | "Available" => Tone::Ok,
        "Lost" | "Failed" => Tone::Error,
        _ => Tone::Warning,
    };
    let phase = if phase.is_empty() { "Unknown" } else { phase };
    state(tone, phase, text(status, "/message"))
}

/// "cpu 45% of 80%": the value of a metric now and the one to keep.
fn metric_rows(spec: &Value, status: &Value) -> Vec<Vec<Field>> {
    let value = |holder: &Value| -> String {
        let percent = plain_at(holder, "/averageUtilization");
        if !percent.is_empty() {
            return format!("{percent}%");
        }
        [
            plain_at(holder, "/averageValue"),
            plain_at(holder, "/value"),
        ]
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
    };
    // The part of a metric that is named after its type.
    let body = |metric: &Value| -> Value {
        let kind = text(metric, "/type");
        let mut chars = kind.chars();
        let first = chars.next().map(|c| c.to_ascii_lowercase());
        let key: String = first.into_iter().chain(chars).collect();
        metric[key.as_str()].clone()
    };
    let name = |body: &Value| -> String {
        let own = text(body, "/name");
        let container = text(body, "/container");
        match (own, container) {
            ("", _) => text(body, "/metric/name").to_string(),
            (own, "") => own.to_string(),
            (own, container) => format!("{own} of {container}"),
        }
    };
    let current: Vec<Value> = list(status, "/currentMetrics").iter().map(body).collect();
    let mut rows: Vec<Vec<Field>> = list(spec, "/metrics")
        .iter()
        .map(|metric| {
            let wanted = body(metric);
            let now = current.iter().find(|c| name(c) == name(&wanted));
            vec![
                field("Metric", name(&wanted)),
                field(
                    "Now",
                    now.map_or_else(|| "unknown".into(), |c| value(&c["current"])),
                ),
                field("Target", value(&wanted["target"])),
            ]
        })
        .collect();
    // autoscaling/v1 only knows the CPU.
    let target = plain_at(spec, "/targetCPUUtilizationPercentage");
    if !target.is_empty() {
        let now = plain_at(status, "/currentCPUUtilizationPercentage");
        let now = if now.is_empty() {
            "unknown".to_string()
        } else {
            format!("{now}%")
        };
        rows.push(vec![
            field("Metric", "cpu"),
            field("Now", now),
            field("Target", format!("{target}%")),
        ]);
    }
    rows
}

fn autoscaler(object: &Value, namespace: &str, sections: &mut Sections) -> State {
    let (spec, status) = (&object["spec"], &object["status"]);
    let (now, wanted) = (
        number(status, "/currentReplicas"),
        number(status, "/desiredReplicas"),
    );
    sections.fields(
        "Scaling",
        vec![
            typed_link("Scales", &spec["scaleTargetRef"], namespace),
            field(
                "Replicas",
                if now == wanted {
                    now.to_string()
                } else {
                    format!("{now}, going to {wanted}")
                },
            ),
            field(
                "Between",
                format!(
                    "{} and {}",
                    spec["minReplicas"].as_i64().unwrap_or(1),
                    number(spec, "/maxReplicas")
                ),
            ),
            time_field("Last scaled", text(status, "/lastScaleTime")),
        ],
    );
    sections.table(
        "Metrics",
        vec!["Metric", "Now", "Target"],
        metric_rows(spec, status),
    );
    sections.conditions(object);
    let broken = ["AbleToScale", "ScalingActive"]
        .into_iter()
        .filter_map(|name| condition(object, name))
        .find(|c| text(c, "/status") == "False");
    match broken {
        // Scaling is off on purpose while the target has no replicas.
        Some(c) if text(c, "/reason") == "ScalingDisabled" => {
            state(Tone::Neutral, "Not scaling", text(c, "/message"))
        }
        Some(c) => state(Tone::Error, "Cannot scale", text(c, "/message")),
        None => state(Tone::Ok, "Active", ""),
    }
}

fn event(object: &Value, sections: &mut Sections) -> State {
    let on = &object["involvedObject"];
    // Events come in an older and a newer form.
    let first_of = |paths: [&str; 3]| -> String {
        let mut all = paths.iter().map(|path| text(object, path));
        all.find(|t| !t.is_empty()).unwrap_or_default().to_string()
    };
    let last = first_of(["/series/lastObservedTime", "/lastTimestamp", "/eventTime"]);
    let count = number(object, "/series/count").max(number(object, "/count"));
    sections.fields(
        "Event",
        vec![
            typed_link("About", on, text(on, "/namespace")),
            time_field("Last seen", &last),
            time_field(
                "First seen",
                &first_of(["/firstTimestamp", "/eventTime", "/eventTime"]),
            ),
            field(
                "Times",
                if count > 0 {
                    count.to_string()
                } else {
                    String::new()
                },
            ),
            field(
                "Reported by",
                first_of([
                    "/reportingComponent",
                    "/source/component",
                    "/source/component",
                ]),
            ),
            link("Node", "", "Node", "", text(object, "/source/host")),
        ],
    );
    let tone = match text(object, "/type") {
        "Warning" => Tone::Error,
        _ => Tone::Neutral,
    };
    state(tone, text(object, "/reason"), text(object, "/message"))
}

fn role(object: &Value, sections: &mut Sections) {
    let rules = list(object, "/rules").iter().map(|rule| {
        let or_none = |text: String| if text.is_empty() { "–".into() } else { text };
        let mut on = strings(rule, "/resources");
        let names = strings(rule, "/resourceNames");
        if !names.is_empty() {
            on.push_str(&format!(" named {names}"));
        }
        if on.is_empty() {
            on = strings(rule, "/nonResourceURLs");
        }
        let groups: Vec<String> = list(rule, "/apiGroups")
            .iter()
            .map(|g| match plain(g) {
                core if core.is_empty() => "core".to_string(),
                group => group,
            })
            .collect();
        vec![
            field("Can", strings(rule, "/verbs")),
            field("On", or_none(on)),
            field("Of", or_none(groups.join(", "))),
        ]
    });
    sections.table("Rules", vec!["Can", "On", "Of"], rules.collect());
}

fn binding(object: &Value, namespace: &str, sections: &mut Sections) {
    let role = &object["roleRef"];
    let (kind, name) = (text(role, "/kind"), text(role, "/name"));
    let group = "rbac.authorization.k8s.io";
    sections.fields(
        "Gives",
        vec![Field {
            value: format!("{kind} {name}"),
            ..link("Role", group, kind, namespace, name)
        }],
    );
    let subjects = list(object, "/subjects").iter().map(|subject| {
        let (kind, name) = (text(subject, "/kind"), text(subject, "/name"));
        let namespace = text(subject, "/namespace");
        if kind == "ServiceAccount" {
            Field {
                value: format!("{namespace}/{name}"),
                ..link(kind, "", kind, namespace, name)
            }
        } else {
            field(kind, name)
        }
    });
    sections.fields("To", subjects.collect());
}

fn disruption_budget(object: &Value, sections: &mut Sections) -> State {
    let (spec, status) = (&object["spec"], &object["status"]);
    let allowed = number(status, "/disruptionsAllowed");
    sections.fields(
        "Budget",
        vec![
            field("At least available", plain_at(spec, "/minAvailable")),
            field("At most missing", plain_at(spec, "/maxUnavailable")),
            field(
                "Healthy now",
                format!(
                    "{} of {}, needs {}",
                    number(status, "/currentHealthy"),
                    number(status, "/expectedPods"),
                    number(status, "/desiredHealthy")
                ),
            ),
        ],
    );
    sections.tags("Pod selector", selector(spec));
    sections.conditions(object);
    if allowed > 0 {
        state(Tone::Ok, format!("{allowed} more pods can be evicted"), "")
    } else {
        state(Tone::Warning, "No pod can be evicted now", "")
    }
}

/// What every object has: where it comes from and how old it is.
pub fn about(object: &Value) -> Vec<Field> {
    let namespace = text(object, "/metadata/namespace");
    let mut fields = vec![time_field(
        "Created",
        text(object, "/metadata/creationTimestamp"),
    )];
    for owner in list(object, "/metadata/ownerReferences") {
        fields.push(typed_link("Controlled by", owner, namespace));
    }
    let deleted = text(object, "/metadata/deletionTimestamp");
    fields.push(time_field("Being deleted since", deleted));
    if !deleted.is_empty() {
        fields.push(field("Waits for", strings(object, "/metadata/finalizers")));
    }
    fields.push(field("UID", text(object, "/metadata/uid")));
    fields.retain(|f| !f.value.is_empty());
    fields
}

/// The summary of an object of a kind.
pub fn of(group: &str, kind: &str, object: &Value) -> Summary {
    let namespace = text(object, "/metadata/namespace");
    let mut sections = Sections::default();
    let mut known_kind = true;
    let state = match (group, kind) {
        ("", "Pod") => Some(pod(object, namespace, &mut sections)),
        ("apps", "Deployment" | "StatefulSet" | "DaemonSet" | "ReplicaSet") => {
            Some(workload(kind, object, namespace, &mut sections))
        }
        ("", "ReplicationController") => Some(workload(kind, object, namespace, &mut sections)),
        ("batch", "Job") => Some(job(object, namespace, &mut sections)),
        ("batch", "CronJob") => Some(cron_job(object, namespace, &mut sections)),
        ("", "Service") => {
            service(object, &mut sections);
            None
        }
        ("networking.k8s.io", "Ingress") => {
            ingress(object, namespace, &mut sections);
            None
        }
        ("", "ConfigMap") => {
            keys(object, &mut sections);
            None
        }
        ("", "PersistentVolumeClaim" | "PersistentVolume") => {
            Some(storage(kind, object, &mut sections))
        }
        ("autoscaling", "HorizontalPodAutoscaler") => {
            Some(autoscaler(object, namespace, &mut sections))
        }
        ("", "Event") => Some(event(object, &mut sections)),
        ("rbac.authorization.k8s.io", "Role" | "ClusterRole") => {
            role(object, &mut sections);
            None
        }
        ("rbac.authorization.k8s.io", "RoleBinding" | "ClusterRoleBinding") => {
            binding(object, namespace, &mut sections);
            None
        }
        ("policy", "PodDisruptionBudget") => Some(disruption_budget(object, &mut sections)),
        // Its details have sections of their own.
        ("", "Node") => ready_state(object).map(|mut state| {
            if object["spec"]["unschedulable"] == true {
                state.text.push_str(", cordoned");
                if state.tone == Tone::Ok {
                    state.tone = Tone::Warning;
                }
            }
            state
        }),
        ("", "Namespace") => {
            sections.conditions(object);
            let phase = text(object, "/status/phase");
            let tone = if phase == "Active" {
                Tone::Ok
            } else {
                Tone::Warning
            };
            (!phase.is_empty()).then(|| self::state(tone, phase, ""))
        }
        _ => {
            known_kind = false;
            sections.conditions(object);
            ready_state(object)
        }
    };
    let related = related::references(group, kind, object);
    let owners = related::controller(object);
    let others = related
        .into_iter()
        .filter(|to| owners.as_ref() != Some(to) && !sections.links_to(to));
    let others = others.map(|to| Field {
        link: Some(to.clone()),
        ..field(&to.kind, to.name)
    });
    sections.fields("Related", others.collect());
    Summary {
        state,
        sections: sections.0,
        known_kind,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn section<'a>(summary: &'a Summary, title: &str) -> &'a Content {
        let mut all = summary.sections.iter();
        &all.find(|s| s.title == title)
            .unwrap_or_else(|| panic!("no section {title}"))
            .content
    }

    fn value(fields: &[Field], label: &str) -> String {
        let found = fields.iter().find(|f| f.label == label);
        found.map(|f| f.value.clone()).unwrap_or_default()
    }

    fn fields<'a>(summary: &'a Summary, title: &str) -> &'a [Field] {
        match section(summary, title) {
            Content::Fields(fields) => fields,
            other => panic!("{other:?}"),
        }
    }

    fn pod_with(status: Value) -> Value {
        json!({
            "metadata": {"name": "p", "namespace": "a"},
            "spec": {
                "nodeName": "n1",
                "serviceAccountName": "runner",
                "containers": [{
                    "name": "app", "image": "app:1",
                    "resources": {"requests": {"cpu": "100m"}, "limits": {"cpu": "1", "memory": "64Mi"}},
                    "readinessProbe": {"httpGet": {"port": "http", "path": "/ready"}},
                    "envFrom": [{"secretRef": {"name": "creds"}}],
                    "env": [{"name": "TOKEN", "value": "hunter2"}]
                }],
                "volumes": [{"name": "s", "secret": {"secretName": "creds"}}]
            },
            "status": status
        })
    }

    #[test]
    fn crashing_pod_tells_why_and_how_the_last_run_ended() {
        let summary = of(
            "",
            "Pod",
            &pod_with(json!({
                "phase": "Running",
                "containerStatuses": [{
                    "name": "app", "ready": false, "restartCount": 4,
                    "state": {"waiting": {"reason": "CrashLoopBackOff", "message": "back-off 5m"}},
                    "lastState": {"terminated": {"exitCode": 137, "reason": "OOMKilled"}}
                }]
            })),
        );
        assert_eq!(
            summary.state,
            Some(state(
                Tone::Error,
                "CrashLoopBackOff",
                "Container app: Exit code 137 (OOMKilled)"
            ))
        );
        let Content::Cards(cards) = section(&summary, "Containers") else {
            panic!()
        };
        let card = &cards[0].fields;
        assert_eq!(value(card, "Previous run"), "Exit code 137 (OOMKilled)");
        assert_eq!(value(card, "Restarts"), "4");
        assert_eq!(value(card, "CPU"), "100m, at most 1");
        assert_eq!(value(card, "Memory"), "at most 64Mi");
        assert_eq!(value(card, "Readiness probe"), "GET :http/ready, every 10s");
    }

    #[test]
    fn a_container_that_just_ended_is_not_described_by_the_run_before() {
        let status = json!({"phase": "Running", "containerStatuses": [{
            "name": "app", "ready": false,
            "state": {"terminated": {"exitCode": 2}},
            "lastState": {"terminated": {"exitCode": 1}}
        }]});
        let state = of("", "Pod", &pod_with(status)).state.unwrap();
        assert_eq!(state.reason, "Container app: Exit code 2");
    }

    #[test]
    fn pod_states_follow_phase_and_containers() {
        let state_of = |status: Value| {
            let state = of("", "Pod", &pod_with(status)).state.unwrap();
            (state.tone, state.text)
        };
        let container = |ready: bool, state: Value| {
            json!({"phase": "Running", "containerStatuses": [
                {"name": "app", "ready": ready, "state": state}
            ]})
        };
        let running = json!({"running": {}});
        assert_eq!(
            state_of(container(true, running.clone())),
            (Tone::Ok, "Running".into())
        );
        assert_eq!(
            state_of(container(false, running)),
            (Tone::Warning, "Running, but not ready".into())
        );
        assert_eq!(
            state_of(json!({"phase": "Succeeded"})),
            (Tone::Ok, "Completed".into())
        );
        assert_eq!(
            state_of(json!({"phase": "Failed", "reason": "Evicted"})),
            (Tone::Error, "Evicted".into())
        );
        assert_eq!(
            state_of(json!({"phase": "Pending", "conditions": [
                {"type": "PodScheduled", "status": "False", "message": "no nodes"}
            ]})),
            (Tone::Warning, "Not scheduled".into())
        );
    }

    #[test]
    fn what_a_pod_uses_is_linked_once() {
        let summary = of("", "Pod", &pod_with(json!({"phase": "Running"})));
        let uses: Vec<(String, String)> = fields(&summary, "Uses")
            .iter()
            .map(|f| (f.label.clone(), f.link.clone().unwrap().name))
            .collect();
        assert_eq!(
            uses,
            [
                ("ServiceAccount".to_string(), "runner".to_string()),
                ("Secret".to_string(), "creds".to_string())
            ]
        );
    }

    #[test]
    fn values_that_can_be_secret_are_never_in_a_summary() {
        let secret = json!({
            "kind": "Secret", "type": "Opaque",
            "metadata": {"name": "s", "namespace": "a"},
            "data": {"password": "aHVudGVyMg=="}
        });
        let secret = of("", "Secret", &secret);
        let pod = of("", "Pod", &pod_with(json!({})));
        for shown in [format!("{secret:?}"), format!("{pod:?}")] {
            assert!(!shown.contains("hunter2") && !shown.contains("aHVudGVyMg"));
        }
    }

    #[test]
    fn config_maps_list_their_keys_with_sizes() {
        let object = json!({"data": {"a": "12345"}, "binaryData": {"b": "aHVudGVyMg=="}});
        let summary = of("", "ConfigMap", &object);
        let Content::Table(_, rows) = section(&summary, "Keys") else {
            panic!()
        };
        let shown: Vec<Vec<&str>> = rows
            .iter()
            .map(|r| r.iter().map(|f| f.value.as_str()).collect())
            .collect();
        assert_eq!(shown, [["a", "5 bytes"], ["b", "7 bytes"]]);
    }

    #[test]
    fn what_an_object_refers_to_is_linked_once() {
        let object = json!({
            "metadata": {"name": "k", "namespace": "a"},
            "spec": {"sourceRef": {"kind": "GitRepository", "name": "src"}}
        });
        let summary = of("kustomize.toolkit.fluxcd.io", "Kustomization", &object);
        let related = fields(&summary, "Related");
        assert_eq!(value(related, "GitRepository"), "src");
        // The node is already in a section of its own.
        let pod = of("", "Pod", &pod_with(json!({})));
        assert!(pod.sections.iter().all(|s| s.title != "Related"));
    }

    #[test]
    fn workloads_count_their_replicas() {
        let of_replicas = |wanted: i64, ready: i64| {
            let object = json!({
                "metadata": {"name": "s", "namespace": "a"},
                "spec": {"replicas": wanted, "selector": {"matchLabels": {"app": "x"}}},
                "status": {"readyReplicas": ready}
            });
            let summary = of("apps", "StatefulSet", &object);
            assert_eq!(
                section(&summary, "Pod selector"),
                &Content::Tags(vec!["app=x".into()])
            );
            summary.state.unwrap()
        };
        assert_eq!(of_replicas(3, 3).tone, Tone::Ok);
        assert_eq!(of_replicas(3, 1).tone, Tone::Warning);
        assert_eq!(of_replicas(3, 0).tone, Tone::Error);
        assert_eq!(of_replicas(0, 0).text, "Scaled to zero");
    }

    #[test]
    fn autoscaler_pairs_current_and_target_values() {
        let summary = of(
            "autoscaling",
            "HorizontalPodAutoscaler",
            &json!({
                "metadata": {"name": "h", "namespace": "a"},
                "spec": {
                    "maxReplicas": 5,
                    "scaleTargetRef": {"apiVersion": "apps/v1", "kind": "Deployment", "name": "web"},
                    "metrics": [
                        {"type": "Resource", "resource": {"name": "cpu", "target": {"averageUtilization": 80}}},
                        {"type": "Pods", "pods": {"metric": {"name": "rps"}, "target": {"averageValue": "10"}}}
                    ]
                },
                "status": {
                    "currentReplicas": 2, "desiredReplicas": 3,
                    "currentMetrics": [{"type": "Resource", "resource": {"name": "cpu", "current": {"averageUtilization": 95, "averageValue": "1"}}}]
                }
            }),
        );
        let Content::Table(_, rows) = section(&summary, "Metrics") else {
            panic!()
        };
        let shown: Vec<Vec<&str>> = rows
            .iter()
            .map(|r| r.iter().map(|f| f.value.as_str()).collect())
            .collect();
        assert_eq!(shown, [["cpu", "95%", "80%"], ["rps", "unknown", "10"]]);
        let scaling = fields(&summary, "Scaling");
        assert_eq!(value(scaling, "Scales"), "Deployment web");
        assert_eq!(scaling[0].link.as_ref().unwrap().group, "apps");
        assert_eq!(value(scaling, "Replicas"), "2, going to 3");
    }

    #[test]
    fn conditions_know_which_way_is_bad() {
        assert_eq!(condition_tone("Ready", "True", ""), Tone::Ok);
        assert_eq!(condition_tone("Ready", "False", ""), Tone::Error);
        assert_eq!(
            condition_tone("Ready", "False", "PodCompleted"),
            Tone::Neutral
        );
        assert_eq!(condition_tone("DiskPressure", "False", ""), Tone::Ok);
        assert_eq!(condition_tone("Stalled", "True", ""), Tone::Error);
        assert_eq!(condition_tone("Ready", "Unknown", ""), Tone::Warning);
    }

    #[test]
    fn custom_resources_use_their_ready_condition() {
        let object = |suspend: bool| {
            json!({
                "spec": {"suspend": suspend},
                "status": {"conditions": [
                    {"type": "Ready", "status": "False", "message": "no such repository"}
                ]}
            })
        };
        let summary = of("example.io", "Widget", &object(false));
        assert!(!summary.known_kind);
        assert_eq!(
            summary.state,
            Some(state(Tone::Error, "Not ready", "no such repository"))
        );
        let suspended = of("example.io", "Widget", &object(true)).state.unwrap();
        assert_eq!(suspended.text, "Suspended");
        // Nothing here may fail on an object without any fields.
        for kind in ["Pod", "Service", "Secret", "Event", "Node", "Namespace"] {
            of("", kind, &json!({}));
        }
    }
}
