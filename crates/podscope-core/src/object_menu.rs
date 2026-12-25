//! What can be done with an object: its menu, the buttons of its details, and
//! what the dialogs behind them need to know.

use k8s_openapi::api::core::v1::{ConfigMap, Secret};
use kube::Api;
use podscope_ai::ai_prompts::AskAiCommand;
use podscope_kube::debug;
use podscope_kube::portforward::ForwardRequest;
use podscope_kube::related::{self, Members};
use serde_json::Value;

use crate::actions::{self, Action};
use crate::discovery::DiscoveryCache;
use crate::eso::{self, EsoView};
use crate::flux::FluxView;
use crate::page::Page;
use crate::rows::RowView;
use crate::workspace::{AskResource, AskSeed};

/// Where a menu is shown, which decides what it can offer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// Only the main window has the dock and Ask AI.
    pub main_window: bool,
    /// The web view is deprecated and does not get new commands.
    pub native: bool,
}

impl Place {
    pub fn native(main_window: bool) -> Self {
        Self {
            main_window,
            native: true,
        }
    }

    pub fn web(main_window: bool) -> Self {
        Self {
            main_window,
            native: false,
        }
    }
}

/// The tabs of the details of an object.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum DetailTab {
    #[default]
    Summary,
    Yaml,
    Metrics,
    Events,
}

/// Open another page and show something there.
#[derive(Clone, Debug, PartialEq)]
pub struct Jump {
    pub page: Page,
    pub to: JumpTo,
}

#[derive(Clone, Debug, PartialEq)]
pub enum JumpTo {
    /// Open the details of this object. The page can list more than one kind.
    Object {
        kind: String,
        namespace: String,
        name: String,
        tab: DetailTab,
    },
    /// Only list these. The text says what they are.
    Only(String, Members),
}

impl Jump {
    /// To the details of an object, if there is a page that lists its kind.
    pub fn to_object(
        group: &str,
        kind: &str,
        namespace: &str,
        name: &str,
        discovery: &DiscoveryCache,
    ) -> Option<Self> {
        Some(Self {
            page: page_for(group, kind, discovery)?,
            to: JumpTo::Object {
                kind: kind.to_string(),
                namespace: namespace.to_string(),
                name: name.to_string(),
                tab: DetailTab::Summary,
            },
        })
    }

    /// Show the events of the object first.
    pub fn with_events(mut self) -> Self {
        if let JumpTo::Object { tab, .. } = &mut self.to {
            *tab = DetailTab::Events;
        }
        self
    }
}

/// The page that lists a kind.
pub fn page_for(group: &str, kind: &str, discovery: &DiscoveryCache) -> Option<Page> {
    const OWN_PAGES: [Page; 16] = [
        Page::Pods,
        Page::Deployments,
        Page::StatefulSets,
        Page::DaemonSets,
        Page::ReplicaSets,
        Page::Jobs,
        Page::CronJobs,
        Page::HPAs,
        Page::ConfigMaps,
        Page::Secrets,
        Page::Services,
        Page::Ingresses,
        Page::PersistentVolumes,
        Page::PersistentVolumeClaims,
        Page::Nodes,
        Page::Events,
    ];
    OWN_PAGES
        .into_iter()
        .find(|page| {
            actions::gvk_for(page).is_some_and(|gvk| gvk.group == group && gvk.kind == kind)
        })
        .or_else(|| FluxView::of_kind(group, kind).map(Page::Flux))
        .or_else(|| {
            eso::has_page(group, kind).then(|| Page::ExternalSecrets(EsoView::of_kind(kind)))
        })
        .or_else(|| {
            let mut all = discovery.all().into_iter();
            all.find(|entry| entry.group == group && entry.kind == kind)
                .map(|entry| Page::Generic(entry.id))
        })
}

/// What a menu entry does.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Details,
    Request(What),
    Logs(Option<String>),
    Terminal(Option<String>),
    /// Logs of one of the pods of a workload, in the web view.
    LogsOfOnePod,
    /// Logs of all pods of a workload.
    LogsOfWorkload,
    Events,
    Jump(Jump),
    OnlyNamespace,
    Copy(String),
    OpenUrl(String),
    AskAi(AskSeed),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Item(String, Command),
    Submenu(String, Vec<(String, Command)>),
    Separator,
}

/// The Ask AI commands for a resource, pre-seeded for the chat drawer (shared
/// by the "Ask AI ▾" menu of the details and the row menu).
pub fn ask_seed_items(kind_name: &str, row: &RowView) -> Vec<(String, AskSeed)> {
    AskAiCommand::menu_for(podscope_tools::ai_tools::is_workload_kind(kind_name))
        .iter()
        .map(|c| {
            (
                c.label().to_string(),
                AskSeed {
                    message: c.message().to_string(),
                    instruction: Some(c.instruction().to_string()),
                    resource: Some(AskResource {
                        kind: kind_name.to_string(),
                        name: row.name.clone(),
                        namespace: if row.namespace.is_empty() {
                            None
                        } else {
                            Some(row.namespace.clone())
                        },
                    }),
                },
            )
        })
        .collect()
}

/// Current `spec.replicas` of a row, if the kind has one.
pub fn replicas_of(row: &RowView) -> Option<i32> {
    let replicas = row.object.get("spec")?.get("replicas")?.as_i64()?;
    i32::try_from(replicas).ok()
}

pub fn container_names(row: &RowView, field: &str) -> Vec<String> {
    container_names_of(&row.object, field)
}

/// The container that `kubectl` uses when none is named.
pub fn default_container(pod: &Value) -> Option<String> {
    let mut names = container_names_of(pod, "containers");
    let annotation = &pod["metadata"]["annotations"]["kubectl.kubernetes.io/default-container"];
    let named = names.iter().position(|name| annotation == name.as_str());
    (!names.is_empty()).then(|| names.swap_remove(named.unwrap_or(0)))
}

pub fn container_names_of(pod: &Value, field: &str) -> Vec<String> {
    let containers = pod["spec"][field].as_array();
    let names = containers.into_iter().flatten().map(|c| &c["name"]);
    names.filter_map(Value::as_str).map(String::from).collect()
}

/// A single item, or a submenu when there are several containers to pick from.
pub fn per_container(
    label: &str,
    containers: Vec<String>,
    command: fn(Option<String>) -> Command,
) -> Entry {
    if containers.len() < 2 {
        return Entry::Item(label.to_string(), command(None));
    }
    let items = containers
        .into_iter()
        .map(|name| (name.clone(), command(Some(name))));
    Entry::Submenu(label.to_string(), items.collect())
}

/// `kubectl get` for a resource. The context is quoted for PowerShell and POSIX
/// shells, and left out if that is not possible.
/// Empty if a name could not be written in a way that every shell understands.
pub fn kubectl_command(context: &str, group: &str, kind: &str, row: &RowView) -> String {
    let quoted = |name: &str| {
        let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:@".contains(c);
        if name.chars().all(plain) {
            Some(name.to_string())
        } else {
            let safe = !name.contains(['\'', '\n', '\r']);
            safe.then(|| format!("'{name}'"))
        }
    };
    let (Some(context), Some(name)) = (quoted(context), quoted(&row.name)) else {
        return String::new();
    };
    let mut command = "kubectl".to_string();
    if !context.is_empty() {
        command.push_str(&format!(" --context {context}"));
    }
    if !row.namespace.is_empty() {
        command.push_str(&format!(" -n {}", row.namespace));
    }
    let kind = kind.to_lowercase();
    let resource = if group.is_empty() {
        kind
    } else {
        format!("{kind}.{group}")
    };
    format!("{command} get {resource} {name}")
}

pub fn copy_items(context: &str, group: &str, kind: &str, row: &RowView) -> Vec<(String, Command)> {
    let text = |path: &str| {
        let value = row.object.pointer(path).and_then(Value::as_str);
        value.unwrap_or_default().to_string()
    };
    let mut items = vec![("Name", row.name.clone())];
    match (group, kind) {
        ("", "Pod") => items.push(("Pod IP", text("/status/podIP"))),
        ("", "Service") => {
            let address = text("/spec/clusterIP");
            if address != "None" {
                items.push(("Cluster IP", address));
            }
            items.push(("DNS Name", format!("{}.{}.svc", row.name, row.namespace)));
        }
        ("", "Node") => {
            let all = row.object["status"]["addresses"].as_array();
            let internal = all
                .into_iter()
                .flatten()
                .find(|address| address["type"] == "InternalIP")
                .and_then(|address| address["address"].as_str());
            items.push(("Internal IP", internal.unwrap_or_default().to_string()));
        }
        ("", "Event") => items.push(("Message", text("/message"))),
        _ => {}
    }
    items.push((
        "kubectl Command",
        kubectl_command(context, group, kind, row),
    ));
    items
        .into_iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(label, text)| (label.to_string(), Command::Copy(text)))
        .collect()
}

/// What the menu of an object has. Everything depends on its kind and state, so
/// that nothing is offered that cannot work.
pub fn entries(
    context: &str,
    discovery: &DiscoveryCache,
    group: &str,
    kind: &str,
    row: &RowView,
    place: Place,
) -> Vec<Entry> {
    let main_window = place.main_window;
    let item = |label: &str, command: Command| Entry::Item(label.to_string(), command);
    let act = |action: Action| {
        // Every action asks first, like a menu that ends in "…" suggests.
        item(
            &format!("{}…", action.verb()),
            Command::Request(What::Act(action)),
        )
    };
    let page = page_for(group, kind, discovery);
    let is_pod = (group, kind) == ("", "Pod");
    let pods = related::pods_of(group, kind, &row.object);
    let is_workload = pods.is_some() && matches!(group, "apps" | "batch");

    let mut open = vec![
        item("Open Details", Command::Details),
        item("Edit YAML…", Command::Request(What::EditYaml)),
    ];
    if matches!((group, kind), ("", "Secret" | "ConfigMap")) {
        open.push(item("View Values…", Command::Request(What::Values)));
    }

    let mut connect = Vec::new();
    if is_pod {
        // The dock is only in the main window.
        if main_window {
            let mut containers = container_names(row, "containers");
            let mut with_shell = containers.clone();
            containers.extend(container_names(row, "initContainers"));
            if place.native {
                let debugging = debug::running(&row.object);
                with_shell.extend(debugging.iter().cloned());
                containers.extend(debugging);
            }
            connect.push(per_container("Logs", containers, Command::Logs));
            connect.push(per_container("Terminal", with_shell, Command::Terminal));
            if place.native && debug::can_debug(&row.object) {
                connect.push(item("Debug…", Command::Request(What::Debug)));
            }
        }
        connect.push(item("Port Forward…", Command::Request(What::ForwardPod)));
        let is_over = matches!(
            row.object["status"]["phase"].as_str(),
            Some("Succeeded" | "Failed")
        );
        if place.native && !is_over {
            connect.push(item("Copy Files…", Command::Request(What::CopyFiles)));
        }
    } else if is_workload && main_window {
        connect.push(match place.native {
            true => item("Logs", Command::LogsOfWorkload),
            false => item("Logs of One Pod", Command::LogsOfOnePod),
        });
    }
    if (group, kind) == ("", "Service") && pods.is_some() {
        let ports = related::service_ports(&row.object);
        let forward = |index: usize| Command::Request(What::ForwardService(index));
        match ports.as_slice() {
            [] => {}
            [_] => connect.push(item("Port Forward…", forward(0))),
            several => {
                let label = |port: &k8s_openapi::api::core::v1::ServicePort| match &port.name {
                    Some(name) => format!("{name} ({})", port.port),
                    None => port.port.to_string(),
                };
                let items = several.iter().enumerate();
                let items = items.map(|(index, port)| (label(port), forward(index)));
                connect.push(Entry::Submenu("Port Forward".to_string(), items.collect()));
            }
        }
    }
    if (group, kind) == ("networking.k8s.io", "Ingress") {
        let urls = related::ingress_urls(&row.object);
        match urls.as_slice() {
            [] => {}
            [url] => connect.push(item("Open in Browser", Command::OpenUrl(url.clone()))),
            _ => {
                let items = urls
                    .into_iter()
                    .map(|url| (url.clone(), Command::OpenUrl(url)));
                connect.push(Entry::Submenu("Open in Browser".into(), items.collect()));
            }
        }
    }

    let mut change = Vec::new();
    if let Some(page) = &page {
        if actions::can_restart(page, &row.object) {
            change.push(act(Action::Restart));
        }
        if let Some(n) = replicas_of(row).filter(|_| actions::can_scale(page)) {
            let to = |n: i32| Command::Request(What::Act(Action::Scale(n)));
            let mut items = vec![(
                format!("Up to {}…", n.saturating_add(1)),
                to(n.saturating_add(1)),
            )];
            if n > 0 {
                items.push((format!("Down to {}…", n - 1), to(n - 1)));
            }
            items.push(("Other Number…".to_string(), to(n)));
            change.push(Entry::Submenu("Scale".to_string(), items));
        }
    }
    if is_pod {
        change.push(act(Action::Evict));
    }
    change.extend(
        actions::more_actions(group, kind, &row.object)
            .into_iter()
            .map(act),
    );

    let mut go = Vec::new();
    let mut list = |label: &str, plural: &str, page: Page, members: Members| {
        let what = format!("{plural} of {kind} {}", row.name);
        let to = JumpTo::Only(what, members);
        go.push(item(label, Command::Jump(Jump { page, to })));
    };
    if let Some(members) = pods {
        list("Show Pods", "Pods", Page::Pods, members);
    }
    if let Some(members) = related::owned_by(&row.object) {
        match (group, kind) {
            ("batch", "CronJob") => list("Show Jobs", "Jobs", Page::Jobs, members),
            ("apps", "Deployment") => {
                list(
                    "Show ReplicaSets",
                    "ReplicaSets",
                    Page::ReplicaSets,
                    members,
                );
            }
            _ => {}
        }
    }
    let references = related::references(group, kind, &row.object);
    for reference in &references {
        let Some(jump) = Jump::to_object(
            &reference.group,
            &reference.kind,
            &reference.namespace,
            &reference.name,
            discovery,
        ) else {
            continue;
        };
        let same_kind = references.iter().filter(|r| r.kind == reference.kind);
        let label = if same_kind.count() > 1 {
            format!("Go to {} {}", reference.kind, reference.name)
        } else {
            format!("Go to {}", reference.kind)
        };
        go.push(item(&label, Command::Jump(jump)));
    }
    if (group, kind) == ("", "Namespace") && main_window {
        go.push(item("Show Only This Namespace", Command::OnlyNamespace));
    }
    // Events have no events of their own.
    if kind != "Event" && main_window {
        go.push(item("Events", Command::Events));
    }

    let copy = Entry::Submenu("Copy".to_string(), copy_items(context, group, kind, row));
    let mut last = Vec::new();
    if main_window {
        let seeds = ask_seed_items(kind, row).into_iter();
        let seeds = seeds.map(|(label, seed)| (label, Command::AskAi(seed)));
        last.push(Entry::Submenu("Ask AI".to_string(), seeds.collect()));
    }

    let sections = [
        open,
        connect,
        change,
        go,
        vec![copy],
        vec![act(Action::Delete)],
        last,
    ];
    let mut all = Vec::new();
    for section in sections.into_iter().filter(|section| !section.is_empty()) {
        if !all.is_empty() {
            all.push(Entry::Separator);
        }
        all.extend(section);
    }
    all
}

pub fn tool_hint(command: &Command, kind: &str) -> &'static str {
    let action = match command {
        Command::Request(What::Act(action)) => action,
        Command::Request(What::Debug) => return "adds a container with a shell to the running pod",
        Command::Request(What::CopyFiles) => return "between a container and this PC",
        _ => return "",
    };
    match action {
        Action::Restart if kind == "Pod" => "deletes the pod, its controller makes a new one",
        Action::Restart => "replaces the pods one after another",
        Action::Evict => "deletes the pod if disruption budgets allow it",
        Action::Cordon(true) => "no new pods on this node",
        Action::Drain => "moves the pods to other nodes",
        Action::RollBack => "to the previous revision",
        _ => "",
    }
}

/// The icon for a command. Those without one are elsewhere in the details: as
/// a tab, or as a link in the summary.
pub fn tool_icon(command: &Command) -> Option<ToolIcon> {
    use IconName as I;
    Some(ToolIcon::Named(match command {
        Command::AskAi(_) => return Some(ToolIcon::Assistant),
        Command::Logs(_) | Command::LogsOfOnePod | Command::LogsOfWorkload => I::Logs,
        Command::Terminal(_) => I::Terminal,
        Command::OpenUrl(_) => I::Browser,
        Command::Copy(_) => I::Copy,
        Command::OnlyNamespace => I::Only,
        Command::Jump(Jump {
            to: JumpTo::Only(..),
            page,
        }) => match page {
            Page::Pods => I::Pods,
            _ => I::Layers,
        },
        Command::Request(what) => match what {
            What::EditYaml => I::Edit,
            What::ForwardPod | What::ForwardService(_) => I::Forward,
            What::Values => I::Values,
            What::Debug => I::Debug,
            What::CopyFiles => I::CopyFiles,
            What::Act(action) => match action {
                Action::Restart => I::Restart,
                Action::Scale(_) => I::Scale,
                Action::Evict => I::Evict,
                Action::Delete => I::Delete,
                Action::ForceDelete => I::ForceDelete,
                Action::Cordon(true) => I::Cordon,
                Action::Cordon(false) => I::Uncordon,
                Action::Drain => I::Drain,
                Action::Suspend(true) | Action::PauseRollout(true) => I::Pause,
                Action::Suspend(false) | Action::PauseRollout(false) => I::Play,
                Action::RunNow | Action::RunAgain => I::Play,
                Action::RollBack => I::RollBack,
                Action::Reconcile | Action::Refresh => I::Refresh,
            },
        },
        Command::Details | Command::Events | Command::Jump(_) => return None,
    }))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToolIcon {
    Assistant,
    Named(IconName),
}

impl ToolIcon {
    /// Like [`IconName::strokes`].
    pub fn strokes(self) -> &'static [&'static str] {
        match self {
            Self::Assistant => &[
                "M5 4h14a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-7l-5 4v-4H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z",
                "M6.5 10.5h3l1.5-3 2 6 1.5-3h3",
            ],
            Self::Named(name) => name.strokes(),
        }
    }
}

/// The entries of a menu that get a button, with `None` between groups.
pub fn tool_groups(entries: Vec<Entry>) -> Vec<Option<Entry>> {
    let mut groups: Vec<Vec<Entry>> = vec![Vec::new()];
    for entry in entries {
        let command = match &entry {
            Entry::Separator => {
                groups.push(Vec::new());
                continue;
            }
            Entry::Item(_, command) => Some(command),
            Entry::Submenu(_, items) => items.first().map(|(_, command)| command),
        };
        if command.is_some_and(|command| tool_icon(command).is_some()) {
            groups.last_mut().expect("starts with one").push(entry);
        }
    }
    groups.retain(|group| !group.is_empty());
    let asks = |group: &Vec<Entry>| matches!(&group[0], Entry::Submenu(_, items) if matches!(items[0].1, Command::AskAi(_)));
    // A stable sort: the others keep their order.
    groups.sort_by_key(|group| !asks(group));
    let mut all = Vec::new();
    for group in groups {
        if !all.is_empty() {
            all.push(None);
        }
        all.extend(group.into_iter().map(Some));
    }
    all
}

/// A dialog to open for an object.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectRequest {
    pub row: RowView,
    pub what: What,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    /// Confirm an action, then run it.
    Act(Action),
    EditYaml,
    ForwardPod,
    /// Forward the TCP port with this index to a pod of the Service.
    ForwardService(usize),
    /// The values of a ConfigMap or Secret.
    Values,
    /// Add a debug container to a Pod.
    Debug,
    /// Copy files to or from a Pod.
    CopyFiles,
}

/// A dialog for a Pod that is not part of a table, because it can also be
/// opened from a terminal.
#[derive(Clone, Debug, PartialEq)]
pub enum PodDialog {
    Debug {
        namespace: String,
        pod: String,
        /// The container to look into, when the user comes from one.
        container: Option<String>,
    },
    CopyFiles {
        namespace: String,
        pod: String,
    },
}

pub fn kind_of(row: &RowView) -> String {
    row.object["kind"]
        .as_str()
        .unwrap_or("Resource")
        .to_string()
}

/// First container port of a pod, to pre-fill the port-forward form.
pub fn first_port(row: &RowView) -> Option<u16> {
    let containers = row.object["spec"]["containers"].as_array()?;
    let mut ports = containers
        .iter()
        .flat_map(|c| c["ports"].as_array().into_iter().flatten());
    ports.find_map(|p| u16::try_from(p["containerPort"].as_u64()?).ok())
}

/// The local port to suggest: the same one, moved out of the range that other
/// programs on this machine are likely to use (80 → 8080, 443 → 8443).
pub fn local_port(port: u16) -> u16 {
    if port < 1000 {
        port + 8000
    } else {
        port
    }
}

/// The pod and port that a port of a Service leads to right now.
pub async fn service_forward(
    client: &kube::Client,
    row: &RowView,
    index: usize,
) -> anyhow::Result<ForwardRequest> {
    let ports = related::service_ports(&row.object);
    let Some(port) = ports.get(index) else {
        anyhow::bail!("Service {} no longer has this port", row.name);
    };
    let pod = related::one_pod_of(client, "", "Service", &row.object).await?;
    let (namespace, name) = related::pod_id(&pod);
    let Some(pod_port) = related::pod_port(&pod, port) else {
        anyhow::bail!(
            "Pod {name} has no port for port {} of the Service",
            port.port
        );
    };
    Ok(ForwardRequest {
        namespace,
        pod: name,
        local_port: local_port(pod_port),
        pod_port,
    })
}

/// One entry of a ConfigMap or Secret. Binary ones have no text.
#[derive(Clone, PartialEq)]
pub struct ValueEntry {
    pub key: String,
    pub text: Option<String>,
    pub bytes: usize,
}

impl ValueEntry {
    pub fn new(key: String, value: Vec<u8>) -> Self {
        Self {
            key,
            bytes: value.len(),
            text: String::from_utf8(value).ok(),
        }
    }
}

pub async fn fetch_values(
    client: &kube::Client,
    secret: bool,
    namespace: &str,
    name: &str,
) -> Result<Vec<ValueEntry>, String> {
    let failed = |e: kube::Error| format!("{e:#}");
    let mut entries: Vec<ValueEntry> = if secret {
        let api: Api<Secret> = Api::namespaced(client.clone(), namespace);
        let data = api.get(name).await.map_err(failed)?.data;
        let data = data.unwrap_or_default().into_iter();
        data.map(|(key, value)| ValueEntry::new(key, value.0))
            .collect()
    } else {
        let api: Api<ConfigMap> = Api::namespaced(client.clone(), namespace);
        let map = api.get(name).await.map_err(failed)?;
        let text = map.data.unwrap_or_default().into_iter();
        let binary = map.binary_data.unwrap_or_default().into_iter();
        text.map(|(key, value)| ValueEntry::new(key, value.into_bytes()))
            .chain(binary.map(|(key, value)| ValueEntry::new(key, value.0)))
            .collect()
    };
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(entries)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IconName {
    Browser,
    Copy,
    CopyFiles,
    Cordon,
    Debug,
    Delete,
    Drain,
    Edit,
    Evict,
    ForceDelete,
    Forward,
    Layers,
    Logs,
    NewWindow,
    Only,
    Pause,
    Play,
    Pods,
    Refresh,
    Restart,
    RollBack,
    Scale,
    Split,
    Terminal,
    Uncordon,
    Upgrade,
    Values,
}

impl IconName {
    pub fn strokes(self) -> &'static [&'static str] {
        const CIRCLE: &str = "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17z";
        const FUNNEL: &str = "M4 5h16l-6 7.5V18l-4 2v-7.5z";
        match self {
            Self::Browser => &[
                CIRCLE,
                "M3.5 12h17",
                "M12 3.5c3.4 2.6 3.4 14.4 0 17",
                "M12 3.5c-3.4 2.6-3.4 14.4 0 17",
            ],
            Self::Copy => &["M9 8h11v13H9z", "M15 8V3H4v13h5"],
            Self::Cordon => &[CIRCLE, "M6 6l12 12"],
            Self::CopyFiles => &[
                "M4 6.5v11A1.5 1.5 0 0 0 5.5 19h13a1.5 1.5 0 0 0 1.5-1.5V9a1.5 1.5 0 0 0-1.5-1.5H12L10 5H5.5A1.5 1.5 0 0 0 4 6.5z",
                "M9 13.2h6M12.7 10.9l2.3 2.3-2.3 2.3",
            ],
            Self::Debug => &[
                "M8 9a4 4 0 0 1 8 0v6a4 4 0 0 1-8 0z",
                "M8 12h8",
                "M3.5 12H8M16 12h4.5M4.5 6.5L8 9M19.5 6.5L16 9M4.5 18.5L8 16M19.5 18.5L16 16",
            ],
            Self::Delete => &[
                "M4 7h16",
                "M9 7V4h6v3",
                "M6 7l1 13h10l1-13",
                "M10 11v5.5M14 11v5.5",
            ],
            Self::Drain => &["M4 4h16v7H4z", "M12 11v9", "M8 16.5l4 4 4-4"],
            Self::Edit => &["M4 20l1-4.5L16.5 4 20 7.5 8.5 19z", "M14 6.5l3.5 3.5"],
            Self::Evict => &["M11 4H5v16h6", "M10 12h11", "M17.5 8.5L21 12l-3.5 3.5"],
            Self::ForceDelete => &["M13 3L5 14h6l-1 7 9-12h-6z"],
            Self::Forward => &[
                "M3 8h14",
                "M13.5 4.5L17 8l-3.5 3.5",
                "M21 16H7",
                "M10.5 12.5L7 16l3.5 3.5",
            ],
            Self::Layers => &["M12 4l9 4.5-9 4.5-9-4.5z", "M3 13.5l9 4.5 9-4.5"],
            Self::Logs => &["M6 3h9l4 4v14H6z", "M9 11h7M9 14.5h7M9 18h4"],
            Self::NewWindow => &["M11 5H4v15h15v-7", "M14 4h6v6", "M20 4l-8.5 8.5"],
            Self::Only => &[FUNNEL],
            Self::Pause => &["M8.5 5v14M15.5 5v14"],
            Self::Play => &["M7 4.5v15l12-7.5z"],
            Self::Pods => &[
                "M12 3l8 4.5v9L12 21l-8-4.5v-9z",
                "M4 7.5l8 4.5 8-4.5",
                "M12 12v9",
            ],
            Self::Refresh => &[
                "M5 10a7.5 7.5 0 0 1 13-3.5l2 2",
                "M20 4v4.5h-4.5",
                "M19 14a7.5 7.5 0 0 1-13 3.5l-2-2",
                "M4 20v-4.5h4.5",
            ],
            Self::Restart => &["M19.5 12a7.5 7.5 0 1 1-2.2-5.3L20 9.4", "M20 4.5v4.9h-4.9"],
            Self::RollBack => &["M4 9.5h10a5.5 5.5 0 0 1 0 11H9", "M8 5.5l-4 4 4 4"],
            Self::Scale => &["M12 3v18", "M8 7l4-4 4 4", "M8 17l4 4 4-4", "M5 12h14"],
            Self::Split => &["M3.5 5h17v14h-17z", "M12 5v14"],
            Self::Terminal => &["M3 5h18v14H3z", "M7 9.5l3 2.5-3 2.5", "M12.5 15H17"],
            Self::Uncordon => &[CIRCLE, "M8 12.5l3 3 5-6.5"],
            Self::Upgrade => &["M12 16V4", "M6.5 9.5L12 4l5.5 5.5", "M5 20h14"],
            Self::Values => &[
                "M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z",
                "M12 9.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5z",
            ],
        }
    }
}

/// What a button of the details does.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolAction {
    Run(Command),
    /// Opens a menu with these.
    Choose(Vec<(String, Command)>),
}

/// A button of the details of an object.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolButton {
    pub icon: ToolIcon,
    pub label: String,
    /// The label, and what one should know before clicking.
    pub tip: String,
    pub danger: bool,
    pub action: ToolAction,
}

/// The buttons for an object of `kind` with this menu, with `None` between
/// groups. Asking the assistant comes first and deleting last.
pub fn tool_buttons(menu: Vec<Entry>, kind: &str) -> Vec<Option<ToolButton>> {
    let button = |entry: Entry| {
        let (label, command, action) = match entry {
            Entry::Item(label, command) => (label, command.clone(), ToolAction::Run(command)),
            Entry::Submenu(label, items) => {
                let (_, first) = items.first()?.clone();
                (label, first, ToolAction::Choose(items))
            }
            Entry::Separator => return None,
        };
        let label = label.trim_end_matches('…').to_string();
        let tip = match tool_hint(&command, kind) {
            "" => label.clone(),
            hint => format!("{label}: {hint}"),
        };
        Some(ToolButton {
            icon: tool_icon(&command)?,
            label,
            tip,
            danger: matches!(command, Command::Request(What::Act(a)) if a.is_destructive()),
            action,
        })
    };
    let groups = tool_groups(menu).into_iter();
    groups.map(|entry| button(entry?)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(namespace: &str, name: &str, mut object: Value) -> RowView {
        object["metadata"]["namespace"] = json!(namespace);
        object["metadata"]["name"] = json!(name);
        RowView {
            namespace: namespace.into(),
            name: name.into(),
            cells: Vec::new(),
            object,
            ts: 0,
        }
    }

    /// The menu as text: one string per entry, submenus with their items.
    fn labels(group: &str, kind: &str, object: Value, main_window: bool) -> Vec<String> {
        let namespace = if kind == "Node" { "" } else { "shop" };
        let row = row(namespace, "web", object);
        let discovery = DiscoveryCache::default();
        entries(
            "dev",
            &discovery,
            group,
            kind,
            &row,
            Place::web(main_window),
        )
        .into_iter()
        .map(|entry| match entry {
            Entry::Item(label, _) => label,
            Entry::Separator => "-".to_string(),
            Entry::Submenu(label, items) => {
                let items: Vec<String> = items.into_iter().map(|(label, _)| label).collect();
                format!("{label}: {}", items.join(", "))
            }
        })
        .filter(|label| !label.starts_with("Ask AI"))
        .collect()
    }

    #[test]
    fn a_pod_offers_each_of_its_containers() {
        let one = json!({"spec": {"nodeName": "n", "containers": [{"name": "a"}]}});
        // Restarting would only delete it, because nothing creates it again.
        assert_eq!(
            labels("", "Pod", one, true),
            [
                "Open Details",
                "Edit YAML…",
                "-",
                "Logs",
                "Terminal",
                "Port Forward…",
                "-",
                "Evict…",
                "-",
                "Go to Node",
                "Events",
                "-",
                "Copy: Name, kubectl Command",
                "-",
                "Delete…",
                "-",
            ]
        );
        let two = json!({"spec": {
            "containers": [{"name": "a"}, {"name": "b"}], "initContainers": [{"name": "i"}]
        }, "status": {"podIP": "10.0.0.1"}});
        let two = labels("", "Pod", two, true);
        assert!(two.contains(&"Logs: a, b, i".to_string()), "{two:?}");
        assert!(two.contains(&"Terminal: a, b".to_string()));
        assert!(two.contains(&"Copy: Name, Pod IP, kubectl Command".to_string()));
    }

    fn native(object: Value) -> Vec<Entry> {
        let discovery = DiscoveryCache::default();
        let row = row("shop", "web", object);
        entries("dev", &discovery, "", "Pod", &row, Place::native(true))
    }

    #[test]
    fn debugging_is_offered_for_pods_that_can_have_it() {
        let debug = Entry::Item("Debug…".into(), Command::Request(What::Debug));
        let containers = json!([{"name": "a"}]);
        let running = json!({"spec": {"containers": containers}});
        assert!(native(running.clone()).contains(&debug));
        // The web view does not get it, and a separate window has no terminal.
        assert!(!labels("", "Pod", running.clone(), true).contains(&"Debug…".to_string()));
        let row = row("shop", "web", running);
        let discovery = DiscoveryCache::default();
        let separate = entries("dev", &discovery, "", "Pod", &row, Place::native(false));
        assert!(!separate.contains(&debug));
        let over = json!({"spec": {"containers": containers}, "status": {"phase": "Failed"}});
        assert!(!native(over).contains(&debug));
    }

    #[test]
    fn files_can_be_copied_in_every_window_of_the_native_interface() {
        let copy = Entry::Item("Copy Files…".into(), Command::Request(What::CopyFiles));
        let pod = |phase: &str| {
            let containers = json!([{"name": "a"}]);
            json!({"spec": {"containers": containers}, "status": {"phase": phase}})
        };
        let discovery = DiscoveryCache::default();
        for main_window in [true, false] {
            let row = row("shop", "web", pod("Running"));
            let place = Place::native(main_window);
            let menu = entries("dev", &discovery, "", "Pod", &row, place);
            assert!(menu.contains(&copy));
        }
        assert!(!native(pod("Succeeded")).contains(&copy));
        assert!(!labels("", "Pod", pod("Running"), true).contains(&"Copy Files…".to_string()));
    }

    #[test]
    fn debug_containers_that_run_have_logs_and_a_terminal() {
        let pod = json!({
            "spec": {"containers": [{"name": "a"}], "initContainers": [{"name": "i"}]},
            "status": {"ephemeralContainerStatuses": [
                {"name": "debug-on", "state": {"running": {"startedAt": "x"}}},
                {"name": "debug-off", "state": {"terminated": {"exitCode": 0}}},
            ]}
        });
        let menu = native(pod.clone());
        let names = |wanted: &str| {
            let mut found = menu.iter().filter_map(|entry| match entry {
                Entry::Submenu(label, items) if label == wanted => Some(items),
                _ => None,
            });
            let items = found.next().unwrap().iter();
            items.map(|(name, _)| name.clone()).collect::<Vec<_>>()
        };
        assert_eq!(names("Logs"), ["a", "i", "debug-on"]);
        assert_eq!(names("Terminal"), ["a", "debug-on"]);
        assert!(labels("", "Pod", pod, true).contains(&"Terminal".to_string()));
    }

    #[test]
    fn a_separate_window_has_no_dock_and_no_assistant() {
        let pod = json!({"spec": {"containers": [{"name": "a"}]}});
        let pod = labels("", "Pod", pod, false);
        for missing in ["Logs", "Terminal", "Events"] {
            assert!(!pod.contains(&missing.to_string()), "{missing}");
        }
        assert!(pod.contains(&"Port Forward…".to_string()));
        assert_ne!(
            pod.last().unwrap(),
            "-",
            "nothing follows the last separator"
        );
    }

    #[test]
    fn workloads_nodes_and_services_have_their_own_actions() {
        let selector = json!({"matchLabels": {"app": "web"}});
        let deployment =
            json!({"metadata": {"uid": "u"}, "spec": {"replicas": 0, "selector": selector}});
        assert_eq!(
            labels("apps", "Deployment", deployment, true)[3..13],
            [
                "Logs of One Pod",
                "-",
                "Restart…",
                "Scale: Up to 1…, Other Number…",
                "Pause Rollouts…",
                "Roll Back…",
                "-",
                "Show Pods",
                "Show ReplicaSets",
                "Events",
            ]
        );
        // The native interface has the logs of all its Pods.
        let object = json!({"spec": {"selector": {"matchLabels": {"app": "web"}}}});
        for kind in ["Deployment", "StatefulSet", "DaemonSet", "ReplicaSet"] {
            let row = row("shop", "web", object.clone());
            let discovery = DiscoveryCache::default();
            let of = |place| entries("dev", &discovery, "apps", kind, &row, place);
            let logs = Entry::Item("Logs".into(), Command::LogsOfWorkload);
            assert!(of(Place::native(true)).contains(&logs), "{kind}");
            assert!(!of(Place::native(false)).contains(&logs), "{kind}");
            assert!(!of(Place::web(true)).contains(&logs), "{kind}");
        }
        let node = labels("", "Node", json!({"spec": {"unschedulable": true}}), true);
        assert_eq!(node[3..7], ["Uncordon…", "Drain…", "-", "Show Pods"]);

        let service = |ports: Value| {
            let service = json!({"spec": {"selector": {"app": "web"}, "ports": ports}});
            labels("", "Service", service, true)[3].clone()
        };
        assert_eq!(service(json!([{"port": 80}])), "Port Forward…");
        assert_eq!(
            service(
                json!([{"port": 80, "name": "http"}, {"port": 53, "protocol": "UDP"}, {"port": 81}])
            ),
            "Port Forward: http (80), 81"
        );
        assert_eq!(
            service(json!([{"port": 53, "protocol": "UDP"}])),
            "Show Pods"
        );
        let headless = labels("", "Service", json!({"spec": {"clusterIP": "None"}}), true);
        assert!(headless.contains(&"Copy: Name, DNS Name, kubectl Command".to_string()));
        assert!(!headless
            .iter()
            .any(|label| label.starts_with("Port Forward")));

        let secret = labels("", "Secret", json!({}), true);
        assert_eq!(secret[2], "View Values…");
        let cron = labels("batch", "CronJob", json!({"metadata": {"uid": "u"}}), true);
        assert_eq!(cron[3..7], ["Run Now…", "Suspend…", "-", "Show Jobs"]);
    }

    #[test]
    fn kinds_without_a_page_are_not_offered() {
        let owned = json!({"metadata": {"ownerReferences": [
            {"apiVersion": "example.io/v1", "kind": "Widget", "name": "w", "controller": true}
        ]}});
        assert!(!labels("", "ConfigMap", owned.clone(), true).contains(&"Go to Widget".to_string()));

        let discovery = DiscoveryCache::default();
        discovery.replace(&[crate::discovery::NavEntry {
            id: "example.io/v1/Widget".into(),
            kind: "Widget".into(),
            group: "example.io".into(),
            version: "v1".into(),
            plural: "widgets".into(),
            namespaced: true,
            columns: vec![],
            crd: true,
        }]);
        let found = entries(
            "dev",
            &discovery,
            "",
            "ConfigMap",
            &row("a", "c", owned),
            Place::web(true),
        );
        let jump = Jump {
            page: Page::Generic("example.io/v1/Widget".into()),
            to: JumpTo::Object {
                kind: "Widget".into(),
                namespace: "a".into(),
                name: "w".into(),
                tab: DetailTab::Summary,
            },
        };
        assert!(found.contains(&Entry::Item("Go to Widget".into(), Command::Jump(jump))));
    }

    #[test]
    fn details_have_buttons_for_what_is_not_a_tab_or_a_link() {
        let object = serde_json::json!({
            "metadata": {"uid": "u", "ownerReferences": [{
                "apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "r", "controller": true
            }]},
            "spec": {"nodeName": "n1", "containers": [{"name": "a"}, {"name": "b"}]}
        });
        let discovery = DiscoveryCache::default();
        let all = entries(
            "dev",
            &discovery,
            "",
            "Pod",
            &row("ns", "p", object),
            Place::web(true),
        );
        let labels: Vec<String> = tool_groups(all)
            .into_iter()
            .map(|entry| match entry {
                Some(Entry::Item(label, _) | Entry::Submenu(label, _)) => label,
                _ => "|".to_string(),
            })
            .collect();
        assert_eq!(
            labels,
            [
                "Ask AI",
                "|",
                "Edit YAML…",
                "|",
                "Logs",
                "Terminal",
                "Port Forward…",
                "|",
                "Restart…",
                "Evict…",
                "|",
                "Copy",
                "|",
                "Delete…"
            ]
        );
    }

    #[test]
    fn kinds_with_a_page_of_an_integration_lead_there() {
        let page = |group: &str, kind: &str| page_for(group, kind, &DiscoveryCache::default());
        assert_eq!(
            page("source.toolkit.fluxcd.io", "GitRepository"),
            Some(Page::Flux(FluxView::GitRepositories))
        );
        assert_eq!(
            page("external-secrets.io", "ClusterSecretStore"),
            Some(Page::ExternalSecrets(EsoView::SecretStores))
        );
        assert_eq!(page("example.io", "GitRepository"), None);
        assert_eq!(page("apps", "Deployment"), Some(Page::Deployments));
        assert_eq!(page("example.io", "Deployment"), None);
    }

    #[test]
    fn kubectl_commands_can_be_pasted_into_a_shell() {
        let web = row("shop", "web", json!({}));
        let command = |context: &str| kubectl_command(context, "apps", "Deployment", &web);
        assert_eq!(
            command("dev"),
            "kubectl --context dev -n shop get deployment.apps web"
        );
        assert_eq!(
            command("my $(calc) cluster"),
            "kubectl --context 'my $(calc) cluster' -n shop get deployment.apps web"
        );
        // Without the context it would run on another cluster.
        assert_eq!(command("it's"), "");
        let role = row("", "$(calc)", json!({}));
        assert_eq!(
            kubectl_command("", "", "ClusterRole", &role),
            "kubectl get clusterrole '$(calc)'"
        );
        let node = row("", "n1", json!({}));
        assert_eq!(
            kubectl_command("", "", "Node", &node),
            "kubectl get node n1"
        );
    }

    #[test]
    fn suggested_local_ports_avoid_the_low_ones() {
        assert_eq!(
            [80, 443, 8080, 9898].map(local_port),
            [8080, 8443, 8080, 9898]
        );
    }
}
