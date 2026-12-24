//! What is around the pages: the entries of the sidebar and the hotbar, the
//! cluster tabs and the status bar.

use podscope_ai::{AiRunInfo, ChatMode};
use podscope_kube::portforward::ForwardInfo;

// Alias: this module has its own `NavEntry` for the Flux tree.
use crate::discovery::NavEntry as DiscoveryEntry;
use crate::eso::EsoView;
use crate::extensions::NavigationContribution;
use crate::flux::FluxView;
use crate::page::Page;
use crate::workspace::ConnState;

// --------------------------------------------------------------- sidebar ---

/// A page inside a group of the sidebar.
#[derive(Clone, Debug, PartialEq)]
pub struct NavLink {
    /// Tells the links of one group apart.
    pub key: String,
    pub label: String,
    pub target: Page,
}

impl NavLink {
    fn page(label: &str, target: Page) -> Self {
        Self {
            key: target.title(),
            label: label.to_string(),
            target,
        }
    }
}

/// The kinds of one API group under Custom Resources.
#[derive(Clone, Debug, PartialEq)]
pub struct NavFolder {
    /// Remembers that the folder is expanded.
    pub key: String,
    /// The API group, which is also the label.
    pub group: String,
    pub links: Vec<NavLink>,
}

/// One entry of a tree-style navigator group: a page with its label and icon,
/// or a collapsible subgroup of entries. The Flux menu nests Sources, Image
/// Automation and Notifications.
#[derive(Clone, Debug, PartialEq)]
pub enum NavEntry {
    Item(&'static str, &'static str, Page),
    Group(&'static str, &'static str, &'static [NavEntry]),
}

/// One row at the top level of the sidebar, with what is below it. Groups are
/// remembered as expanded by their label.
#[derive(Clone, Debug, PartialEq)]
pub enum NavSection {
    Page {
        label: String,
        icon: String,
        target: Page,
    },
    Group {
        label: &'static str,
        icon: &'static str,
        links: Vec<NavLink>,
    },
    Tree {
        label: &'static str,
        icon: &'static str,
        entries: &'static [NavEntry],
    },
    /// The kinds of the cluster are not known yet. Not clickable.
    Discovering {
        label: &'static str,
        icon: &'static str,
    },
    /// The CRD objects themselves come first, then one folder per API group.
    CustomResources {
        label: &'static str,
        icon: &'static str,
        definitions: Option<NavLink>,
        folders: Vec<NavFolder>,
    },
}

impl NavSection {
    pub fn label(&self) -> &str {
        match self {
            Self::Page { label, .. } => label,
            Self::Group { label, .. }
            | Self::Tree { label, .. }
            | Self::Discovering { label, .. }
            | Self::CustomResources { label, .. } => label,
        }
    }
}

const FLUX_ENTRIES: &[NavEntry] = &[
    NavEntry::Item("Dashboard", "⧉", Page::Flux(FluxView::Dashboard)),
    NavEntry::Item("Kustomizations", "⌗", Page::Flux(FluxView::Kustomizations)),
    NavEntry::Item("Helm Releases", "⎈", Page::Flux(FluxView::HelmReleases)),
    NavEntry::Group(
        "Sources",
        "⛁",
        &[
            NavEntry::Item(
                "Git Repositories",
                "⛁",
                Page::Flux(FluxView::GitRepositories),
            ),
            NavEntry::Item(
                "OCI Repositories",
                "⛁",
                Page::Flux(FluxView::OciRepositories),
            ),
            NavEntry::Item(
                "Helm Repositories",
                "⛁",
                Page::Flux(FluxView::HelmRepositories),
            ),
            NavEntry::Item("Buckets", "⛁", Page::Flux(FluxView::Buckets)),
            NavEntry::Item(
                "External Artifacts",
                "⛁",
                Page::Flux(FluxView::ExternalArtifacts),
            ),
        ],
    ),
    NavEntry::Group(
        "Image Automation",
        "◫",
        &[
            NavEntry::Item(
                "Image Repositories",
                "◫",
                Page::Flux(FluxView::ImageRepositories),
            ),
            NavEntry::Item("Image Policies", "◫", Page::Flux(FluxView::ImagePolicies)),
            NavEntry::Item(
                "Image Update Automations",
                "◫",
                Page::Flux(FluxView::ImageUpdateAutomations),
            ),
        ],
    ),
    NavEntry::Group(
        "Notifications",
        "✉",
        &[
            NavEntry::Item("Alerts", "✉", Page::Flux(FluxView::Alerts)),
            NavEntry::Item("Providers", "✉", Page::Flux(FluxView::Providers)),
            NavEntry::Item("Receivers", "✉", Page::Flux(FluxView::Receivers)),
        ],
    ),
];

/// Whether the cluster has the CRDs of External Secrets, and with them the
/// pages for it.
pub fn has_external_secrets(discovery: &[DiscoveryEntry]) -> bool {
    discovery
        .iter()
        .any(|e| e.group == "external-secrets.io" && e.kind == "ExternalSecret")
}

/// The sidebar below the clusters, from top to bottom.
///
/// Where discovered kinds go:
/// - built-in kinds with a section join that section;
/// - the CustomResourceDefinition kind becomes "Definitions", the first
///   entry of Custom Resources;
/// - other CRD kinds get one folder per API group in Custom Resources;
/// - everything else goes under "More".
///
/// External Secrets has pages of its own, shown when its CRDs exist.
///
/// `discovering` is true while the cluster is connecting or its kinds are
/// still being read.
pub fn nav_sections(
    discovery: &[DiscoveryEntry],
    discovering: bool,
    contributed: &[NavigationContribution],
) -> Vec<NavSection> {
    let eso_present = has_external_secrets(discovery);
    let eso_push_known = eso_present
        && discovery
            .iter()
            .any(|e| e.group == "external-secrets.io" && e.kind == "PushSecret");
    let eso_generators_known = eso_present
        && discovery
            .iter()
            .any(|e| e.group == "generators.external-secrets.io");

    // (section, key, label) of the built-in kinds.
    let mut sectioned: Vec<(&'static str, String, String)> = Vec::new();
    let mut definitions: Option<NavLink> = None;
    let mut crd_folders: Vec<NavFolder> = Vec::new();
    let mut more_items: Vec<NavLink> = Vec::new();
    for entry in discovery {
        if entry.group == "apiextensions.k8s.io" {
            // The CRD objects themselves: "Definitions" under Custom
            // Resources. (Discovery yields exactly one kind for the group.)
            definitions = Some(NavLink {
                key: "definitions".to_string(),
                label: "Definitions".to_string(),
                target: Page::Generic(entry.id.clone()),
            });
            continue;
        }
        // Before the CRD branch: a few CRDs, such as VerticalPodAutoscaler,
        // belong next to built-in kinds.
        if let Some(section) = crate::discovery::section(&entry.group, &entry.kind) {
            sectioned.push((
                section,
                entry.id.clone(),
                crate::discovery::plural(&entry.kind),
            ));
            continue;
        }
        // Listed in the External Secrets group instead, except for kinds
        // that have no page there.
        if eso_present && crate::eso::has_page(&entry.group, &entry.kind) {
            continue;
        }
        if entry.crd {
            let link = NavLink {
                key: entry.id.clone(),
                label: crate::discovery::humanize_kind(&entry.kind),
                target: Page::Generic(entry.id.clone()),
            };
            // Entries arrive sorted by (group, kind), but CRD groups
            // interleave with native ones alphabetically, so match by group
            // name rather than folding consecutive runs.
            match crd_folders.iter_mut().find(|f| f.group == entry.group) {
                Some(folder) => folder.links.push(link),
                None => crd_folders.push(NavFolder {
                    key: format!("cr-folder:{}", entry.group),
                    group: entry.group.clone(),
                    links: vec![link],
                }),
            }
            continue;
        }
        more_items.push(NavLink {
            key: entry.id.clone(),
            label: entry.kind.clone(),
            target: Page::Generic(entry.id.clone()),
        });
    }
    sectioned.sort_by(|a, b| a.2.cmp(&b.2));

    let section_items = |section: &str| -> Vec<NavLink> {
        sectioned
            .iter()
            .filter(|(s, _, _)| *s == section)
            .map(|(_, key, label)| NavLink {
                key: key.clone(),
                label: label.clone(),
                target: Page::Generic(key.clone()),
            })
            .collect()
    };
    let page = |label: &str, icon: &str, target: Page| NavSection::Page {
        label: label.to_string(),
        icon: icon.to_string(),
        target,
    };

    let mut sections = vec![
        page("Overview", "◎", Page::Overview),
        page("Nodes", "⌧", Page::Nodes),
    ];
    // A single page, so the row itself navigates.
    if let Some(namespaces) = section_items("Namespaces").into_iter().next() {
        sections.push(page("Namespaces", "▣", namespaces.target));
    }
    sections.push(page("Events", "≔", Page::Events));
    sections.extend(
        contributed
            .iter()
            .map(|entry| page(&entry.label, &entry.icon, entry.page.clone())),
    );

    let mut workloads = vec![
        NavLink::page("Pods", Page::Pods),
        NavLink::page("Deployments", Page::Deployments),
        NavLink::page("StatefulSets", Page::StatefulSets),
        NavLink::page("DaemonSets", Page::DaemonSets),
        NavLink::page("ReplicaSets", Page::ReplicaSets),
        NavLink::page("Jobs", Page::Jobs),
        NavLink::page("CronJobs", Page::CronJobs),
        NavLink::page("HorizontalPodAutoscalers", Page::HPAs),
    ];
    workloads.extend(section_items("Workloads"));
    let mut network = vec![
        NavLink::page("Services", Page::Services),
        NavLink::page("Ingresses", Page::Ingresses),
    ];
    network.extend(section_items("Network"));
    // Port forwarding belongs with the networking kinds, not as a separate
    // top-level entry; it trails the curated kind pages.
    network.push(NavLink {
        key: "port-forwards".to_string(),
        label: "Port Forwards".to_string(),
        target: Page::PortForwards,
    });
    let mut storage = vec![
        NavLink::page("PersistentVolumes", Page::PersistentVolumes),
        NavLink::page("PersistentVolumeClaims", Page::PersistentVolumeClaims),
    ];
    storage.extend(section_items("Storage"));
    sections.extend([
        NavSection::Group {
            label: "Workloads",
            icon: "⬢",
            links: workloads,
        },
        NavSection::Group {
            label: "Config",
            icon: "⚙",
            links: vec![
                NavLink::page("ConfigMaps", Page::ConfigMaps),
                NavLink::page("Secrets", Page::Secrets),
            ],
        },
        NavSection::Group {
            label: "Network",
            icon: "⛯",
            links: network,
        },
        NavSection::Group {
            label: "Storage",
            icon: "⬒",
            links: storage,
        },
    ]);
    // These have no pages of their own, so they are only there with a kind.
    for (label, icon) in [
        ("Policy", "⚖"),
        ("Access Control", "⛨"),
        ("Dynamic Resource Allocation", "▦"),
        ("System", "⚒"),
    ] {
        let links = section_items(label);
        if !links.is_empty() {
            sections.push(NavSection::Group { label, icon, links });
        }
    }

    sections.push(page("Helm Releases", "⎈", Page::HelmReleases));
    sections.push(NavSection::Tree {
        label: "Flux",
        icon: "⧉",
        entries: FLUX_ENTRIES,
    });
    if eso_present {
        let mut views = vec![
            ("Dashboard", EsoView::Dashboard),
            ("External Secrets", EsoView::ExternalSecrets),
            ("Secret Stores", EsoView::SecretStores),
            ("Cluster External Secrets", EsoView::ClusterExternalSecrets),
        ];
        if eso_push_known {
            views.push(("Push Secrets", EsoView::PushSecrets));
        }
        if eso_generators_known {
            views.push(("Generators", EsoView::Generators));
        }
        sections.push(NavSection::Group {
            label: "External Secrets",
            icon: "☁",
            links: views
                .into_iter()
                .map(|(label, view)| NavLink::page(label, Page::ExternalSecrets(view)))
                .collect(),
        });
    }
    if discovering && discovery.is_empty() {
        sections.push(NavSection::Discovering {
            label: "Discovering…",
            icon: "◌",
        });
    }
    if definitions.is_some() || !crd_folders.is_empty() {
        sections.push(NavSection::CustomResources {
            label: "Custom Resources",
            icon: "⬡",
            definitions,
            folders: crd_folders,
        });
    }
    if !more_items.is_empty() {
        sections.push(NavSection::Group {
            label: "More",
            icon: "⋯",
            links: more_items,
        });
    }
    sections
}

/// What a click on a row of the navigator does.
#[derive(Clone, Debug, PartialEq)]
pub enum NavAction {
    Show(Page),
    /// Opens or closes the group with this name.
    Toggle {
        name: String,
        is_open: bool,
    },
    None,
}

/// One row of the navigator as it is seen, without the closed groups.
#[derive(Clone, Debug, PartialEq)]
pub struct NavRow {
    /// How many groups it is in.
    pub depth: usize,
    pub icon: Option<String>,
    pub label: String,
    pub action: NavAction,
}

/// The rows to see, from top to bottom.
pub fn nav_rows(sections: &[NavSection], expanded: &[String]) -> Vec<NavRow> {
    let mut rows = NavRows {
        expanded,
        rows: Vec::new(),
    };
    for section in sections {
        match section {
            NavSection::Page {
                label,
                icon,
                target,
            } => rows.page(0, Some(icon), label, target),
            NavSection::Group { label, icon, links } => {
                if rows.group(0, Some(icon), label, label) {
                    rows.links(1, links);
                }
            }
            NavSection::Tree {
                label,
                icon,
                entries,
            } => {
                if rows.group(0, Some(icon), label, label) {
                    rows.entries(1, entries);
                }
            }
            NavSection::Discovering { label, icon } => {
                rows.add(0, Some(icon), label, NavAction::None);
            }
            NavSection::CustomResources {
                label,
                icon,
                definitions,
                folders,
            } => {
                if rows.group(0, Some(icon), label, label) {
                    rows.links(1, definitions.as_slice());
                    for folder in folders {
                        if rows.group(1, None, &folder.group, &folder.key) {
                            rows.links(2, &folder.links);
                        }
                    }
                }
            }
        }
    }
    rows.rows
}

struct NavRows<'a> {
    expanded: &'a [String],
    rows: Vec<NavRow>,
}

impl NavRows<'_> {
    fn add(&mut self, depth: usize, icon: Option<&str>, label: &str, action: NavAction) {
        self.rows.push(NavRow {
            depth,
            icon: icon.map(str::to_string),
            label: label.to_string(),
            action,
        });
    }

    fn page(&mut self, depth: usize, icon: Option<&str>, label: &str, target: &Page) {
        self.add(depth, icon, label, NavAction::Show(target.clone()));
    }

    /// Adds the head of a group and says whether what is in it follows.
    fn group(&mut self, depth: usize, icon: Option<&str>, label: &str, name: &str) -> bool {
        let is_open = is_expanded(self.expanded, name);
        let name = name.to_string();
        self.add(depth, icon, label, NavAction::Toggle { name, is_open });
        is_open
    }

    fn links(&mut self, depth: usize, links: &[NavLink]) {
        for link in links {
            self.page(depth, None, &link.label, &link.target);
        }
    }

    fn entries(&mut self, depth: usize, entries: &[NavEntry]) {
        for entry in entries {
            match entry {
                NavEntry::Item(label, icon, target) => {
                    self.page(depth, Some(icon), label, target);
                }
                NavEntry::Group(label, icon, entries) => {
                    if self.group(depth, Some(icon), label, label) {
                        self.entries(depth + 1, entries);
                    }
                }
            }
        }
    }
}

/// Whether the group or folder `name` is open. Groups are closed by default,
/// newly discovered ones too, so the settings keep the open ones.
pub fn is_expanded(expanded: &[String], name: &str) -> bool {
    expanded.iter().any(|g| g == name)
}

/// Opens the group or folder `name`, or closes it.
pub fn toggle_group(expanded: &mut Vec<String>, name: &str) {
    if let Some(pos) = expanded.iter().position(|g| g == name) {
        expanded.remove(pos);
    } else {
        expanded.push(name.to_string());
    }
}

// --------------------------------------------------------------- top bar ---

/// Plain data for one tab in the top-bar strip, without the connection.
#[derive(Clone, PartialEq)]
pub struct TabView {
    pub id: u64,
    /// The kubeconfig context name (stable identity).
    pub context: String,
    /// Shown label: the context name unless a cluster pref overrides it.
    pub display: String,
    /// Custom icon color (`#rrggbb`) from the cluster prefs, if set.
    pub color: Option<String>,
    pub active: bool,
}

/// A page or a prompt in the hotbar.
#[derive(Clone, PartialEq)]
pub struct HotbarCommand {
    pub key: String,
    pub label: String,
    pub icon: &'static str,
    pub page: Option<Page>,
    pub prompt_id: Option<String>,
}

impl HotbarCommand {
    /// Whether this cluster does not have the page, or the prompt is gone.
    pub fn is_missing(&self) -> bool {
        self.page.is_none() && self.prompt_id.is_none()
    }

    /// The first entry of its menu, which does the same as a click.
    pub fn use_label(&self) -> Option<&'static str> {
        if self.page.is_some() {
            Some("Open")
        } else if self.prompt_id.is_some() {
            Some("Run")
        } else {
            None
        }
    }

    pub fn tip(&self) -> String {
        let label = &self.label;
        if self.is_missing() {
            format!("{label} is not available here · Right-click to remove")
        } else {
            format!("{label} · Right-click to remove")
        }
    }
}

/// The last entry of the menu of a command in the hotbar.
pub const REMOVE_FROM_HOTBAR: &str = "Remove from Hotbar";
pub const PREVIOUS_BANK: &str = "Previous Hotbar page";
pub const NEXT_BANK: &str = "Next Hotbar page";

pub const CLOSE_CLUSTER_TAB: &str = "Close cluster tab";
pub const NEW_WINDOW_TIP: &str = "Open the current view group in a new window";
pub const ASK_AI: &str = "Ask AI";

pub fn split_tip(is_split: bool) -> &'static str {
    if is_split {
        "Close split view"
    } else {
        "Split view side by side"
    }
}

pub fn ask_ai_tip(is_connected: bool) -> &'static str {
    if is_connected {
        "Ask AI (Podscope AI assistant)"
    } else {
        "Connect to a cluster to use Ask AI"
    }
}

/// Whether the empty place `slot` is drawn. One place to pin to is enough, but
/// a dragged page can go to any.
pub fn shows_empty_slot(
    commands: &[Option<HotbarCommand>],
    slot: usize,
    is_dragging: bool,
) -> bool {
    is_dragging || commands.iter().position(Option::is_none) == Some(slot)
}

/// Whether an empty place takes a page: the dragged one, or else the open one
/// if it has no place yet.
pub fn can_fill_empty_slot(has_page: bool, is_page_pinned: bool, is_dragging: bool) -> bool {
    is_dragging || (has_page && !is_page_pinned)
}

/// What an empty place in the hotbar says. `page_title` is the page to see, if
/// any is open.
pub fn empty_slot_label(page_title: Option<&str>, is_page_pinned: bool) -> String {
    match page_title {
        Some(title) if is_page_pinned => {
            format!("{title} is in the Hotbar already. Open another page to add it, or drag one here from the sidebar")
        }
        Some(title) => {
            format!("Add {title} to the Hotbar, or drag a page here from the sidebar")
        }
        None => {
            "Open a page to add it to the Hotbar, or drag one here from the sidebar".to_string()
        }
    }
}

/// The title of the main window, which the taskbar shows.
pub fn window_title(context: Option<String>, page_title: Option<String>) -> String {
    let names = ["Podscope".to_string()].into_iter();
    let names = names.chain(context).chain(page_title);
    names.collect::<Vec<_>>().join(" — ")
}

// ------------------------------------------------------------ status bar ---

/// The connection state in words.
pub fn connection_label(conn: &ConnState) -> &'static str {
    match conn {
        ConnState::Connected { .. } => "Connected",
        ConnState::Connecting => "Connecting…",
        ConnState::Failed(_) => "Connection failed",
        ConnState::Disconnected => "Disconnected",
    }
}

/// What a page shows instead of its content while there is no connection.
pub fn connection_hint(conn: &ConnState) -> String {
    match conn {
        ConnState::Connecting => "Connecting to cluster…".to_string(),
        ConnState::Failed(e) => format!("{e}. Select the cluster in the sidebar to try again."),
        ConnState::Disconnected => {
            "No cluster connected — select one in the navigator.".to_string()
        }
        ConnState::Connected { .. } => String::new(),
    }
}

/// Title and text where a page would be if one was open.
pub const NO_PAGE: (&str, &str) = (
    "No page open",
    "Choose one in the sidebar, or press Ctrl+` to search.",
);

/// Title and text of a window without an open cluster.
pub const NO_CLUSTER: (&str, &str) = (
    "No cluster open",
    "Select a cluster in the navigator to open a tab.",
);

/// One row of the Background Processes panel.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcessRow {
    pub id: u64,
    pub summary: String,
    pub target: String,
}

impl From<&ForwardInfo> for ProcessRow {
    fn from(forward: &ForwardInfo) -> Self {
        Self {
            id: forward.id,
            summary: format!(
                "127.0.0.1:{} → {}:{}",
                forward.local_port, forward.pod, forward.pod_port
            ),
            target: format!(
                "{} · {}/{}",
                forward.cluster, forward.namespace, forward.pod
            ),
        }
    }
}

impl From<&AiRunInfo> for ProcessRow {
    fn from(run: &AiRunInfo) -> Self {
        let mode = match run.mode {
            ChatMode::Ask => "Ask",
            ChatMode::Agent => "Agent",
        };
        Self {
            id: run.id,
            summary: format!("{mode} · {}", run.prompt),
            target: run.cluster.clone(),
        }
    }
}

/// The current namespace scope in words. No selection means all namespaces.
pub fn namespace_scope_label(selected: &[String]) -> String {
    if selected.is_empty() {
        "All namespaces".to_string()
    } else if selected.len() == 1 {
        selected[0].clone()
    } else {
        format!("{} namespaces", selected.len())
    }
}

/// The scope after a click on `namespace`, in a cluster with `count` of them.
pub fn toggle_namespace(selected: &[String], namespace: &str, count: usize) -> Vec<String> {
    let mut next = selected.to_vec();
    if let Some(pos) = next.iter().position(|x| x == namespace) {
        next.remove(pos);
    } else {
        next.push(namespace.to_string());
    }
    // Picking every namespace individually is the same scope as "all
    // namespaces".
    if next.len() == count {
        next.clear();
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_groups_hide_their_rows() {
        let kinds = [kind("example.io", "Widget", true)];
        let sections = nav_sections(&kinds, false, &[]);
        let labels = |expanded: &[&str]| {
            let expanded: Vec<_> = expanded.iter().map(|name| name.to_string()).collect();
            let rows = nav_rows(&sections, &expanded).into_iter();
            rows.map(|row| (row.depth, row.label)).collect::<Vec<_>>()
        };
        let has = |rows: &[(usize, String)], depth: usize, label: &str| {
            rows.contains(&(depth, label.to_string()))
        };
        let closed = labels(&[]);
        assert!(has(&closed, 0, "Workloads") && !has(&closed, 1, "Pods"));
        assert!(!has(&closed, 1, "example.io"));

        let open = labels(&["Workloads", "Custom Resources", "Flux", "Sources"]);
        assert!(has(&open, 1, "Pods") && has(&open, 1, "example.io"));
        assert!(has(&open, 1, "Sources") && has(&open, 2, "Buckets"));
        assert!(!has(&open, 1, "Alerts"));
    }

    fn kind(group: &str, kind: &str, crd: bool) -> DiscoveryEntry {
        DiscoveryEntry {
            id: crate::discovery::page_id(group, "v1", kind),
            kind: kind.to_string(),
            group: group.to_string(),
            version: "v1".to_string(),
            plural: String::new(),
            namespaced: true,
            columns: Vec::new(),
            crd,
        }
    }

    fn labels(sections: &[NavSection]) -> Vec<&str> {
        sections.iter().map(NavSection::label).collect()
    }

    fn links<'a>(sections: &'a [NavSection], group: &str) -> Vec<&'a str> {
        let links = sections.iter().find_map(|section| match section {
            NavSection::Group { label, links, .. } if *label == group => Some(links),
            _ => None,
        });
        links.unwrap().iter().map(|l| l.label.as_str()).collect()
    }

    #[test]
    fn the_sidebar_is_complete_without_a_cluster() {
        let registry = crate::extensions::builtin_registry();
        let sections = nav_sections(&[], true, registry.navigation());
        assert_eq!(
            labels(&sections),
            [
                "Overview",
                "Nodes",
                "Events",
                "Metrics",
                "Cost Monitoring",
                "Workloads",
                "Config",
                "Network",
                "Storage",
                "Helm Releases",
                "Flux",
                "Discovering…",
            ]
        );
        assert_eq!(
            links(&sections, "Network"),
            ["Services", "Ingresses", "Port Forwards"]
        );
        let sections = nav_sections(&[], false, &[]);
        assert_eq!(labels(&sections).last(), Some(&"Flux"));
    }

    #[test]
    fn discovered_kinds_have_their_place() {
        let discovery = [
            kind("", "Namespace", false),
            kind("a.example.io", "VirtualService", true),
            kind("apiextensions.k8s.io", "CustomResourceDefinition", false),
            kind("external-secrets.io", "ExternalSecret", true),
            kind("external-secrets.io", "PushSecret", true),
            kind("networking.k8s.io", "NetworkPolicy", false),
            kind("networking.k8s.io", "IngressClass", false),
            kind("policy", "PodDisruptionBudget", false),
            kind("unknown.k8s.io", "Thing", false),
            kind("a.example.io", "Gateway", true),
        ];
        let sections = nav_sections(&discovery, true, &[]);
        assert_eq!(
            labels(&sections),
            [
                "Overview",
                "Nodes",
                "Namespaces",
                "Events",
                "Workloads",
                "Config",
                "Network",
                "Storage",
                "Policy",
                "Helm Releases",
                "Flux",
                "External Secrets",
                "Custom Resources",
                "More",
            ]
        );
        assert_eq!(
            links(&sections, "Network"),
            [
                "Services",
                "Ingresses",
                "IngressClasses",
                "NetworkPolicies",
                "Port Forwards",
            ]
        );
        assert_eq!(
            links(&sections, "External Secrets"),
            [
                "Dashboard",
                "External Secrets",
                "Secret Stores",
                "Cluster External Secrets",
                "Push Secrets",
            ]
        );
        assert_eq!(links(&sections, "More"), ["Thing"]);
        let Some(NavSection::CustomResources {
            definitions,
            folders,
            ..
        }) = sections
            .iter()
            .find(|s| matches!(s, NavSection::CustomResources { .. }))
        else {
            panic!("no Custom Resources");
        };
        assert_eq!(definitions.as_ref().unwrap().label, "Definitions");
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].key, "cr-folder:a.example.io");
        let kinds: Vec<_> = folders[0].links.iter().map(|l| l.label.as_str()).collect();
        assert_eq!(kinds, ["Virtual Service", "Gateway"]);
    }

    #[test]
    fn a_group_opens_and_closes() {
        let mut expanded = vec!["Flux".to_string()];
        toggle_group(&mut expanded, "Network");
        assert!(is_expanded(&expanded, "Network"));
        toggle_group(&mut expanded, "Flux");
        assert_eq!(expanded, ["Network"]);
    }

    #[test]
    fn the_hotbar_tells_what_a_click_does() {
        let mut command = HotbarCommand {
            key: "page:pods".to_string(),
            label: "Pods".to_string(),
            icon: "⬢",
            page: Some(Page::Pods),
            prompt_id: None,
        };
        assert_eq!(command.tip(), "Pods · Right-click to remove");
        command.page = None;
        assert!(command.is_missing());
        assert_eq!(
            command.tip(),
            "Pods is not available here · Right-click to remove"
        );
        assert!(empty_slot_label(Some("Pods"), false).starts_with("Add Pods to"));
        assert!(empty_slot_label(Some("Pods"), true).starts_with("Pods is in"));
        assert!(empty_slot_label(None, false).starts_with("Open a page"));
    }

    #[test]
    fn a_dragged_page_can_go_to_any_empty_slot() {
        let pods = HotbarCommand {
            key: "page:pods".to_string(),
            label: "Pods".to_string(),
            icon: "⬢",
            page: Some(Page::Pods),
            prompt_id: None,
        };
        let commands = [Some(pods), None, None];
        assert!(shows_empty_slot(&commands, 1, false));
        assert!(!shows_empty_slot(&commands, 2, false));
        assert!(shows_empty_slot(&commands, 2, true));
        assert!(can_fill_empty_slot(true, false, false));
        assert!(!can_fill_empty_slot(true, true, false));
        assert!(!can_fill_empty_slot(false, false, false));
        assert!(can_fill_empty_slot(false, false, true));
    }

    #[test]
    fn the_window_is_named_after_what_is_open() {
        assert_eq!(window_title(None, None), "Podscope");
        assert_eq!(
            window_title(Some("dev".into()), Some("Pods".into())),
            "Podscope — dev — Pods"
        );
    }

    #[test]
    fn processes_say_where_they_run() {
        let forward = ForwardInfo {
            id: 7,
            cluster: "dev".to_string(),
            namespace: "web".to_string(),
            pod: "api-0".to_string(),
            local_port: 8080,
            pod_port: 80,
        };
        let row = ProcessRow::from(&forward);
        assert_eq!(row.id, 7);
        assert_eq!(row.summary, "127.0.0.1:8080 → api-0:80");
        assert_eq!(row.target, "dev · web/api-0");
        let run = AiRunInfo {
            id: 8,
            cluster: "dev".to_string(),
            prompt: "Why?".to_string(),
            mode: ChatMode::Agent,
        };
        assert_eq!(ProcessRow::from(&run).summary, "Agent · Why?");
    }

    #[test]
    fn every_namespace_is_the_same_as_all() {
        let one = toggle_namespace(&[], "a", 3);
        assert_eq!(namespace_scope_label(&one), "a");
        let two = toggle_namespace(&one, "b", 3);
        assert_eq!(namespace_scope_label(&two), "2 namespaces");
        assert_eq!(toggle_namespace(&two, "a", 3), ["b"]);
        let all = toggle_namespace(&two, "c", 3);
        assert!(all.is_empty());
        assert_eq!(namespace_scope_label(&all), "All namespaces");
    }
}
