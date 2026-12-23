//! The right-click menu of the resource tables, and the dialogs it opens.
//!
//! [`entries`] decides what a menu has for one object, as plain data.
//! [`row_menu`] turns that into menu items, and [`ObjectDialogs`] confirms and
//! runs what changes the cluster.

use dioxus::prelude::*;
use k8s_openapi::api::core::v1::{ConfigMap, Secret};
use kube::Api;
use serde_json::Value;

use crate::actions::{self, Action};
use crate::ai_prompts::AskAiCommand;
use crate::app::{AskResource, AskSeed, Page};
use crate::discovery::DiscoveryCache;
use crate::eso::{self, EsoView};
use crate::flux::FluxView;
use crate::k8s::ClusterConn;
use crate::manifest;
use crate::portforward::{self, ForwardRequest};
use crate::related::{self, Members};
use crate::rows::RowView;
use crate::ui::context_menu::MenuItem;
use crate::ui::dock::DockRequest;
use crate::ui::icons::IconName;
use crate::ui::notice::{outcome, run_to_end};
use crate::ui::port_forwards::PortForwardModal;
use crate::ui::yaml_editor::YamlEditorModal;

// --------------------------------------------------------------- jumps ---

/// Open another page and show something there.
/// The tabs of the details of an object.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum DetailTab {
    #[default]
    Summary,
    Yaml,
    Metrics,
    Events,
}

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

/// A jump on its way to the page that was opened for it, with the key of the
/// pane it happens in.
#[derive(Clone, Copy)]
pub struct JumpSlot(pub Signal<Option<(String, Jump)>>);

impl JumpSlot {
    /// The jump to `page` in this pane, once. Subscribes the caller to jumps.
    pub fn take(mut self, pane: &str, page: &Page) -> Option<JumpTo> {
        let mine =
            matches!(&*self.0.read(), Some((key, jump)) if key == pane && jump.page == *page);
        if !mine {
            return None;
        }
        self.0.write().take().map(|(_, jump)| jump.to)
    }
}

/// Follow the jumps to the page of the caller. An object opens once it is in
/// `rows`. `current` tells whether those are what the cluster has now, not what
/// was kept from an earlier visit. `on_only` limits the list.
pub fn use_jump_arrival(
    pane_key: String,
    page: Page,
    rows: Signal<Vec<RowView>>,
    current: Signal<bool>,
    mut targets: MenuTargets,
    mut on_only: impl FnMut(String, Members) + 'static,
) {
    let mut wanted = use_signal(|| None::<(String, String, String, DetailTab)>);
    let jumps = use_context::<JumpSlot>();
    use_effect(move || match jumps.take(&pane_key, &page) {
        Some(JumpTo::Only(what, members)) => on_only(what, members),
        Some(JumpTo::Object {
            kind,
            namespace,
            name,
            tab,
        }) => wanted.set(Some((kind, namespace, name, tab))),
        None => {}
    });
    use_effect(move || {
        let Some((kind, namespace, name, tab)) = wanted() else {
            return;
        };
        let found = rows
            .read()
            .iter()
            .find(|row| {
                // A reference does not say whether its kind is cluster-scoped.
                let here = row.namespace.is_empty() || row.namespace == namespace;
                here && row.name == name && kind_of(row) == kind
            })
            .cloned();
        if found.is_some() {
            wanted.set(None);
            targets.tab.set(tab);
            targets.selected.set(found);
        } else if current() {
            wanted.set(None);
            let place = if namespace.is_empty() {
                String::new()
            } else {
                format!(" of namespace {namespace}")
            };
            let text = format!("{kind} {name}{place} is not in this list.");
            targets.status.set(Some((false, text)));
        }
    });
}

/// Sets the namespaces that the cluster tab in front shows.
#[derive(Clone, Copy, PartialEq)]
pub struct NamespacePicker(pub Callback<Vec<String>>);

/// The page that lists a kind.
fn page_for(group: &str, kind: &str, discovery: &DiscoveryCache) -> Option<Page> {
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

// ------------------------------------------------------------- entries ---

/// What a menu entry does.
#[derive(Clone, Debug, PartialEq)]
enum Command {
    Details,
    Request(What),
    Logs(Option<String>),
    Terminal(Option<String>),
    /// Logs of one of the pods of a workload.
    LogsOfOnePod,
    Events,
    Jump(Jump),
    OnlyNamespace,
    Copy(String),
    OpenUrl(String),
    AskAi(AskSeed),
}

#[derive(Clone, Debug, PartialEq)]
enum Entry {
    Item(String, Command),
    Submenu(String, Vec<(String, Command)>),
    Separator,
}

/// The Ask AI commands for a resource, pre-seeded for the chat drawer (shared
/// by the "Ask AI ▾" menu of the details and the row menu).
pub fn ask_seed_items(kind_name: &str, row: &RowView) -> Vec<(String, AskSeed)> {
    AskAiCommand::menu_for(crate::ai_tools::is_workload_kind(kind_name))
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

fn container_names(row: &RowView, field: &str) -> Vec<String> {
    let containers = row.object["spec"][field].as_array();
    let names = containers.into_iter().flatten().map(|c| &c["name"]);
    names.filter_map(Value::as_str).map(String::from).collect()
}

/// A single item, or a submenu when there are several containers to pick from.
fn per_container(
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
fn kubectl_command(context: &str, group: &str, kind: &str, row: &RowView) -> String {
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

fn copy_items(context: &str, group: &str, kind: &str, row: &RowView) -> Vec<(String, Command)> {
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
fn entries(
    context: &str,
    discovery: &DiscoveryCache,
    group: &str,
    kind: &str,
    row: &RowView,
    main_window: bool,
) -> Vec<Entry> {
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
            connect.push(per_container(
                "Terminal",
                containers.clone(),
                Command::Terminal,
            ));
            containers.extend(container_names(row, "initContainers"));
            connect.insert(0, per_container("Logs", containers, Command::Logs));
        }
        connect.push(item("Port Forward…", Command::Request(What::ForwardPod)));
    } else if is_workload && main_window {
        connect.push(item("Logs of One Pod", Command::LogsOfOnePod));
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

// ---------------------------------------------------------------- menu ---

/// Where the commands of a menu go.
#[derive(Clone, Copy, PartialEq)]
pub struct MenuTargets {
    pub on_jump: EventHandler<Jump>,
    pub on_ask_ai: EventHandler<AskSeed>,
    pub on_open_dock: EventHandler<DockRequest>,
    pub request: Signal<Option<ObjectRequest>>,
    pub status: Signal<Option<(bool, String)>>,
    pub selected: Signal<Option<RowView>>,
    /// The tab that the details of the selected object show.
    pub tab: Signal<DetailTab>,
    pub namespaces: Option<NamespacePicker>,
    pub main_window: bool,
}

impl MenuTargets {
    /// Open the details of an object.
    pub fn open(mut self, row: &RowView) {
        self.status.set(None);
        self.tab.set(DetailTab::Summary);
        self.selected.set(Some(row.clone()));
    }

    fn run(mut self, conn: &ClusterConn, group: &str, kind: &str, row: &RowView, command: Command) {
        let mut status = self.status;
        let fail = |status: &mut Signal<_>, error: String| status.set(Some((false, error)));
        let (namespace, name) = (row.namespace.clone(), row.name.clone());
        status.set(None);
        match command {
            Command::Details => self.open(row),
            Command::Request(what) => {
                let row = row.clone();
                self.request.set(Some(ObjectRequest { row, what }));
            }
            Command::Logs(container) => self.on_open_dock.call(DockRequest::Logs {
                namespace,
                pod: name,
                container,
            }),
            Command::Terminal(container) => self.on_open_dock.call(DockRequest::Terminal {
                namespace,
                pod: name,
                container,
            }),
            Command::LogsOfOnePod => {
                let client = conn.client.clone();
                let (group, kind) = (group.to_string(), kind.to_string());
                let object = row.object.clone();
                spawn(async move {
                    match related::one_pod_of(&client, &group, &kind, &object).await {
                        Ok(pod) => {
                            let (namespace, pod) = related::pod_id(&pod);
                            self.on_open_dock.call(DockRequest::Logs {
                                namespace,
                                pod,
                                container: None,
                            });
                        }
                        Err(e) => fail(&mut status, format!("{e:#}")),
                    }
                });
            }
            Command::Events => self.on_open_dock.call(DockRequest::Events {
                namespace,
                kind: kind.to_string(),
                name,
            }),
            Command::Jump(jump) => self.on_jump.call(jump),
            Command::OnlyNamespace => {
                if let Some(NamespacePicker(pick)) = self.namespaces {
                    pick.call(vec![name.clone()]);
                    status.set(Some((true, format!("Showing only namespace {name}."))));
                }
            }
            Command::Copy(text) => {
                if let Err(e) = copy(text, false) {
                    fail(&mut status, e);
                }
            }
            Command::OpenUrl(url) => {
                if let Err(e) = webbrowser::open(&url) {
                    fail(&mut status, format!("Could not open {url}: {e}"));
                }
            }
            Command::AskAi(seed) => self.on_ask_ai.call(seed),
        }
    }
}

/// The menu items for one row of a table of `group`/`kind`.
pub fn row_menu(
    conn: &ClusterConn,
    group: &str,
    kind: &str,
    row: &RowView,
    targets: MenuTargets,
) -> Vec<MenuItem> {
    let to_item = |label: String, command: Command| {
        let (conn, row) = (conn.clone(), row.clone());
        let (group, kind) = (group.to_string(), kind.to_string());
        let run = move |()| targets.run(&conn, &group, &kind, &row, command.clone());
        MenuItem::action(label, Callback::new(run))
    };
    entries(
        &conn.context.name,
        &conn.discovery,
        group,
        kind,
        row,
        targets.main_window,
    )
    .into_iter()
    .map(|entry| match entry {
        Entry::Item(label, command) => to_item(label, command),
        Entry::Separator => MenuItem::separator(),
        Entry::Submenu(label, items) => MenuItem::submenu(
            label,
            items
                .into_iter()
                .map(|(label, command)| to_item(label, command))
                .collect(),
        ),
    })
    .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToolIcon {
    Assistant,
    Named(IconName),
}

pub enum ToolRun {
    Now(Callback),
    Menu(Vec<MenuItem>),
}

/// A button of the details of an object.
pub struct Tool {
    pub icon: ToolIcon,
    pub label: String,
    /// The label, and what one should know before clicking.
    pub tip: String,
    pub danger: bool,
    pub run: ToolRun,
}

/// The icon for a command. Those without one are elsewhere in the details: as
/// a tab, or as a link in the summary.
fn tool_icon(command: &Command) -> Option<ToolIcon> {
    use IconName as I;
    Some(ToolIcon::Named(match command {
        Command::AskAi(_) => return Some(ToolIcon::Assistant),
        Command::Logs(_) | Command::LogsOfOnePod => I::Logs,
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

fn tool_hint(command: &Command, kind: &str) -> &'static str {
    let Command::Request(What::Act(action)) = command else {
        return "";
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

/// The buttons for an object: the commands of its menu, with `None` between
/// groups. Asking the assistant comes first and deleting last.
pub fn toolbar(
    conn: &ClusterConn,
    group: &str,
    kind: &str,
    row: &RowView,
    targets: MenuTargets,
) -> Vec<Option<Tool>> {
    let (context, main_window) = (&conn.context.name, targets.main_window);
    let all = entries(context, &conn.discovery, group, kind, row, main_window);
    let callback = |command: Command| {
        let (conn, row) = (conn.clone(), row.clone());
        let (group, kind) = (group.to_string(), kind.to_string());
        Callback::new(move |()| targets.run(&conn, &group, &kind, &row, command.clone()))
    };
    tool_groups(all)
        .into_iter()
        .map(|entry| {
            let (label, command, run) = match entry? {
                Entry::Item(label, command) => {
                    let run = ToolRun::Now(callback(command.clone()));
                    (label, command, run)
                }
                Entry::Submenu(label, items) => {
                    let (_, first) = items.first()?.clone();
                    let items = items.into_iter();
                    let items =
                        items.map(|(label, command)| MenuItem::action(label, callback(command)));
                    (label, first, ToolRun::Menu(items.collect()))
                }
                Entry::Separator => return None,
            };
            let label = label.trim_end_matches('…').to_string();
            let tip = match tool_hint(&command, kind) {
                "" => label.clone(),
                hint => format!("{label}: {hint}"),
            };
            Some(Tool {
                icon: tool_icon(&command)?,
                label,
                tip,
                danger: matches!(command, Command::Request(What::Act(a)) if a.is_destructive()),
                run,
            })
        })
        .collect()
}

/// The entries of a menu that get a button, with `None` between groups.
fn tool_groups(entries: Vec<Entry>) -> Vec<Option<Entry>> {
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

/// Put text on the clipboard. What is `private` is kept out of the clipboard
/// history of Windows and is not synchronized to other devices.
pub fn copy(text: String, private: bool) -> Result<(), String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("Could not copy: {e}"))?;
    let set = clipboard.set();
    #[cfg(windows)]
    let set = {
        use arboard::SetExtWindows;
        if private {
            set.exclude_from_history().exclude_from_cloud()
        } else {
            set
        }
    };
    #[cfg(not(windows))]
    let _ = private;
    set.text(text).map_err(|e| format!("Could not copy: {e}"))
}

// ------------------------------------------------------------- dialogs ---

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
}

fn kind_of(row: &RowView) -> String {
    row.object["kind"]
        .as_str()
        .unwrap_or("Resource")
        .to_string()
}

/// First container port of a pod, to pre-fill the port-forward form.
fn first_port(row: &RowView) -> Option<u16> {
    let containers = row.object["spec"]["containers"].as_array()?;
    let mut ports = containers
        .iter()
        .flat_map(|c| c["ports"].as_array().into_iter().flatten());
    ports.find_map(|p| u16::try_from(p["containerPort"].as_u64()?).ok())
}

/// The local port to suggest: the same one, moved out of the range that other
/// programs on this machine are likely to use (80 → 8080, 443 → 8443).
fn local_port(port: u16) -> u16 {
    if port < 1000 {
        port + 8000
    } else {
        port
    }
}

/// The dialogs of a table page. They belong to the page and not to the details
/// of a resource, because those close when it goes away.
#[component]
pub fn ObjectDialogs(
    conn: ClusterConn,
    request: Signal<Option<ObjectRequest>>,
    status: Signal<Option<(bool, String)>>,
    /// Something changed in the cluster.
    on_done: EventHandler<()>,
) -> Element {
    let mut confirming = use_signal(|| None::<(RowView, Action)>);
    // The object being edited and the text the editor started with. That is
    // the whole object, not the one shown in the table.
    let mut editing = use_signal(|| None::<(RowView, String)>);
    let mut edit_error = use_signal(|| None::<String>);
    let mut edit_busy = use_signal(|| false);
    // Counts the times the editor was asked for or cancelled, to tell the
    // outcome for the text in it from that for an earlier one.
    let mut edit_session = use_signal(|| 0u32);
    let mut forwarding = use_signal(|| None::<ForwardRequest>);
    let mut values = use_signal(|| None::<RowView>);

    let client = use_signal(|| conn.client.clone());
    let cluster = conn.context.name.clone();
    let cluster_name = use_signal(|| conn.context.name.clone());

    use_effect(move || {
        if request.read().is_none() {
            return;
        }
        let Some(ObjectRequest { row, what }) = request.write().take() else {
            return;
        };
        let client = client.peek().clone();
        match what {
            What::Act(action) => confirming.set(Some((row, action))),
            What::Values => values.set(Some(row)),
            What::ForwardPod => {
                let port = first_port(&row).unwrap_or(8080);
                forwarding.set(Some(ForwardRequest {
                    namespace: row.namespace,
                    pod: row.name,
                    local_port: local_port(port),
                    pod_port: port,
                }));
            }
            What::EditYaml => {
                edit_error.set(None);
                let session = *edit_session.peek() + 1;
                edit_session.set(session);
                spawn(async move {
                    let loaded = manifest::fetch_yaml(&client, &row.object).await;
                    // Another object was chosen in the meantime.
                    if *edit_session.peek() != session {
                        return;
                    }
                    match loaded {
                        Ok(yaml) => editing.set(Some((row, yaml))),
                        Err(e) => {
                            status.set(Some((false, format!("Could not load the object: {e:#}"))));
                        }
                    }
                });
            }
            What::ForwardService(index) => {
                spawn(async move {
                    match service_forward(&client, &row, index).await {
                        Ok(forward) => forwarding.set(Some(forward)),
                        Err(e) => status.set(Some((false, format!("{e:#}")))),
                    }
                });
            }
        }
    });

    let on_confirm = move |action: Action| {
        let Some((row, _)) = confirming.take() else {
            return;
        };
        if action == Action::Drain {
            let text = format!("Draining node {}. This can take two minutes.", row.name);
            status.set(Some((true, text)));
        } else {
            status.set(None);
        }
        let client = client.peek().clone();
        let work = async move {
            podscope_kube::actions::run_action_on(&client, &row.object, action).await
        };
        run_to_end(
            &cluster_name.read(),
            status,
            work,
            |result| Some(outcome(result, String::clone)),
            move |result| {
                status.set(Some(outcome(&result, String::clone)));
                on_done.call(());
            },
        );
    };

    let on_edit_apply = move |yaml: String| {
        let client = client.peek().clone();
        edit_error.set(None);
        edit_busy.set(true);
        let session = edit_session();
        run_to_end(
            &cluster_name.read(),
            edit_busy,
            async move { manifest::update(&client, &yaml, None).await },
            |result| Some(outcome(result, String::clone)),
            move |result| {
                let cancelled = edit_session() != session;
                if !cancelled {
                    edit_busy.set(false);
                }
                match result {
                    Ok(message) => {
                        if !cancelled {
                            editing.set(None);
                        }
                        status.set(Some((true, message)));
                        on_done.call(());
                    }
                    Err(e) if cancelled => status.set(Some((false, format!("{e:#}")))),
                    Err(e) => edit_error.set(Some(format!("{e:#}"))),
                }
            },
        );
    };

    let on_forward = move |forward: ForwardRequest| {
        forwarding.set(None);
        let client = client.peek().clone();
        let cluster = cluster.clone();
        spawn(async move {
            let ForwardRequest {
                namespace,
                pod,
                local_port,
                pod_port,
            } = forward;
            let started =
                portforward::start(&client, &cluster, &namespace, &pod, local_port, pod_port).await;
            status.set(Some(match started {
                Ok(info) => (
                    true,
                    format!(
                        "Forwarding 127.0.0.1:{} → {}/{}:{}",
                        info.local_port, info.namespace, info.pod, info.pod_port
                    ),
                ),
                Err(e) => (false, format!("{e:#}")),
            }));
        });
    };

    rsx! {
        if let Some((row, action)) = confirming() {
            ConfirmAction {
                row,
                action,
                on_confirm,
                on_cancel: move |()| confirming.set(None),
            }
        }
        if let Some((row, initial)) = editing() {
            YamlEditorModal {
                title: format!("Edit YAML — {}/{}", kind_of(&row), row.name),
                initial,
                error: edit_error(),
                busy: edit_busy(),
                on_apply: on_edit_apply,
                on_cancel: move |_| {
                    edit_session += 1;
                    edit_busy.set(false);
                    editing.set(None);
                },
            }
        }
        if let Some(forward) = forwarding() {
            PortForwardModal {
                init_namespace: forward.namespace,
                init_pod: forward.pod,
                init_local_port: forward.local_port.to_string(),
                init_pod_port: forward.pod_port.to_string(),
                on_apply: on_forward,
                on_cancel: move |_| forwarding.set(None),
            }
        }
        if let Some(row) = values() {
            ValuesModal {
                conn: conn.clone(),
                secret: kind_of(&row) == "Secret",
                namespace: row.namespace,
                name: row.name,
                on_close: move |()| values.set(None),
            }
        }
    }
}

/// The pod and port that a port of a Service leads to right now.
async fn service_forward(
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

/// Says what an action does and asks whether to go on. For scaling it also
/// asks for the number.
#[component]
fn ConfirmAction(
    row: RowView,
    action: Action,
    on_confirm: EventHandler<Action>,
    on_cancel: EventHandler<()>,
) -> Element {
    let mut replicas = use_signal(move || match action {
        Action::Scale(n) => n.to_string(),
        _ => String::new(),
    });
    let is_scale = matches!(action, Action::Scale(_));
    let chosen = if is_scale {
        let number = replicas.read().trim().parse::<u16>();
        number.ok().map(|n| Action::Scale(n.into()))
    } else {
        Some(action)
    };
    let button = if action.is_destructive() {
        "btn danger"
    } else {
        "btn primary"
    };

    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_cancel.call(()) }
        div { class: "modal",
            div { class: "modal-title", "{action.label(&kind_of(&row))} \"{row.name}\"" }
            div { class: "modal-text", "{action.confirm_text(&row.object)}" }
            if is_scale {
                div { class: "pf-form",
                    label { class: "pf-field",
                        span { class: "pf-label", "Replicas" }
                        input {
                            class: "pf-input",
                            r#type: "number",
                            min: "0",
                            value: "{replicas}",
                            oninput: move |ev: FormEvent| replicas.set(ev.value()),
                        }
                    }
                }
            }
            div { class: "modal-buttons",
                button { class: "btn", onclick: move |_| on_cancel.call(()), "Cancel" }
                button {
                    class: button,
                    disabled: chosen.is_none(),
                    onclick: move |_| {
                        if let Some(action) = chosen {
                            on_confirm.call(action);
                        }
                    },
                    "{action.verb()}"
                }
            }
        }
    }
}

// -------------------------------------------------------------- values ---

/// One entry of a ConfigMap or Secret. Binary ones have no text.
#[derive(Clone, PartialEq)]
struct ValueEntry {
    key: String,
    text: Option<String>,
    bytes: usize,
}

impl ValueEntry {
    fn new(key: String, value: Vec<u8>) -> Self {
        Self {
            key,
            bytes: value.len(),
            text: String::from_utf8(value).ok(),
        }
    }
}

async fn fetch_values(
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

/// The values of a ConfigMap or Secret, to read or copy. Those of a Secret are
/// fetched when this opens, and hidden until asked for.
#[component]
fn ValuesModal(
    conn: ClusterConn,
    secret: bool,
    namespace: String,
    name: String,
    on_close: EventHandler<()>,
) -> Element {
    let client = conn.client.clone();
    let (ns, object) = (namespace.clone(), name.clone());
    let fetched = use_resource(move || {
        let (client, ns, object) = (client.clone(), ns.clone(), object.clone());
        async move { fetch_values(&client, secret, &ns, &object).await }
    });
    let kind = if secret { "Secret" } else { "ConfigMap" };
    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_close.call(()) }
        div { class: "modal values-modal",
            div { class: "modal-title", "Values of {kind} \"{name}\"" }
            div { class: "values-list",
                match &*fetched.read() {
                    None => rsx! { div { class: "dim", "Loading…" } },
                    Some(Err(e)) => rsx! { div { class: "pf-error", "{e}" } },
                    Some(Ok(entries)) if entries.is_empty() => rsx! {
                        div { class: "dim", "This {kind} is empty." }
                    },
                    Some(Ok(entries)) => rsx! {
                        for entry in entries.clone() {
                            ValueRow { key: "{entry.key}", entry, secret }
                        }
                    },
                }
            }
            div { class: "modal-buttons",
                button { class: "btn", onclick: move |_| on_close.call(()), "Close" }
            }
        }
    }
}

#[component]
fn ValueRow(entry: ValueEntry, secret: bool) -> Element {
    let mut shown = use_signal(move || !secret);
    let mut copied = use_signal(|| None::<Result<(), String>>);
    let ValueEntry { key, text, bytes } = entry;
    rsx! {
        div { class: "value-row",
            div { class: "value-head",
                span { class: "mono", "{key}" }
                span { class: "dim", "{bytes} bytes" }
                div { class: "toolbar-spacer" }
                if let Some(text) = text.clone() {
                    if secret {
                        button {
                            class: "btn",
                            onclick: move |_| shown.toggle(),
                            if shown() { "Hide" } else { "Show" }
                        }
                    }
                    button {
                        class: "btn",
                        onclick: move |_| copied.set(Some(copy(text.clone(), secret))),
                        if matches!(&*copied.read(), Some(Ok(()))) { "Copied" } else { "Copy" }
                    }
                }
            }
            match text {
                None => rsx! { div { class: "dim", "Binary data" } },
                Some(text) if shown() => rsx! { pre { class: "value-text", "{text}" } },
                Some(_) => rsx! { div { class: "dim", "••••••••" } },
            }
            if let Some(Err(e)) = &*copied.read() {
                div { class: "pf-error", "{e}" }
            }
        }
    }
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
        entries("dev", &discovery, group, kind, &row, main_window)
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
            true,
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
        let all = entries("dev", &discovery, "", "Pod", &row("ns", "p", object), true);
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
