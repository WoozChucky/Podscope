//! Which commands cannot be used now, because the cluster is read-only in
//! Podscope or because the user may not do that in it.
//!
//! They stay in their place, grey, and say why. This is only a courtesy: the
//! client refuses changes to read-only clusters itself, and the API server
//! refuses what is not allowed.

use kube::core::GroupVersionKind;
use kube::discovery::ApiResource;
use podscope_kube::access::{action_needs, debug_needs, stream_needs, Need, On};

use crate::k8s::ClusterConn;
use crate::object_menu::{Command, What};
use crate::rows::RowView;

#[derive(Clone, Debug, PartialEq)]
pub enum Blocked {
    ReadOnly,
    NotAllowed(Need),
}

impl Blocked {
    /// For a place beside the command.
    pub fn label(&self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::NotAllowed(_) => "not allowed",
        }
    }

    pub fn reason(&self) -> String {
        match self {
            Self::ReadOnly => "The cluster is read-only in Podscope".to_string(),
            Self::NotAllowed(need) => format!("The cluster does not allow you to {}", need.text()),
        }
    }
}

/// Whether a command changes the cluster or opens the way to it. A dialog that
/// only prepares a change does not.
fn is_change(command: &Command) -> bool {
    match command {
        Command::Request(what) => match what {
            What::Act(_) | What::Debug | What::CopyFiles => true,
            // Its review works without saving.
            What::EditYaml | What::ForwardPod | What::ForwardService(_) | What::Values => false,
        },
        // A shell can change anything.
        Command::Terminal(_) => true,
        Command::Details
        | Command::Logs(_)
        | Command::LogsOfOnePod
        | Command::LogsOfWorkload
        | Command::Events
        | Command::Jump(_)
        | Command::OnlyNamespace
        | Command::Copy(_)
        | Command::OpenUrl(_)
        | Command::AskAi(_) => false,
    }
}

/// What the API server has to allow for a command on an object of this kind.
fn needs(command: &Command, resource: &ApiResource, version: Option<&str>) -> Vec<Need> {
    let object = |verb| Need::new(verb, &resource.group, &resource.plural, On::Object);
    match command {
        Command::Request(what) => match what {
            What::Act(action) => action_needs(*action, resource),
            What::EditYaml => vec![object("update")],
            What::Debug => debug_needs(version),
            What::CopyFiles => {
                let mut needs = vec![Need::of_pod("get", "", On::Object)];
                needs.extend(stream_needs("exec", On::Object, version));
                needs
            }
            What::Values => vec![object("get")],
            What::ForwardPod => stream_needs("portforward", On::Object, version),
            // To a pod that is not known yet.
            What::ForwardService(_) => stream_needs("portforward", On::Namespace, version),
        },
        Command::Terminal(_) => stream_needs("exec", On::Object, version),
        Command::Logs(_) => vec![Need::of_pod("get", "log", On::Object)],
        Command::LogsOfOnePod | Command::LogsOfWorkload => {
            vec![Need::of_pod("get", "log", On::Namespace)]
        }
        Command::Details
        | Command::Events
        | Command::Jump(_)
        | Command::OnlyNamespace
        | Command::Copy(_)
        | Command::OpenUrl(_)
        | Command::AskAi(_) => Vec::new(),
    }
}

fn resource_of(conn: &ClusterConn, group: &str, kind: &str) -> ApiResource {
    match conn.discovery.find(group, kind) {
        Some(entry) => entry.api_resource(),
        None => ApiResource::from_gvk(&GroupVersionKind::gvk(group, "v1", kind)),
    }
}

/// Why a command on an object cannot be used now, if so.
pub fn command(
    conn: &ClusterConn,
    group: &str,
    kind: &str,
    row: &RowView,
    command: &Command,
) -> Option<Blocked> {
    if is_change(command) && conn.is_read_only() {
        return Some(Blocked::ReadOnly);
    }
    let needs = needs(
        command,
        &resource_of(conn, group, kind),
        conn.version.as_deref(),
    );
    let mut needs = needs.into_iter();
    let refused = |need: &Need| conn.access.refuses(need, &row.namespace, &row.name);
    needs.find(refused).map(Blocked::NotAllowed)
}

/// Why something that changes the cluster in ways that are not known before
/// cannot be used now, if so.
pub fn change(conn: &ClusterConn) -> Option<Blocked> {
    conn.is_read_only().then_some(Blocked::ReadOnly)
}

/// What the commands on objects of a kind can need, all together.
pub(crate) fn all_needs(conn: &ClusterConn, group: &str, kind: &str) -> Vec<Need> {
    let resource = resource_of(conn, group, kind);
    let version = conn.version.as_deref();
    let object = |verb| Need::new(verb, &resource.group, &resource.plural, On::Object);
    let mut all = vec![object("delete"), object("patch"), object("update")];
    match (group, kind) {
        ("", "Pod") => {
            all.push(Need::of_pod("get", "log", On::Object));
            all.push(Need::of_pod("create", "eviction", On::Object));
            all.extend(debug_needs(version));
            all.extend(stream_needs("portforward", On::Object, version));
        }
        ("", "Service") => all.extend(stream_needs("portforward", On::Namespace, version)),
        ("", "Secret" | "ConfigMap") => all.push(object("get")),
        ("", "Node") => {
            all.push(Need::of_pod("create", "eviction", On::Cluster));
            all.push(Need::new("list", "", "pods", On::Cluster));
        }
        ("apps", _) | ("batch", _) => {
            all.push(Need::of_pod("get", "log", On::Namespace));
            all.push(Need::new("create", "batch", "jobs", On::Namespace));
            all.push(Need::new("list", "apps", "replicasets", On::Namespace));
        }
        _ => {}
    }
    all
}

/// The need for deleting objects of a kind.
pub(crate) fn delete_need(conn: &ClusterConn, group: &str, kind: &str) -> Need {
    let resource = resource_of(conn, group, kind);
    Need::new("delete", &resource.group, &resource.plural, On::Object)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::Action;
    use crate::object_menu::{entries, Entry, Place};
    use crate::test_support::{conn_to, row};
    use podscope_settings::locks::{locks, Lock};

    const KINDS: [(&str, &str, &str); 12] = [
        (
            "",
            "Pod",
            r#"{"spec": {"containers": [{"name": "a"}, {"name": "b"}]}}"#,
        ),
        (
            "apps",
            "Deployment",
            r#"{"spec": {"replicas": 2, "selector": {"matchLabels": {"a": "b"}}}}"#,
        ),
        ("apps", "StatefulSet", r#"{"spec": {"replicas": 2}}"#),
        ("apps", "ReplicaSet", r#"{"spec": {"replicas": 2}}"#),
        (
            "batch",
            "Job",
            r#"{"status": {"conditions": [{"type": "Complete", "status": "True"}]}}"#,
        ),
        ("batch", "CronJob", r#"{"spec": {}}"#),
        ("", "Node", r#"{"spec": {}}"#),
        ("", "Secret", "{}"),
        (
            "",
            "Service",
            r#"{"spec": {"selector": {"a": "b"}, "ports": [{"port": 80}]}}"#,
        ),
        ("example.io", "Widget", "{}"),
        ("kustomize.toolkit.fluxcd.io", "Kustomization", "{}"),
        ("external-secrets.io", "ExternalSecret", "{}"),
    ];

    /// Every command of the menus of these kinds.
    fn commands(conn: &ClusterConn) -> Vec<(&'static str, &'static str, RowView, Command)> {
        let mut all = Vec::new();
        for (group, kind, object) in KINDS {
            let mut row = row("shop", "web");
            let object: serde_json::Value = serde_json::from_str(object).unwrap();
            for (key, value) in object.as_object().unwrap() {
                row.object[key] = value.clone();
            }
            let place = Place::native(true);
            for entry in entries("dev", &conn.discovery, group, kind, &row, place) {
                let items = match entry {
                    Entry::Item(label, command) => vec![(label, command)],
                    Entry::Submenu(_, items) => items,
                    Entry::Separator => Vec::new(),
                };
                let items = items.into_iter();
                all.extend(items.map(|(_, command)| (group, kind, row.clone(), command)));
            }
        }
        all
    }

    #[test]
    fn everything_a_command_needs_is_asked_when_the_menu_opens() {
        let mut conn = conn_to("http://127.0.0.1:9");
        conn.version = Some("v1.37".into());
        let mut acts = 0;
        for (group, kind, _, command) in commands(&conn) {
            let asked = all_needs(&conn, group, kind);
            let resource = resource_of(&conn, group, kind);
            acts += usize::from(matches!(command, Command::Request(What::Act(_))));
            for need in needs(&command, &resource, conn.version.as_deref()) {
                assert!(asked.contains(&need), "{kind}: {command:?} needs {need:?}");
            }
        }
        assert!(acts > 20, "only {acts} actions");
    }

    #[test]
    fn a_read_only_cluster_allows_looking() {
        let conn = conn_to("http://127.0.0.1:8");
        let pod = row("shop", "web");
        let blocked = |command: &Command| super::command(&conn, "", "Pod", &pod, command);
        let delete = Command::Request(What::Act(Action::Delete));
        assert_eq!(blocked(&delete), None);
        locks().set(&conn.server, Lock::ReadOnly).unwrap();
        let debug = Command::Request(What::Debug);
        let copy = Command::Request(What::CopyFiles);
        for command in [&delete, &Command::Terminal(None), &debug, &copy] {
            assert_eq!(blocked(command), Some(Blocked::ReadOnly));
        }
        for command in [
            Command::Details,
            Command::Logs(None),
            Command::Request(What::EditYaml),
            Command::Request(What::ForwardPod),
            Command::Request(What::Values),
        ] {
            assert_eq!(blocked(&command), None, "{command:?}");
        }
        locks().set(&conn.server, Lock::OpenForNow).unwrap();
        assert_eq!(blocked(&delete), None);
    }

    #[test]
    fn a_command_says_what_the_user_may_not_do() {
        let conn = conn_to("http://127.0.0.1:7");
        let need = delete_need(&conn, "", "Pod");
        conn.access.learn(&need, "shop", "web", false);
        let delete = Command::Request(What::Act(Action::Delete));
        let blocked = |name: &str| command(&conn, "", "Pod", &row("shop", name), &delete);
        let reason = blocked("web").unwrap().reason();
        assert_eq!(reason, "The cluster does not allow you to delete pods");
        assert_eq!(blocked("api"), None);
    }
}
