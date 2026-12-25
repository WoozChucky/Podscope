//! The page with the Helm releases of a cluster, and the details of one.
//!
//! The dialogs that change a release are in [`crate::helm_forms`].

use anyhow::Result;
use podscope_integrations::helm::{self, Release, ReleaseResource};
use podscope_integrations::helm_cli::{self, HistoryEntry};

use crate::grid::{Cell, Column, Grid, GridMessage, Sheet};
use crate::helm_view::{
    self, find_release, install_namespace, no_releases_text, notes_text, release_resources,
    release_tabs, revision_key, same_release, shown_tab, user_values, visible_releases, HelmTab,
    ReleaseCommand, ReleaseText, RELEASES_REFRESH,
};
use crate::k8s::ClusterConn;
use crate::model::{Context, Model};
use crate::object_menu::Jump;

// ---------------------------------------------------------------- page ---

/// The dialogs of the page.
#[derive(Clone, Debug, PartialEq)]
pub enum HelmDialog {
    /// Starts with this namespace.
    Install(String),
    Upgrade(Release),
    RollBack(Release),
    Uninstall(Release),
}

pub struct HelmReleases {
    conn: ClusterConn,
    namespaces: Vec<String>,
    releases: Vec<Release>,
    sheet: Sheet<Release>,
    /// Whether the first list is there, or has failed. It carries the history
    /// of every release and can take seconds.
    pub loaded: bool,
    pub error: Option<String>,
    /// The release whose details are open.
    pub selected: Option<Release>,
    /// The tab the user wants. Not every release has all of them.
    pub tab: HelmTab,
    /// Whether the user asked to see the values, which can hold passwords.
    pub values_shown: bool,
    pub dialog: Option<HelmDialog>,
}

pub enum HelmMessage {
    Namespaces(Vec<String>),
    Filter(String),
    /// Something about the columns.
    Grid(GridMessage),
    Listed(Result<Vec<Release>>),
    Open(Release),
    CloseDetails,
    SelectTab(HelmTab),
    ShowValues,
    /// Opens the install form.
    Install,
    Run(Release, ReleaseCommand),
    Copy(Release, ReleaseText),
    Jump(Jump),
    CloseDialog,
    /// A dialog has changed something in the cluster, and closes.
    Changed,
    /// Something that the window could not do.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum HelmRequest {
    Copy(String),
    Jump(Jump),
}

impl HelmReleases {
    pub fn new(conn: ClusterConn, namespaces: Vec<String>) -> Self {
        Self {
            conn,
            namespaces,
            releases: Vec::new(),
            sheet: Sheet::new(Grid::load(
                "helm:releases",
                Column::all(&helm_view::COLUMNS),
            )),
            loaded: false,
            error: None,
            selected: None,
            tab: HelmTab::default(),
            values_shown: false,
            dialog: None,
        }
    }

    pub fn conn(&self) -> &ClusterConn {
        &self.conn
    }

    /// Whether there is a helm CLI, which every change needs.
    pub fn has_helm(&self) -> bool {
        helm_cli::available()
    }

    /// The releases in the chosen namespaces, as the table has them.
    pub fn sheet(&self) -> &Sheet<Release> {
        &self.sheet
    }

    fn fill_sheet(&mut self) {
        let shown = visible_releases(&self.releases, &self.namespaces);
        let rows = shown.into_iter().map(|release| {
            let updated = helm::when(&release.updated).to_string();
            let cells = vec![
                Cell::dim(&release.namespace),
                Cell::text(&release.name),
                Cell::text(release.revision.to_string()),
                Cell::state(&release.status, helm::status_dot(&release.status)),
                Cell::text(helm_view::chart_text(release)),
                Cell::text(&release.app_version),
                Cell::dim(updated),
            ];
            (release.clone(), cells)
        });
        let rows = rows.collect();
        self.sheet.set_rows(rows);
    }

    pub fn is_selected(&self, release: &Release) -> bool {
        let selected = self.selected.as_ref();
        selected.is_some_and(|open| same_release(open, release))
    }

    /// What to show instead of rows, if there are none and nothing went wrong.
    pub fn empty_text(&self) -> Option<&'static str> {
        let is_empty = self.loaded && self.error.is_none() && self.sheet.is_empty();
        is_empty.then(|| match self.sheet.total() {
            0 => no_releases_text(&self.namespaces),
            _ => "No Helm releases match the filter",
        })
    }

    /// Lists the releases now and from time to time.
    fn follow(&self, cx: &mut Context<Self>) {
        let client = self.conn.client.clone();
        cx.start("releases", move |out| async move {
            while out.send(HelmMessage::Listed(helm::fetch_releases(&client).await)) {
                tokio::time::sleep(RELEASES_REFRESH).await;
            }
        });
    }

    fn listed(&mut self, releases: Vec<Release>) {
        if let Some(open) = &self.selected {
            let now = find_release(&releases, open);
            // Another revision has other values.
            if now.as_ref().map(revision_key) != Some(revision_key(open)) {
                self.values_shown = false;
            }
            self.selected = now;
        }
        self.releases = releases;
        self.error = None;
        self.fill_sheet();
    }

    fn select_tab(&mut self, tab: HelmTab) {
        if self.tab != tab {
            self.tab = tab;
            self.values_shown = false;
        }
    }

    fn run(&mut self, release: Release, command: ReleaseCommand) {
        self.dialog = Some(match command {
            ReleaseCommand::Upgrade => HelmDialog::Upgrade(release),
            ReleaseCommand::RollBack => HelmDialog::RollBack(release),
            ReleaseCommand::Uninstall => HelmDialog::Uninstall(release),
            // Opens a list, whose entries are messages of their own.
            ReleaseCommand::Copy => return,
        });
    }
}

impl Model for HelmReleases {
    type Message = HelmMessage;
    type Request = HelmRequest;

    fn start(&mut self, cx: &mut Context<Self>) {
        self.follow(cx);
    }

    fn update(&mut self, message: HelmMessage, cx: &mut Context<Self>) {
        use HelmMessage as M;
        match message {
            M::Namespaces(namespaces) => {
                self.namespaces = namespaces;
                self.fill_sheet();
            }
            M::Filter(text) => self.sheet.set_filter(text),
            M::Grid(message) => self.sheet.update(message, cx),
            M::Listed(result) => {
                self.loaded = true;
                match result {
                    Ok(releases) => self.listed(releases),
                    Err(e) => self.error = Some(format!("{e:#}")),
                }
            }
            M::Open(release) => {
                self.tab = HelmTab::Summary;
                self.values_shown = false;
                self.selected = Some(release);
            }
            M::CloseDetails => self.selected = None,
            M::SelectTab(tab) => self.select_tab(tab),
            M::ShowValues => self.values_shown = true,
            M::Install => {
                let namespace = install_namespace(&self.namespaces);
                self.dialog = Some(HelmDialog::Install(namespace));
            }
            M::Run(release, command) => self.run(release, command),
            M::Copy(release, what) => cx.request(HelmRequest::Copy(what.of(&release))),
            M::Jump(jump) => cx.request(HelmRequest::Jump(jump)),
            M::CloseDialog => self.dialog = None,
            M::Changed => {
                self.dialog = None;
                self.follow(cx);
            }
            M::Failed(text) => self.error = Some(text),
        }
    }
}

// ------------------------------------------------------------- details ---

/// `None` while it is loading.
pub type Loaded<T> = Option<Result<T, String>>;

/// What the tabs of a release show. It is for one revision: another one needs
/// another of these, see [`revision_key`].
pub struct ReleaseDetails {
    conn: ClusterConn,
    pub release: Release,
    pub resources: Loaded<Vec<ReleaseResource>>,
    pub values: Loaded<String>,
    /// Oldest first.
    history: Loaded<Vec<HistoryEntry>>,
    notes: String,
}

pub enum DetailsMessage {
    Resources(Result<Vec<ReleaseResource>>),
    Values(Result<String>),
    History(Result<Vec<HistoryEntry>>),
    Notes(String),
}

/// One entry of the history.
#[derive(Clone, Debug, PartialEq)]
pub struct Revision {
    pub entry: HistoryEntry,
    /// Whether the release is at this one.
    pub current: bool,
}

impl Revision {
    pub fn title(&self) -> String {
        format!("Revision {}", self.entry.revision)
    }
}

impl ReleaseDetails {
    pub fn new(conn: ClusterConn, release: Release) -> Self {
        Self {
            conn,
            release,
            resources: None,
            values: None,
            history: None,
            notes: String::new(),
        }
    }

    pub fn conn(&self) -> &ClusterConn {
        &self.conn
    }

    pub fn notes(&self) -> &str {
        notes_text(&self.notes)
    }

    /// The tabs with their labels, and which one to show if the user wants
    /// `wanted`.
    pub fn tabs(&self, wanted: HelmTab) -> (Vec<(HelmTab, &'static str)>, HelmTab) {
        let tabs = release_tabs(helm_cli::available(), self.notes());
        let shown = shown_tab(&tabs, wanted);
        (tabs, shown)
    }

    /// The history, newest first.
    pub fn revisions(&self) -> Loaded<Vec<Revision>> {
        let entries = match self.history.as_ref()? {
            Ok(entries) => entries,
            Err(e) => return Some(Err(e.clone())),
        };
        let current = helm_view::current_revision(entries);
        let newest_first = entries.iter().rev().map(|entry| Revision {
            entry: entry.clone(),
            current: Some(entry.revision) == current,
        });
        Some(Ok(newest_first.collect()))
    }
}

/// What went wrong, as text to show.
fn readable<T>(result: Result<T>) -> Result<T, String> {
    result.map_err(|e| format!("{e:#}"))
}

impl Model for ReleaseDetails {
    type Message = DetailsMessage;
    type Request = ();

    /// Each on its own, so that a slow one does not hold up the others.
    fn start(&mut self, cx: &mut Context<Self>) {
        let (client, release) = (self.conn.client.clone(), self.release.clone());
        cx.start("resources", move |out| async move {
            let resources = release_resources(&client, &release).await;
            out.send(DetailsMessage::Resources(resources));
        });
        if !helm_cli::available() {
            return;
        }
        let of_release = || {
            let release = &self.release;
            let (name, namespace) = (release.name.clone(), release.storage_namespace.clone());
            (self.conn.connected_context(), name, namespace)
        };
        let (context, name, namespace) = of_release();
        cx.start("values", move |out| async move {
            let values = user_values(&context, &name, &namespace).await;
            out.send(DetailsMessage::Values(values));
        });
        let (context, name, namespace) = of_release();
        cx.start("history", move |out| async move {
            let history = helm_cli::history(&context, &name, &namespace).await;
            out.send(DetailsMessage::History(history));
        });
        let (context, name, namespace) = of_release();
        cx.start("notes", move |out| async move {
            let notes = helm_cli::release_notes(&context, &name, &namespace).await;
            out.send(DetailsMessage::Notes(notes.unwrap_or_default()));
        });
    }

    fn update(&mut self, message: DetailsMessage, _: &mut Context<Self>) {
        match message {
            DetailsMessage::Resources(result) => self.resources = Some(readable(result)),
            DetailsMessage::Values(result) => self.values = Some(readable(result)),
            DetailsMessage::History(result) => self.history = Some(readable(result)),
            DetailsMessage::Notes(notes) => self.notes = notes,
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::*;
    use crate::test_support::{conn, release};

    fn send<T: Model>(model: &mut T, message: T::Message) -> Context<T> {
        let mut cx = Context::default();
        model.update(message, &mut cx);
        model.settle();
        cx
    }

    fn page(releases: Vec<Release>) -> HelmReleases {
        let mut page = HelmReleases::new(conn(), Vec::new());
        send(&mut page, HelmMessage::Listed(Ok(releases)));
        page
    }

    #[test]
    fn a_list_that_fails_keeps_the_earlier_releases() {
        let mut page = HelmReleases::new(conn(), Vec::new());
        assert!(!page.loaded && page.empty_text().is_none());
        send(&mut page, HelmMessage::Listed(Err(anyhow!("timeout"))));
        assert!(page.loaded && page.empty_text().is_none());
        assert_eq!(page.error.as_deref(), Some("timeout"));

        send(
            &mut page,
            HelmMessage::Listed(Ok(vec![release("shop", "web")])),
        );
        assert_eq!(page.error, None);
        send(&mut page, HelmMessage::Listed(Err(anyhow!("timeout"))));
        assert_eq!(page.sheet().len(), 1);
    }

    #[test]
    fn the_page_shows_the_chosen_namespaces() {
        let mut page = page(vec![release("shop", "web"), release("blog", "web")]);
        assert_eq!(page.sheet().len(), 2);
        send(&mut page, HelmMessage::Namespaces(vec!["blog".into()]));
        assert_eq!(page.sheet().row(0).unwrap().0, &release("blog", "web"));
        send(&mut page, HelmMessage::Filter("shop".into()));
        assert_eq!(page.empty_text(), Some("No Helm releases match the filter"));
        send(&mut page, HelmMessage::Filter(String::new()));
        send(&mut page, HelmMessage::Namespaces(vec!["empty".into()]));
        assert_eq!(
            page.empty_text(),
            Some("No Helm releases in this namespace")
        );
        send(&mut page, HelmMessage::Install);
        assert_eq!(page.dialog, Some(HelmDialog::Install("empty".into())));
    }

    #[test]
    fn the_details_follow_their_release() {
        let web = release("shop", "web");
        let mut page = page(vec![web.clone()]);
        send(&mut page, HelmMessage::Open(web.clone()));
        send(&mut page, HelmMessage::SelectTab(HelmTab::Values));
        send(&mut page, HelmMessage::ShowValues);
        send(&mut page, HelmMessage::Listed(Ok(vec![web.clone()])));
        assert!(page.is_selected(&web) && page.values_shown);

        // The values of a new revision are not shown before the user asks.
        let mut upgraded = web.clone();
        upgraded.revision = 2;
        send(&mut page, HelmMessage::Listed(Ok(vec![upgraded.clone()])));
        assert_eq!(page.selected, Some(upgraded));
        assert_eq!(page.tab, HelmTab::Values);
        assert!(!page.values_shown);

        send(&mut page, HelmMessage::Listed(Ok(Vec::new())));
        assert_eq!(page.selected, None);
    }

    #[test]
    fn leaving_the_values_hides_them_again() {
        let web = release("shop", "web");
        let mut page = page(vec![web.clone()]);
        send(&mut page, HelmMessage::Open(web.clone()));
        send(&mut page, HelmMessage::SelectTab(HelmTab::Values));
        send(&mut page, HelmMessage::ShowValues);
        send(&mut page, HelmMessage::SelectTab(HelmTab::Values));
        assert!(page.values_shown);
        send(&mut page, HelmMessage::SelectTab(HelmTab::History));
        assert!(!page.values_shown);

        send(&mut page, HelmMessage::ShowValues);
        send(&mut page, HelmMessage::Open(web));
        assert!(!page.values_shown);
        assert_eq!(page.tab, HelmTab::Summary);
    }

    #[test]
    fn a_change_closes_its_dialog_and_lists_the_releases_again() {
        let web = release("shop", "web");
        let mut page = page(vec![web.clone()]);
        for (command, dialog) in [
            (
                ReleaseCommand::Upgrade,
                Some(HelmDialog::Upgrade(web.clone())),
            ),
            (
                ReleaseCommand::RollBack,
                Some(HelmDialog::RollBack(web.clone())),
            ),
            (
                ReleaseCommand::Uninstall,
                Some(HelmDialog::Uninstall(web.clone())),
            ),
            (ReleaseCommand::Copy, None),
        ] {
            send(&mut page, HelmMessage::CloseDialog);
            let cx = send(&mut page, HelmMessage::Run(web.clone(), command));
            assert_eq!((&page.dialog, cx.changes()), (&dialog, 0));
        }
        send(
            &mut page,
            HelmMessage::Run(web.clone(), ReleaseCommand::Uninstall),
        );
        let cx = send(&mut page, HelmMessage::Changed);
        assert_eq!(cx.started(), ["releases"]);
        assert_eq!(page.dialog, None);
    }

    #[test]
    fn a_text_of_a_release_goes_to_the_clipboard() {
        let web = release("shop", "web");
        let mut page = page(vec![web.clone()]);
        let mut cx = send(&mut page, HelmMessage::Copy(web, ReleaseText::Name));
        assert_eq!(cx.take_requests(), [HelmRequest::Copy("web".into())]);
        send(&mut page, HelmMessage::Failed("Could not copy".into()));
        assert_eq!(page.error.as_deref(), Some("Could not copy"));
    }

    #[test]
    fn each_tab_loads_on_its_own() {
        let mut details = ReleaseDetails::new(conn(), release("shop", "web"));
        let mut cx = Context::default();
        details.start(&mut cx);
        assert_eq!(cx.started(), ["resources", "values", "history", "notes"]);

        let labels = |details: &ReleaseDetails| -> Vec<_> {
            let (tabs, _) = details.tabs(HelmTab::Notes);
            tabs.into_iter().map(|(_, label)| label).collect()
        };
        assert_eq!(labels(&details), ["Summary", "Values", "History"]);
        assert_eq!(details.tabs(HelmTab::Notes).1, HelmTab::Summary);
        send(
            &mut details,
            DetailsMessage::Notes("NOTES:\nOpen it".into()),
        );
        assert_eq!(labels(&details)[3..], ["Notes"]);
        assert_eq!(details.tabs(HelmTab::Notes).1, HelmTab::Notes);
        assert_eq!(details.notes(), "Open it");

        send(&mut details, DetailsMessage::Values(Err(anyhow!("denied"))));
        assert_eq!(details.values, Some(Err("denied".into())));
        assert_eq!(details.resources, None);
    }

    #[test]
    fn the_history_starts_with_the_current_revision() {
        let mut details = ReleaseDetails::new(conn(), release("shop", "web"));
        assert_eq!(details.revisions(), None);
        let history = helm_cli::parse_history(
            r#"[{"revision":1,"updated":"","status":"superseded","chart":"web-1"},
                {"revision":2,"updated":"","status":"deployed","chart":"web-2"}]"#,
        );
        send(&mut details, DetailsMessage::History(history));
        let revisions = details.revisions().unwrap().unwrap();
        let shown: Vec<_> = revisions.iter().map(|r| (r.title(), r.current)).collect();
        assert_eq!(
            shown,
            [("Revision 2".into(), true), ("Revision 1".into(), false)]
        );
    }
}
