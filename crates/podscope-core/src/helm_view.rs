//! Helm releases, their details, and the forms to install and change them.
//!
//! Every change goes through the helm CLI ([`podscope_integrations::helm_cli`]).
//! The list of releases works without it.

use std::time::Duration;

use anyhow::Result;
use kube::Client;
use podscope_integrations::helm::{self, Release, ReleaseResource, ResourceHealth};
use podscope_integrations::helm_cli::{self, ChartVersion, HistoryEntry, OpOptions};
use podscope_kube::summary::Field;

use crate::discovery::DiscoveryCache;
use crate::k8s::ContextInfo;
use crate::object_menu::{IconName, Jump};

// ---------------------------------------------------------------------------
// List of releases
// ---------------------------------------------------------------------------

/// How long to wait before the releases are listed again. They change rarely
/// and each list carries every revision's stored history, so this is slower
/// than for the resource lists.
pub const RELEASES_REFRESH: Duration = Duration::from_secs(30);

/// Stands for the page when it has nothing to list.
pub const ICON: &str = "⎈";

pub const COLUMNS: [&str; 7] = [
    "Namespace",
    "Name",
    "Revision",
    "Status",
    "Chart",
    "App Version",
    UPDATED,
];

/// The column with the time, whose tooltip has the exact one.
pub const UPDATED: &str = "Updated";

/// The label of the button that opens the install form.
pub const CREATE: &str = "+ Create";

/// Which releases the list has.
pub const VERSIONS_HINT: &str = "Releases of Helm 3 and later";

/// Shown until the first list is there, which can take a while.
pub const LOADING_RELEASES: &str = "Loading Helm releases…";

/// Shown instead of the button to install when there is no helm CLI.
pub const HELM_MISSING: &str = "helm CLI not found — write operations disabled";

/// What to do about [`HELM_MISSING`].
pub const HELM_MISSING_HINT: &str = "Install Helm 3+ or place helm.exe next to the app to enable install, upgrade, rollback and uninstall";

/// The releases in the chosen namespaces. None chosen means all.
pub fn visible_releases<'a>(releases: &'a [Release], namespaces: &[String]) -> Vec<&'a Release> {
    releases
        .iter()
        .filter(|r| namespaces.is_empty() || namespaces.iter().any(|n| n == &r.namespace))
        .collect()
}

/// What to show when no release is visible in the chosen namespaces.
pub fn no_releases_text(namespaces: &[String]) -> &'static str {
    match namespaces.len() {
        0 => "No Helm releases found",
        1 => "No Helm releases in this namespace",
        _ => "No Helm releases in the selected namespaces",
    }
}

/// The namespace that the install form starts with: the chosen one if it is
/// the only one.
pub fn install_namespace(namespaces: &[String]) -> String {
    match namespaces {
        [only] => only.clone(),
        _ => "default".to_string(),
    }
}

/// Whether both are the same release, in whatever revision.
pub fn same_release(a: &Release, b: &Release) -> bool {
    a.name == b.name && a.storage_namespace == b.storage_namespace
}

/// Tells releases apart.
pub fn release_key(release: &Release) -> String {
    format!("{}/{}", release.storage_namespace, release.name)
}

/// Tells the states of one release apart too, whose details are not the same.
pub fn revision_key(release: &Release) -> String {
    let (key, revision, status) = (release_key(release), release.revision, &release.status);
    format!("{key}/{revision}/{status}")
}

/// The state of a release in a newer list. `None` if it is gone, for example
/// because it was uninstalled with the helm CLI.
pub fn find_release(releases: &[Release], release: &Release) -> Option<Release> {
    releases.iter().find(|r| same_release(r, release)).cloned()
}

/// The chart of a release with its version.
pub fn chart_text(release: &Release) -> String {
    format!("{} {}", release.chart, release.chart_version)
}

// ---------------------------------------------------------------------------
// Commands of a release
// ---------------------------------------------------------------------------

/// What can be done with a release from its row and from its details.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseCommand {
    Upgrade,
    RollBack,
    /// Opens a list with every [`ReleaseText`].
    Copy,
    Uninstall,
}

impl ReleaseCommand {
    /// The label in the menu of a row.
    pub fn menu_label(self) -> &'static str {
        match self {
            Self::Upgrade => "Upgrade…",
            Self::RollBack => "Rollback…",
            Self::Copy => "Copy",
            Self::Uninstall => "Uninstall…",
        }
    }

    /// The label of the button in the details.
    pub fn tool_label(self) -> &'static str {
        match self {
            Self::Upgrade => "Upgrade",
            Self::RollBack => "Roll back",
            Self::Copy => "Copy",
            Self::Uninstall => "Uninstall",
        }
    }

    /// The label, and what one should know before clicking.
    pub fn tool_tip(self) -> &'static str {
        match self {
            Self::Upgrade => "Upgrade: change the version or the values",
            Self::RollBack => "Roll back: return to an earlier revision",
            Self::Copy => "Copy",
            Self::Uninstall => "Uninstall: deletes everything in the release",
        }
    }

    /// The icon of the button in the details.
    pub fn icon(self) -> IconName {
        match self {
            Self::Upgrade => IconName::Upgrade,
            Self::RollBack => IconName::RollBack,
            Self::Copy => IconName::Copy,
            Self::Uninstall => IconName::Delete,
        }
    }

    /// Whether it deletes something.
    pub fn is_danger(self) -> bool {
        self == Self::Uninstall
    }
}

/// A line in the menu of a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseMenuEntry {
    OpenDetails,
    Separator,
    Command(ReleaseCommand),
}

/// The label of [`ReleaseMenuEntry::OpenDetails`].
pub const OPEN_DETAILS: &str = "Open Details";

/// Whether the release can be upgraded, rolled back and uninstalled here.
pub fn can_change(release: &Release) -> bool {
    helm_cli::available() && release.can_change()
}

/// The menu of a row. `can_change` is what [`can_change`] says of the release.
pub fn release_menu(can_change: bool) -> Vec<ReleaseMenuEntry> {
    use ReleaseCommand::*;
    use ReleaseMenuEntry::{Command, OpenDetails, Separator};
    let mut entries = vec![OpenDetails];
    if can_change {
        entries.extend([Separator, Command(Upgrade), Command(RollBack)]);
    }
    entries.extend([Separator, Command(Copy)]);
    if can_change {
        entries.extend([Separator, Command(Uninstall)]);
    }
    entries
}

/// The buttons in the details, with `None` for a gap. `can_change` is what
/// [`can_change`] says of the release.
pub fn release_tools(can_change: bool) -> Vec<Option<ReleaseCommand>> {
    use ReleaseCommand::*;
    if !can_change {
        return vec![Some(Copy)];
    }
    vec![
        Some(Upgrade),
        Some(RollBack),
        None,
        Some(Copy),
        None,
        Some(Uninstall),
    ]
}

/// A text of a release that can be copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseText {
    Name,
    Chart,
}

impl ReleaseText {
    /// All of them, in the order of the menu.
    pub const ALL: [Self; 2] = [Self::Name, Self::Chart];

    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Chart => "Chart and Version",
        }
    }

    /// What to copy.
    pub fn of(self, release: &Release) -> String {
        match self {
            Self::Name => release.name.clone(),
            Self::Chart => chart_text(release),
        }
    }
}

// ---------------------------------------------------------------------------
// Details of a release
// ---------------------------------------------------------------------------

/// What the details are of.
pub const RELEASE_KIND: &str = "Helm Release";

pub const CHECKING_RESOURCES: &str = "Checking the resources…";
pub const NO_RESOURCES: &str = "This release has no resources.";
pub const RESOURCE_COLUMNS: [&str; 3] = ["Name", "Kind", "State"];
pub const LOADING_VALUES: &str = "Loading the values…";
pub const LOADING_HISTORY: &str = "Loading the history…";
pub const NO_HISTORY: &str = "This release has no history.";
/// Comes after the title of the revision that a release is at.
pub const IS_CURRENT: &str = " · current";

/// Why nothing is known about the resources.
pub fn resources_problem(error: &str) -> String {
    format!("The resources could not be checked: {error}")
}

/// The heading above the resources.
pub fn resources_title(resources: &[ReleaseResource]) -> String {
    format!("Resources ({})", resources.len())
}

/// The label of the button that shows the values.
pub const SHOW_VALUES: &str = "Show values";

/// Shown in place of the values until the user asks for them.
pub const VALUES_HIDDEN: &str = "The values are hidden because they can hold passwords.";

/// Shown when the user gave a release no values.
pub const NO_VALUES: &str = "No values were set. The defaults of the chart apply.";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum HelmTab {
    #[default]
    Summary,
    Values,
    History,
    Notes,
}

/// The tabs of a release with their labels. `helm` tells whether there is a
/// helm CLI, `notes` is what [`notes_text`] returns.
pub fn release_tabs(helm: bool, notes: &str) -> Vec<(HelmTab, &'static str)> {
    let mut tabs = vec![(HelmTab::Summary, "Summary")];
    if helm {
        tabs.push((HelmTab::Values, "Values"));
        tabs.push((HelmTab::History, "History"));
    }
    if !notes.is_empty() {
        tabs.push((HelmTab::Notes, "Notes"));
    }
    tabs
}

/// The tab to show: the wanted one, or the first if the release lacks it.
pub fn shown_tab(tabs: &[(HelmTab, &str)], wanted: HelmTab) -> HelmTab {
    let shown = tabs.iter().map(|(this, _)| *this).find(|t| *t == wanted);
    shown.unwrap_or_default()
}

/// The notes of a release without the heading that helm prints above them. The
/// tab says so already.
pub fn notes_text(notes: &str) -> &str {
    let text = notes.trim();
    let text = text.strip_prefix("NOTES:").unwrap_or(text);
    text.trim_start_matches(['\r', '\n'])
}

/// "pending-upgrade" as "Pending upgrade".
pub fn status_text(status: &str) -> String {
    let text = status.replace('-', " ");
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => "Unknown".to_string(),
    }
}

fn field(label: &str, value: String, exact: &str) -> Field {
    Field {
        label: label.to_string(),
        value,
        link: None,
        exact: exact.to_string(),
    }
}

/// What the summary says about a release.
pub fn release_fields(release: &Release) -> Vec<Field> {
    vec![
        field("Chart", chart_text(release), ""),
        field("App version", release.app_version.clone(), ""),
        field("Revision", release.revision.to_string(), ""),
        field("Updated", helm::when(&release.updated), &release.updated),
    ]
}

/// What the history says about a revision.
pub fn revision_fields(entry: &HistoryEntry) -> Vec<Field> {
    let mut fields = vec![
        field("Status", status_text(&entry.status), ""),
        field("Chart", entry.chart.clone(), ""),
    ];
    if !entry.description.is_empty() {
        fields.push(field("Description", entry.description.clone(), ""));
    }
    fields
}

/// The heading of [`cannot_change_reason`].
pub const CANNOT_CHANGE: &str = "Helm cannot change this release";

/// Why Helm cannot change a release whose records are in another namespace
/// than its resources, see [`Release::can_change`].
pub fn cannot_change_reason(release: &Release) -> String {
    format!(
        "Its records are in namespace {} and its resources in {}, which Flux can set up but the Helm CLI does not support. Change the HelmRelease that it belongs to instead.",
        release.storage_namespace, release.namespace
    )
}

/// Tone, name, and place in the list: what needs attention comes first. The
/// tones are those of [`helm::status_dot`].
pub fn health(of: &ResourceHealth) -> (&'static str, &'static str, u8) {
    match of {
        ResourceHealth::Missing => ("error", "Missing", 0),
        ResourceHealth::Failing => ("error", "Failing", 1),
        ResourceHealth::Unknown => ("unknown", "Unknown", 2),
        ResourceHealth::Healthy => ("ok", "Healthy", 3),
    }
}

/// Tone and text of the badge that sums up the resources. The tone is empty
/// for a neutral badge.
pub fn health_badge(resources: &[ReleaseResource]) -> (&'static str, String) {
    let count = |wanted: &[ResourceHealth]| {
        let matching = resources.iter().filter(|r| wanted.contains(&r.health));
        matching.count()
    };
    let bad = count(&[ResourceHealth::Failing, ResourceHealth::Missing]);
    let unknown = count(&[ResourceHealth::Unknown]);
    if bad > 0 {
        ("error", format!("{bad} not healthy"))
    } else if unknown > 0 {
        ("", format!("{unknown} unknown"))
    } else {
        ("ok", "All healthy".to_string())
    }
}

/// What needs attention comes first; otherwise the order stays.
fn sort_by_health(resources: &mut [ReleaseResource]) {
    resources.sort_by_key(|resource| health(&resource.health).2);
}

/// The resources of a release with their state, in the order to show.
pub async fn release_resources(client: &Client, release: &Release) -> Result<Vec<ReleaseResource>> {
    let mut all = helm::fetch_release_resources(client, release).await?;
    sort_by_health(&mut all);
    Ok(all)
}

/// The API group of a resource, empty for the core group.
pub fn resource_group(resource: &ReleaseResource) -> &str {
    let version = &resource.api_version;
    version.rsplit_once('/').map_or("", |(group, _)| group)
}

/// Whether to say in which namespace a resource is, because it is not in the
/// one of its release.
pub fn is_elsewhere(resource: &ReleaseResource, release_namespace: &str) -> bool {
    !resource.namespace.is_empty() && resource.namespace != release_namespace
}

/// Where a resource is, for one that [`is_elsewhere`].
pub fn elsewhere_text(resource: &ReleaseResource) -> String {
    format!("in {}", resource.namespace)
}

/// What a click on a resource does, if there is a [`resource_jump`].
pub fn open_resource(resource: &ReleaseResource) -> String {
    format!("Open {} {}", resource.kind, resource.name)
}

/// To the details of a resource, if it has any and there is a page for it.
pub fn resource_jump(resource: &ReleaseResource, discovery: &DiscoveryCache) -> Option<Jump> {
    let (kind, namespace) = (&resource.kind, &resource.namespace);
    let group = resource_group(resource);
    let jump = Jump::to_object(group, kind, namespace, &resource.name, discovery);
    jump.filter(|_| can_open(resource))
}

/// Whether the details of a resource can be opened. A missing one has none.
pub fn can_open(resource: &ReleaseResource) -> bool {
    resource.health != ResourceHealth::Missing
}

/// Clean `helm get values` output for the values editor:
/// - `{}` / `null` / empty → an empty editor (no user-supplied values).
/// - the `USER-SUPPLIED VALUES:` header helm prints above the payload is
///   stripped, so a re-submit round-trips only the YAML itself (keeping the
///   header would merge a junk null-valued key into the release).
pub fn normalize_user_values(txt: &str) -> String {
    let t = txt.trim();
    if t.is_empty() || t == "{}" || t == "null" {
        return String::new();
    }
    let mut lines = txt.lines();
    if lines.next().map(|l| l.trim()) == Some("USER-SUPPLIED VALUES:") {
        let body: String = lines.collect::<Vec<_>>().join("\n");
        let bt = body.trim();
        if bt.is_empty() || bt == "{}" || bt == "null" {
            return String::new();
        }
        return format!("{body}\n");
    }
    txt.to_string()
}

/// The values that the user gave a release, as YAML. Empty if there are none.
pub async fn user_values(context: &ContextInfo, name: &str, namespace: &str) -> Result<String> {
    let text = helm_cli::release_values(context, name, namespace).await?;
    Ok(normalize_user_values(&text))
}

// ---------------------------------------------------------------------------
// Repositories and charts
// ---------------------------------------------------------------------------

pub const REPOSITORIES: &str = "Helm Repositories";
pub const NO_REPOSITORIES: &str = "No repositories configured yet.";
pub const ADD_REPOSITORY: &str = "Add repository";
pub const REMOVE_REPOSITORY: &str = "Remove repository";
pub const UPDATE_INDEXES: &str = "Update indexes";
pub const REPOSITORY_NAME: &str = "Name";
pub const REPOSITORY_URL_EXAMPLE: &str = "https://charts.example.com/stable";

/// Name and URL of a repository to add, or what is wrong with them.
pub fn check_new_repo(name: &str, url: &str) -> Result<(String, String), String> {
    let (name, url) = (name.trim(), url.trim());
    if name.is_empty() || url.is_empty() {
        return Err("Repository name and URL are both required.".into());
    }
    Ok((name.to_string(), url.to_string()))
}

/// The repository part of a `helm search repo` chart name (`repo/chart`).
pub fn chart_repo(c: &ChartVersion) -> &str {
    c.name.rsplit_once('/').map(|(r, _)| r).unwrap_or("")
}

/// The chart part of a `helm search repo` chart name (`repo/chart`).
pub fn chart_name(c: &ChartVersion) -> &str {
    c.name.rsplit_once('/').map(|(_, ch)| ch).unwrap_or(&c.name)
}

/// The charts of a repository, each once.
pub fn chart_names(charts: &[ChartVersion], repo: &str) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for c in charts.iter().filter(|c| chart_repo(c) == repo) {
        let n = chart_name(c).to_string();
        if !seen.contains(&n) {
            seen.push(n);
        }
    }
    seen
}

/// The versions of a chart, newest first.
pub fn chart_versions(charts: &[ChartVersion], repo: &str, chart: &str) -> Vec<String> {
    charts
        .iter()
        .filter(|c| chart_repo(c) == repo && chart_name(c) == chart)
        .map(|c| c.version.clone())
        .collect()
}

/// The version to offer when the user picks a chart. Empty if there is none.
pub fn newest_version(charts: &[ChartVersion], repo: &str, chart: &str) -> String {
    charts
        .iter()
        .find(|c| chart_name(c) == chart && chart_repo(c) == repo)
        .map(|c| c.version.clone())
        .unwrap_or_default()
}

/// Repository, chart and version to offer for an upgrade. The version is left
/// open when the one in use is not in any repository, and everything is when
/// the chart is not: an upgrade must not be to something nobody chose.
pub fn current_chart(
    charts: &[ChartVersion],
    chart: &str,
    version: &str,
) -> (String, String, String) {
    let mut same_chart = charts.iter().filter(|c| chart_name(c) == chart);
    if let Some(c) = same_chart.clone().find(|c| c.version == version) {
        return (chart_repo(c).into(), chart.into(), version.into());
    }
    same_chart
        .next()
        .map(|c| (chart_repo(c).into(), chart.into(), String::new()))
        .unwrap_or_default()
}

/// Chart and version to offer for an upgrade when the user picks a repository:
/// the chart of the release if this repository has it.
pub fn current_chart_in(
    charts: &[ChartVersion],
    repo: &str,
    chart: &str,
    version: &str,
) -> (String, String) {
    let here: Vec<_> = charts
        .iter()
        .filter(|c| chart_repo(c) == repo)
        .cloned()
        .collect();
    let (_, chart, version) = current_chart(&here, chart, version);
    (chart, version)
}

/// The first chart of a repository and its newest version.
pub fn first_chart(charts: &[ChartVersion], repo: &str) -> (String, String) {
    charts
        .iter()
        .find(|c| chart_repo(c) == repo)
        .map(|c| (chart_name(c).into(), c.version.clone()))
        .unwrap_or_default()
}

/// Repository, chart and version to select in the install form after the
/// charts were loaded again. `None` if the selection can stay, or if there is
/// nothing to select.
pub fn replaced_selection(
    charts: &[ChartVersion],
    repo: &str,
    chart: &str,
) -> Option<(String, String, String)> {
    let still_there = charts
        .iter()
        .any(|c| chart_repo(c) == repo && chart_name(c) == chart);
    if still_there {
        return None;
    }
    let repo = chart_repo(charts.first()?).to_string();
    let (chart, version) = first_chart(charts, &repo);
    Some((repo, chart, version))
}

/// The version for the helm CLI, which takes the newest if none is given.
fn version_arg(version: &str) -> Option<&str> {
    Some(version).filter(|v| !v.is_empty())
}

/// The default values of a chart as YAML.
pub async fn chart_defaults(repo: &str, chart: &str, version: &str) -> Result<String> {
    helm_cli::chart_values(&format!("{repo}/{chart}"), version_arg(version)).await
}

// ---------------------------------------------------------------------------
// Install and upgrade
// ---------------------------------------------------------------------------

/// Shown in the install form while there is no repository. The middle is a link
/// that opens [`REPOSITORIES`].
pub const ADD_FIRST_REPOSITORY: [&str; 3] = [
    "No helm repositories are configured yet. ",
    "Add a repository",
    " to browse charts.",
];
pub const MANAGE_REPOSITORIES: &str = "Manage repositories…";

// The fields of the forms to install and upgrade.
pub const REPOSITORY: &str = "Repository";
pub const CHART: &str = "Chart";
pub const VERSION: &str = "Version";
pub const RELEASE_NAME: &str = "Release name";
pub const RELEASE_NAME_EXAMPLE: &str = "my-release";
pub const NAMESPACE: &str = "Namespace";
pub const VALUES: &str = "Values";
pub const LOAD_CHART_VALUES: &str = "Load chart values";
pub const PREVIEW_TITLE: &str = "Preview (dry run)";

/// Shown in a list from which nothing is chosen.
pub const SELECT: &str = "Select…";

/// Label of the option to wait, in the forms to install, upgrade and roll back.
pub const WAIT_LABEL: &str = "Wait for resources to be ready (up to 5 minutes)";

/// Label of the option to undo a failed install or upgrade.
pub const ROLL_BACK_LABEL: &str = "Roll back if the operation fails";

/// The title of the install form.
pub fn install_title(repo: &str, chart: &str) -> String {
    if repo.is_empty() || chart.is_empty() {
        "Helm Install".to_string()
    } else {
        format!("Helm Install: {repo}/{chart}")
    }
}

/// The title of the upgrade form.
pub fn upgrade_title(release: &str) -> String {
    format!("Helm Upgrade: {release}")
}

/// The label of the button that shows and hides the dry run.
pub fn preview_label(shown: bool) -> &'static str {
    if shown {
        "Hide preview"
    } else {
        "Preview"
    }
}

/// Whether the install form is ready to be sent.
pub fn can_install(busy: bool, release: &str, chart: &str) -> bool {
    !busy && !release.trim().is_empty() && !chart.is_empty()
}

/// Whether the upgrade form is ready to be sent. The text replaces the values
/// of the release, so it has to wait until they are known.
pub fn can_upgrade(busy: bool, values_known: bool, chart: &str, version: &str) -> bool {
    !busy && values_known && !chart.is_empty() && !version.is_empty()
}

/// Whether the button with [`preview_label`] works in the upgrade form. Hiding
/// the preview needs no complete form. `ready` is what [`can_upgrade`] says.
pub fn can_preview_upgrade(busy: bool, shown: bool, ready: bool) -> bool {
    !busy && (shown || ready)
}

/// What to say when an upgrade cannot start from the current values.
pub fn values_unreadable(error: &anyhow::Error) -> String {
    format!("The current values could not be read, and an upgrade would lose them: {error:#}")
}

/// What the user filled in to install a chart or to upgrade a release.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartRequest {
    pub release: String,
    pub namespace: String,
    pub repo: String,
    pub chart: String,
    /// Empty for the newest.
    pub version: String,
    /// YAML, can be empty.
    pub values: String,
    pub wait: bool,
    pub rollback_on_failure: bool,
}

impl ChartRequest {
    /// The request to install, or what is missing.
    pub fn check_install(mut self) -> Result<Self, String> {
        self.release = self.release.trim().to_string();
        if self.release.is_empty() {
            return Err("A release name is required.".into());
        }
        if self.repo.is_empty() || self.chart.is_empty() {
            return Err("Pick a chart to install.".into());
        }
        Ok(self)
    }

    /// The request to upgrade, or what is missing.
    pub fn check_upgrade(self) -> Result<Self, String> {
        if self.repo.is_empty() || self.chart.is_empty() || self.version.is_empty() {
            return Err("Pick a chart and a version to upgrade to.".into());
        }
        Ok(self)
    }

    /// Installs the chart. A dry run only returns what would be created.
    pub async fn install(self, context: &ContextInfo, dry_run: bool) -> Result<String> {
        let (release, chart_ref, version, o) = self.into_args();
        let version = version_arg(&version);
        helm_cli::install(context, &release, &chart_ref, version, &o, dry_run).await
    }

    /// Upgrades the release. A dry run only returns what it would become.
    pub async fn upgrade(self, context: &ContextInfo, dry_run: bool) -> Result<String> {
        let (release, chart_ref, version, o) = self.into_args();
        let version = version_arg(&version);
        helm_cli::upgrade(context, &release, &chart_ref, version, &o, dry_run).await
    }

    /// Release, `repo/chart`, version and options for the helm CLI.
    fn into_args(self) -> (String, String, String, OpOptions) {
        let options = OpOptions {
            namespace: self.namespace,
            values: self.values,
            wait: self.wait,
            rollback_on_failure: self.rollback_on_failure,
        };
        let chart_ref = format!("{}/{}", self.repo, self.chart);
        (self.release, chart_ref, self.version, options)
    }
}

/// The outcome of an install.
pub fn installed_text(release: &str) -> String {
    format!("Installed {release}")
}

/// The outcome of an upgrade.
pub fn upgraded_text(release: &str) -> String {
    format!("Upgraded {release}")
}

// ---------------------------------------------------------------------------
// Rollback and uninstall
// ---------------------------------------------------------------------------

/// The title of the rollback form.
pub fn rollback_title(release: &str) -> String {
    format!("Helm Rollback: {release}")
}

/// Shown instead of a list of revisions if there are none.
pub const NOTHING_TO_ROLL_BACK: &str = "The release has no history.";

/// The label of the list of revisions.
pub const REVISION: &str = "Revision";

/// Shown while no revision is selected.
pub const NO_PREVIOUS_REVISION: &str = "No earlier working revision. Choose one…";

pub const UNINSTALL_TITLE: &str = "Uninstall release";

/// Goes around the release, its namespace and the cluster.
pub const UNINSTALL_QUESTION: [&str; 4] = ["Uninstall ", " from namespace ", " of cluster ", "?"];

/// What to know before uninstalling a release.
pub const UNINSTALL_WARNING: &str = "Helm deletes the resources this release created, along with its history, so it cannot be rolled back afterwards.";

/// The revision that a release is at.
pub fn current_revision(history: &[HistoryEntry]) -> Option<i64> {
    history.iter().map(|e| e.revision).max()
}

/// The revision to suggest for a rollback: the one before the current one that
/// was in use.
pub fn previous_revision(history: &[HistoryEntry]) -> Option<i64> {
    let current = current_revision(history)?;
    history
        .iter()
        .filter(|e| e.revision < current)
        .filter(|e| matches!(e.status.as_str(), "deployed" | "superseded"))
        .map(|e| e.revision)
        .max()
}

/// A revision as a choice in the rollback form.
pub fn revision_label(entry: &HistoryEntry, current: Option<i64>) -> String {
    let prefix = if Some(entry.revision) == current {
        "Current: "
    } else {
        ""
    };
    format!(
        "{prefix}#{} · {} · {} · {}",
        entry.revision,
        entry.status,
        entry.chart,
        helm::when(&entry.updated)
    )
}

/// The revision selected in the rollback form, or what is missing.
pub fn check_revision(selected: &str) -> Result<i64, String> {
    selected
        .parse()
        .map_err(|_| "Pick a revision to roll back to.".to_string())
}

/// The outcome of a rollback.
pub fn rolled_back_text(release: &str, revision: i64) -> String {
    format!("Rolled {release} back to revision {revision}")
}

/// The outcome of an uninstall.
pub fn uninstalled_text(release: &str) -> String {
    format!("Uninstalled {release}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::release;

    fn resource(health: ResourceHealth) -> ReleaseResource {
        ReleaseResource {
            api_version: "v1".into(),
            kind: "Service".into(),
            namespace: "a".into(),
            name: "b".into(),
            health,
        }
    }

    fn entry(revision: i64, status: &str) -> HistoryEntry {
        HistoryEntry {
            revision,
            updated: String::new(),
            status: status.to_string(),
            chart: String::new(),
            app_version: String::new(),
            description: String::new(),
        }
    }

    fn charts() -> Vec<ChartVersion> {
        helm_cli::parse_charts(
            r#"[{"name":"a/other","version":"9.0.0"},
                {"name":"a/web","version":"2.0.0"},
                {"name":"b/web","version":"2.0.0"},
                {"name":"b/web","version":"1.0.0"}]"#,
        )
        .unwrap()
    }

    fn request() -> ChartRequest {
        ChartRequest {
            release: " shop ".into(),
            namespace: "team".into(),
            repo: "a".into(),
            chart: "web".into(),
            version: "2.0.0".into(),
            values: "x: 1\n".into(),
            wait: true,
            rollback_on_failure: false,
        }
    }

    #[test]
    fn the_list_follows_the_chosen_namespaces() {
        let all = [release("a", "x"), release("b", "y"), release("c", "z")];
        let names = |chosen: &[&str]| {
            let chosen: Vec<String> = chosen.iter().map(|n| n.to_string()).collect();
            let visible = visible_releases(&all, &chosen);
            let names: Vec<String> = visible.into_iter().map(|r| r.name.clone()).collect();
            let text = no_releases_text(&chosen);
            (names.join(" "), install_namespace(&chosen), text)
        };
        assert_eq!(
            names(&[]),
            ("x y z".into(), "default".into(), "No Helm releases found")
        );
        assert_eq!(
            names(&["b"]),
            ("y".into(), "b".into(), "No Helm releases in this namespace")
        );
        assert_eq!(
            names(&["a", "c"]),
            (
                "x z".into(),
                "default".into(),
                "No Helm releases in the selected namespaces"
            )
        );
    }

    #[test]
    fn a_release_is_found_again_in_a_newer_list() {
        let old = release("a", "x");
        let mut new = old.clone();
        new.revision = 2;
        let list = [release("b", "x"), new.clone()];
        assert_eq!(find_release(&list, &old), Some(new));
        assert_eq!(find_release(&list[..1], &old), None);
    }

    #[test]
    fn a_release_that_helm_cannot_change_can_only_be_copied() {
        use ReleaseCommand::*;
        use ReleaseMenuEntry::{Command, OpenDetails, Separator};
        assert_eq!(release_tools(false), [Some(Copy)]);
        assert_eq!(
            release_tools(true),
            [
                Some(Upgrade),
                Some(RollBack),
                None,
                Some(Copy),
                None,
                Some(Uninstall),
            ]
        );
        assert_eq!(release_menu(false), [OpenDetails, Separator, Command(Copy)]);
        assert_eq!(
            release_menu(true),
            [
                OpenDetails,
                Separator,
                Command(Upgrade),
                Command(RollBack),
                Separator,
                Command(Copy),
                Separator,
                Command(Uninstall),
            ]
        );
    }

    #[test]
    fn a_release_is_copied_as_text() {
        let texts = ReleaseText::ALL.map(|text| text.of(&release("a", "x")));
        assert_eq!(texts, ["x", "web 1.0.0"]);
    }

    #[test]
    fn a_missing_tab_falls_back_to_the_summary() {
        let tabs = release_tabs(true, "");
        assert_eq!(shown_tab(&tabs, HelmTab::Values), HelmTab::Values);
        assert_eq!(shown_tab(&tabs, HelmTab::Notes), HelmTab::Summary);
        let tabs = release_tabs(false, "Hello");
        assert_eq!(shown_tab(&tabs, HelmTab::Values), HelmTab::Summary);
        assert_eq!(shown_tab(&tabs, HelmTab::Notes), HelmTab::Notes);
    }

    #[test]
    fn notes_lose_their_heading_but_keep_their_indent() {
        assert_eq!(notes_text("NOTES:\r\n\n  Open it\n"), "  Open it");
        assert_eq!(notes_text("Open it\n"), "Open it");
        assert_eq!(notes_text("NOTES:\n"), "");
    }

    #[test]
    fn a_status_reads_as_text() {
        assert_eq!(status_text("deployed"), "Deployed");
        assert_eq!(status_text("pending-upgrade"), "Pending upgrade");
        assert_eq!(status_text(""), "Unknown");
    }

    #[test]
    fn the_badge_names_the_worst() {
        use ResourceHealth::*;
        let badge = |all: &[ResourceHealth]| {
            let all = all.iter().map(|health| resource(*health));
            health_badge(&all.collect::<Vec<_>>()).1
        };
        assert_eq!(badge(&[Healthy, Healthy]), "All healthy");
        assert_eq!(badge(&[Healthy, Unknown]), "1 unknown");
        assert_eq!(badge(&[Missing, Unknown, Failing]), "2 not healthy");
    }

    #[test]
    fn resources_that_need_attention_come_first() {
        use ResourceHealth::*;
        let mut all = [Healthy, Unknown, Failing, Missing].map(resource);
        sort_by_health(&mut all);
        assert_eq!(all.map(|r| r.health), [Missing, Failing, Unknown, Healthy]);
    }

    #[test]
    fn a_resource_tells_its_group_and_when_it_is_elsewhere() {
        let mut this = resource(ResourceHealth::Healthy);
        assert_eq!(resource_group(&this), "");
        assert!(!is_elsewhere(&this, "a"));
        assert!(is_elsewhere(&this, "other"));
        this.api_version = "apps/v1".into();
        this.namespace = String::new();
        assert_eq!(resource_group(&this), "apps");
        assert!(!is_elsewhere(&this, "a"));
    }

    #[test]
    fn a_missing_resource_cannot_be_opened() {
        use ResourceHealth::*;
        let open = [Missing, Failing, Unknown, Healthy].map(|h| can_open(&resource(h)));
        assert_eq!(open, [false, true, true, true]);
    }

    #[test]
    fn a_new_repository_needs_name_and_url() {
        let ok = check_new_repo(" stable ", " https://charts.example.com ");
        assert_eq!(
            ok,
            Ok(("stable".into(), "https://charts.example.com".into()))
        );
        assert!(check_new_repo("stable", "  ").is_err());
        assert!(check_new_repo("", "https://charts.example.com").is_err());
    }

    #[test]
    fn the_pickers_list_charts_and_versions_of_one_repository() {
        let charts = charts();
        assert_eq!(chart_names(&charts, "a"), ["other", "web"]);
        assert_eq!(chart_names(&charts, "b"), ["web"]);
        assert_eq!(chart_versions(&charts, "b", "web"), ["2.0.0", "1.0.0"]);
        assert_eq!(newest_version(&charts, "b", "web"), "2.0.0");
        assert_eq!(newest_version(&charts, "b", "other"), "");
    }

    #[test]
    fn upgrade_offers_only_what_is_installed() {
        let charts = charts();
        let offer = |chart: &str, version: &str| {
            let (repo, chart, version) = current_chart(&charts, chart, version);
            format!("{repo}/{chart} {version}")
        };
        assert_eq!(offer("web", "1.0.0"), "b/web 1.0.0");
        assert_eq!(offer("web", "0.1.0"), "a/web ");
        assert_eq!(offer("missing", "1.0.0"), "/ ");
    }

    #[test]
    fn another_repository_keeps_the_chart_of_the_release() {
        let charts = charts();
        let offer = |repo: &str, chart: &str| current_chart_in(&charts, repo, chart, "1.0.0");
        assert_eq!(offer("b", "web"), ("web".into(), "1.0.0".into()));
        assert_eq!(offer("a", "web"), ("web".into(), String::new()));
        assert_eq!(offer("b", "other"), (String::new(), String::new()));
    }

    #[test]
    fn a_selection_is_replaced_only_when_it_is_gone() {
        let charts = charts();
        assert_eq!(replaced_selection(&charts, "b", "web"), None);
        assert_eq!(
            replaced_selection(&charts, "b", "other"),
            Some(("a".into(), "other".into(), "9.0.0".into()))
        );
        assert_eq!(replaced_selection(&[], "b", "web"), None);
    }

    #[test]
    fn an_install_needs_a_name_and_a_chart() {
        assert_eq!(request().check_install().unwrap().release, "shop");
        let mut unnamed = request();
        unnamed.release = "  ".into();
        unnamed.chart = String::new();
        assert_eq!(
            unnamed.check_install(),
            Err("A release name is required.".into())
        );
        let mut no_chart = request();
        no_chart.chart = String::new();
        assert_eq!(
            no_chart.check_install(),
            Err("Pick a chart to install.".into())
        );
        let mut newest = request();
        newest.version = String::new();
        assert!(newest.clone().check_install().is_ok());
        assert_eq!(
            newest.check_upgrade(),
            Err("Pick a chart and a version to upgrade to.".into())
        );
    }

    #[test]
    fn a_form_becomes_arguments_for_helm() {
        let (release, chart_ref, version, o) = request().check_install().unwrap().into_args();
        assert_eq!((release.as_str(), chart_ref.as_str()), ("shop", "a/web"));
        assert_eq!(version_arg(&version), Some("2.0.0"));
        assert_eq!(version_arg(""), None);
        assert_eq!(
            (o.namespace.as_str(), o.values.as_str()),
            ("team", "x: 1\n")
        );
        assert!(o.wait && !o.rollback_on_failure);
    }

    #[test]
    fn an_upgrade_waits_for_the_current_values() {
        assert!(can_upgrade(false, true, "web", "1.0.0"));
        assert!(!can_upgrade(false, false, "web", "1.0.0"));
        assert!(!can_upgrade(true, true, "web", "1.0.0"));
        assert!(!can_upgrade(false, true, "web", ""));
        assert!(can_install(false, "shop", "web"));
        assert!(!can_install(false, " ", "web"));
    }

    #[test]
    fn a_preview_can_be_hidden_while_the_form_is_incomplete() {
        assert!(can_preview_upgrade(false, true, false));
        assert!(can_preview_upgrade(false, false, true));
        assert!(!can_preview_upgrade(false, false, false));
        assert!(!can_preview_upgrade(true, true, true));
    }

    #[test]
    fn a_rollback_goes_to_an_earlier_revision_that_worked() {
        let suggested = |statuses: &[&str]| {
            let entries = statuses.iter().zip(1..).map(|(s, n)| entry(n, s));
            previous_revision(&entries.collect::<Vec<_>>())
        };
        assert_eq!(
            suggested(&["superseded", "superseded", "deployed"]),
            Some(2)
        );
        assert_eq!(suggested(&["superseded", "failed", "deployed"]), Some(1));
        assert_eq!(suggested(&["deployed", "failed"]), Some(1));
        assert_eq!(suggested(&["failed", "deployed"]), None);
        assert_eq!(suggested(&["deployed"]), None);
        assert_eq!(suggested(&[]), None);
    }

    #[test]
    fn a_revision_names_the_current_one() {
        let mut this = entry(3, "deployed");
        this.chart = "web-1.0.0".into();
        this.updated = "unknown".into();
        assert_eq!(
            revision_label(&this, Some(3)),
            "Current: #3 · deployed · web-1.0.0 · unknown"
        );
        assert_eq!(
            revision_label(&this, Some(4)),
            "#3 · deployed · web-1.0.0 · unknown"
        );
        assert_eq!(check_revision("3"), Ok(3));
        assert!(check_revision("").is_err());
    }

    #[test]
    fn user_values_strips_header() {
        let raw = "USER-SUPPLIED VALUES:\nmessage: hello\n";
        assert_eq!(normalize_user_values(raw), "message: hello\n");
    }

    #[test]
    fn user_values_empty_forms() {
        assert_eq!(normalize_user_values(""), "");
        assert_eq!(normalize_user_values("{}"), "");
        assert_eq!(normalize_user_values("null"), "");
        assert_eq!(normalize_user_values("USER-SUPPLIED VALUES:\n{}\n"), "");
    }

    #[test]
    fn user_values_passthrough_without_header() {
        let raw = "replicaCount: 2\n";
        assert_eq!(normalize_user_values(raw), raw);
    }
}
