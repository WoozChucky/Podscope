//! The dialogs that install, upgrade, roll back and uninstall a Helm release,
//! and the one for the chart repositories.
//!
//! Each is a model of its own, which is made when the dialog opens. The page
//! behind them is [`crate::helm_releases`].

use anyhow::Result;
use podscope_integrations::helm::Release;
use podscope_integrations::helm_cli::{self, ChartVersion, HistoryEntry, Repo};

use crate::blocked;
use crate::helm_view::{self, chart_defaults, user_values, ChartRequest};
use crate::k8s::ClusterConn;
use crate::model::{Context, Model};
use crate::notice::outcome;
use crate::rows;

/// What a dialog asks of the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FormRequest {
    Close,
    /// The cluster was changed, and the dialog has nothing left to say.
    Done,
}

// ------------------------------------------------------- repositories ---

/// The chart repositories of helm, which are the same for all clusters.
#[derive(Default)]
pub struct Repositories {
    pub repos: Vec<Repo>,
    /// The repository to add.
    pub name: String,
    pub url: String,
    pub busy: bool,
    pub error: Option<String>,
}

pub enum ReposMessage {
    Listed(Vec<Repo>),
    TypeName(String),
    TypeUrl(String),
    Add,
    Added(Result<()>),
    Remove(String),
    UpdateIndexes,
    Changed(Result<()>),
}

/// Asks to load the charts again, because the repositories are others now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReposChanged;

impl Repositories {
    fn list(&self, cx: &mut Context<Self>) {
        cx.start("repositories", |out| async move {
            if let Ok(repos) = helm_cli::repo_list().await {
                out.send(ReposMessage::Listed(repos));
            }
        });
    }

    fn begin(&mut self) {
        self.busy = true;
        self.error = None;
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        match helm_view::check_new_repo(&self.name, &self.url) {
            Ok((name, url)) => {
                self.begin();
                cx.start("change", move |out| async move {
                    let added = helm_cli::repo_add(&name, &url).await;
                    out.send(ReposMessage::Added(added));
                });
            }
            Err(problem) => self.error = Some(problem),
        }
    }

    fn changed(&mut self, result: Result<()>, cx: &mut Context<Self>) {
        self.busy = false;
        match result {
            Ok(()) => {
                self.list(cx);
                cx.request(ReposChanged);
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }
}

impl Model for Repositories {
    type Message = ReposMessage;
    type Request = ReposChanged;

    fn start(&mut self, cx: &mut Context<Self>) {
        self.list(cx);
    }

    fn update(&mut self, message: ReposMessage, cx: &mut Context<Self>) {
        use ReposMessage as M;
        match message {
            M::Listed(repos) => self.repos = repos,
            M::TypeName(name) => self.name = name,
            M::TypeUrl(url) => self.url = url,
            M::Add => self.add(cx),
            M::Added(result) => {
                if result.is_ok() {
                    self.name.clear();
                    self.url.clear();
                }
                self.changed(result, cx);
            }
            M::Remove(name) => {
                self.begin();
                cx.start("change", move |out| async move {
                    out.send(M::Changed(helm_cli::repo_remove(&name).await));
                });
            }
            M::UpdateIndexes => {
                self.begin();
                cx.start("change", |out| async move {
                    out.send(M::Changed(helm_cli::repo_update().await));
                });
            }
            M::Changed(result) => self.changed(result, cx),
        }
    }
}

// ------------------------------------------------ install and upgrade ---

/// The form to install a chart or to upgrade a release.
pub struct ChartForm {
    conn: ClusterConn,
    /// The release to upgrade. `None` to install a new one.
    release: Option<Release>,
    /// What is filled in.
    pub request: ChartRequest,
    repos: Vec<Repo>,
    /// All charts of all repositories in all versions.
    charts: Vec<ChartVersion>,
    /// Whether the next charts are the first ones, for which nothing was
    /// chosen yet.
    first_charts: bool,
    /// Those to choose from. Empty if they are not known.
    pub namespaces: Vec<String>,
    /// The text replaces the values of a release, so that upgrading has to wait
    /// until it starts out with them.
    values_known: bool,
    pub busy: bool,
    /// Whether helm changes the cluster now. The outcome is shown here, so the
    /// dialog stays open.
    pub applying: bool,
    pub error: Option<String>,
    pub preview: Option<String>,
    /// Whether the dialog for the repositories is open above this one.
    pub managing_repos: bool,
}

pub enum ChartMessage {
    Repos(Vec<Repo>),
    Charts(Vec<ChartVersion>),
    Namespaces(Vec<String>),
    /// The values that the release has now.
    CurrentValues(Result<String>),
    PickRepo(String),
    PickChart(String),
    PickVersion(String),
    TypeRelease(String),
    PickNamespace(String),
    TypeValues(String),
    LoadChartValues,
    ChartValues(Result<String>),
    Wait(bool),
    RollBackOnFailure(bool),
    /// Shows the dry run, or hides it.
    Preview,
    Previewed(Result<String>),
    Apply,
    Applied(Result<String>),
    ManageRepos(bool),
    ReposChanged,
    Close,
}

impl ChartForm {
    /// Why the change itself cannot be made, if so. A preview still works.
    pub fn blocked(&self) -> Option<String> {
        blocked::change(&self.conn).map(|blocked| blocked.reason())
    }

    pub fn install(conn: ClusterConn, namespace: String) -> Self {
        Self::new(conn, None, String::new(), namespace)
    }

    pub fn upgrade(conn: ClusterConn, release: Release) -> Self {
        let (name, namespace) = (release.name.clone(), release.namespace.clone());
        Self::new(conn, Some(release), name, namespace)
    }

    fn new(conn: ClusterConn, release: Option<Release>, name: String, namespace: String) -> Self {
        Self {
            conn,
            values_known: release.is_none(),
            release,
            request: ChartRequest {
                release: name,
                namespace,
                repo: String::new(),
                chart: String::new(),
                version: String::new(),
                values: String::new(),
                wait: false,
                rollback_on_failure: false,
            },
            repos: Vec::new(),
            charts: Vec::new(),
            first_charts: true,
            namespaces: Vec::new(),
            busy: false,
            applying: false,
            error: None,
            preview: None,
            managing_repos: false,
        }
    }

    pub fn is_upgrade(&self) -> bool {
        self.release.is_some()
    }

    pub fn title(&self) -> String {
        match &self.release {
            Some(release) => helm_view::upgrade_title(&release.name),
            None => helm_view::install_title(&self.request.repo, &self.request.chart),
        }
    }

    /// What is certain, above the fields.
    pub fn facts(&self) -> Vec<(&'static str, String)> {
        let mut facts = vec![("Cluster", self.conn.context.name.clone())];
        if let Some(release) = &self.release {
            facts.push(("Namespace", release.namespace.clone()));
            facts.push(("Current chart", helm_view::chart_text(release)));
        }
        facts
    }

    pub fn repo_names(&self) -> Vec<String> {
        self.repos.iter().map(|repo| repo.name.clone()).collect()
    }

    /// The charts of the chosen repository.
    pub fn chart_names(&self) -> Vec<String> {
        helm_view::chart_names(&self.charts, &self.request.repo)
    }

    /// The versions of the chosen chart, newest first.
    pub fn versions(&self) -> Vec<String> {
        helm_view::chart_versions(&self.charts, &self.request.repo, &self.request.chart)
    }

    /// Whether to say that a repository is needed first.
    pub fn needs_repo(&self) -> bool {
        !self.is_upgrade() && self.repos.is_empty()
    }

    pub fn can_edit_values(&self) -> bool {
        !self.busy && self.values_known
    }

    pub fn can_load_chart_values(&self) -> bool {
        !self.busy && !self.request.chart.is_empty()
    }

    /// What an empty text for the values says.
    pub fn values_placeholder(&self) -> &'static str {
        match self.is_upgrade() {
            true => "User-supplied values as YAML…",
            false => "Chart values as YAML (merged over the chart defaults)…",
        }
    }

    pub fn values_hint(&self) -> &'static str {
        match self.is_upgrade() {
            true => "Replaces the release's user-supplied values.",
            false => "These override the chart's default values.",
        }
    }

    pub fn can_apply(&self) -> bool {
        let request = &self.request;
        match self.is_upgrade() {
            true => helm_view::can_upgrade(
                self.busy,
                self.values_known,
                &request.chart,
                &request.version,
            ),
            false => helm_view::can_install(self.busy, &request.release, &request.chart),
        }
    }

    pub fn apply_label(&self) -> &'static str {
        match (self.is_upgrade(), self.busy) {
            (true, false) => "Upgrade",
            (true, true) => "Upgrading…",
            (false, false) => "Install",
            (false, true) => "Installing…",
        }
    }

    pub fn can_preview(&self) -> bool {
        match self.is_upgrade() {
            true => {
                let is_shown = self.preview.is_some();
                helm_view::can_preview_upgrade(self.busy, is_shown, self.can_apply())
            }
            false => !self.busy,
        }
    }

    pub fn preview_label(&self) -> &'static str {
        helm_view::preview_label(self.preview.is_some())
    }

    /// Loads the repositories and what is in them.
    fn load_charts(&self, cx: &mut Context<Self>) {
        cx.start("charts", |out| async move {
            // No repositories yet is not an error: the form offers to add one.
            if let Ok(repos) = helm_cli::repo_list().await {
                out.send(ChartMessage::Repos(repos));
            }
            if let Ok(charts) = helm_cli::search_charts("").await {
                out.send(ChartMessage::Charts(charts));
            }
        });
    }

    fn load_namespaces(&self, cx: &mut Context<Self>) {
        let client = self.conn.client.clone();
        cx.start("namespaces", move |out| async move {
            if let Ok(names) = rows::list_namespaces(&client).await {
                out.send(ChartMessage::Namespaces(names));
            }
        });
    }

    fn load_current_values(&self, release: &Release, cx: &mut Context<Self>) {
        let context = self.conn.connected_context();
        let (name, namespace) = (release.name.clone(), release.namespace.clone());
        cx.start("current values", move |out| async move {
            let values = user_values(&context, &name, &namespace).await;
            out.send(ChartMessage::CurrentValues(values));
        });
    }

    fn repos_loaded(&mut self, repos: Vec<Repo>) {
        if self.request.repo.is_empty() && !self.is_upgrade() {
            let first = repos.first().map(|repo| repo.name.clone());
            self.request.repo = first.unwrap_or_default();
        }
        self.repos = repos;
    }

    fn charts_loaded(&mut self, charts: Vec<ChartVersion>) {
        let is_first = std::mem::take(&mut self.first_charts);
        let request = &self.request;
        let choice = match &self.release {
            Some(release) if is_first => {
                let (chart, version) = (&release.chart, &release.chart_version);
                Some(helm_view::current_chart(&charts, chart, version))
            }
            Some(_) => None,
            None if is_first => {
                let (chart, version) = helm_view::first_chart(&charts, &request.repo);
                Some((request.repo.clone(), chart, version))
            }
            // Keep the selection valid.
            None => helm_view::replaced_selection(&charts, &request.repo, &request.chart),
        };
        self.charts = charts;
        if let Some((repo, chart, version)) = choice {
            self.request.repo = repo;
            self.request.chart = chart;
            self.request.version = version;
        }
    }

    fn pick_repo(&mut self, repo: String) {
        let (chart, version) = match &self.release {
            // Stay with the chart of the release if this repository has it.
            Some(release) => {
                let (chart, version) = (&release.chart, &release.chart_version);
                helm_view::current_chart_in(&self.charts, &repo, chart, version)
            }
            None => helm_view::first_chart(&self.charts, &repo),
        };
        self.request.repo = repo;
        self.request.chart = chart;
        self.request.version = version;
    }

    fn pick_chart(&mut self, chart: String) {
        let version = helm_view::newest_version(&self.charts, &self.request.repo, &chart);
        self.request.version = version;
        self.request.chart = chart;
    }

    fn current_values(&mut self, result: Result<String>) {
        // The user has taken those of the chart in the meantime.
        if self.values_known {
            return;
        }
        match result {
            Ok(values) => {
                self.request.values = values;
                self.values_known = true;
            }
            Err(e) => self.error = Some(helm_view::values_unreadable(&e)),
        }
    }

    fn load_chart_values(&mut self, cx: &mut Context<Self>) {
        let ChartRequest {
            repo,
            chart,
            version,
            ..
        } = self.request.clone();
        if repo.is_empty() || chart.is_empty() {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.start("chart values", move |out| async move {
            let values = chart_defaults(&repo, &chart, &version).await;
            out.send(ChartMessage::ChartValues(values));
        });
    }

    fn chart_values(&mut self, result: Result<String>) {
        self.busy = false;
        match result {
            Ok(values) => {
                self.request.values = values;
                self.values_known = true;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    /// Runs helm. A dry run only tells what would happen.
    fn submit(&mut self, dry_run: bool, cx: &mut Context<Self>) {
        let is_upgrade = self.is_upgrade();
        let request = self.request.clone();
        let checked = match is_upgrade {
            true => request.check_upgrade(),
            false => request.check_install(),
        };
        let request = match checked {
            Ok(request) => request,
            Err(problem) => {
                self.error = Some(problem);
                return;
            }
        };
        self.busy = true;
        self.applying = !dry_run;
        self.error = None;
        self.preview = None;
        let context = self.conn.connected_context();
        let done = match is_upgrade {
            true => helm_view::upgraded_text(&request.release),
            false => helm_view::installed_text(&request.release),
        };
        let work = async move {
            match is_upgrade {
                true => request.upgrade(&context, dry_run).await,
                false => request.install(&context, dry_run).await,
            }
        };
        if dry_run {
            cx.start("preview", move |out| async move {
                out.send(ChartMessage::Previewed(work.await));
            });
        } else {
            let describe = move |result: &Result<String>| outcome(result, |_| done);
            let cluster = &self.conn.context.name;
            cx.finish(cluster, work, describe, ChartMessage::Applied);
        }
    }
}

impl Model for ChartForm {
    type Message = ChartMessage;
    type Request = FormRequest;

    fn start(&mut self, cx: &mut Context<Self>) {
        self.load_charts(cx);
        match &self.release {
            Some(release) => self.load_current_values(release, cx),
            None => self.load_namespaces(cx),
        }
    }

    fn update(&mut self, message: ChartMessage, cx: &mut Context<Self>) {
        use ChartMessage as M;
        match message {
            M::Repos(repos) => self.repos_loaded(repos),
            M::Charts(charts) => self.charts_loaded(charts),
            M::Namespaces(names) => self.namespaces = names,
            M::CurrentValues(result) => self.current_values(result),
            M::PickRepo(repo) => self.pick_repo(repo),
            M::PickChart(chart) => self.pick_chart(chart),
            M::PickVersion(version) => self.request.version = version,
            M::TypeRelease(name) => self.request.release = name,
            M::PickNamespace(name) => self.request.namespace = name,
            M::TypeValues(values) => self.request.values = values,
            M::LoadChartValues => self.load_chart_values(cx),
            M::ChartValues(result) => self.chart_values(result),
            M::Wait(on) => self.request.wait = on,
            M::RollBackOnFailure(on) => self.request.rollback_on_failure = on,
            // Hiding it needs no other run.
            M::Preview if self.preview.is_some() && !self.busy => self.preview = None,
            M::Preview => self.submit(true, cx),
            M::Previewed(result) => {
                self.busy = false;
                match result {
                    Ok(text) => self.preview = Some(text),
                    Err(e) => self.error = Some(format!("{e:#}")),
                }
            }
            M::Apply => self.submit(false, cx),
            M::Applied(result) => {
                self.busy = false;
                self.applying = false;
                match result {
                    Ok(_) => cx.request(FormRequest::Done),
                    Err(e) => self.error = Some(format!("{e:#}")),
                }
            }
            M::ManageRepos(open) => self.managing_repos = open,
            M::ReposChanged => {
                self.first_charts = false;
                self.load_charts(cx);
            }
            M::Close if self.applying => {}
            M::Close => cx.request(FormRequest::Close),
        }
    }
}

// ----------------------------------------------------------- rollback ---

/// The form to return a release to an earlier revision.
pub struct RollbackForm {
    conn: ClusterConn,
    release: Release,
    /// Oldest first. `None` while it is loading.
    history: Option<Vec<HistoryEntry>>,
    /// The number of the chosen revision, or nothing.
    pub revision: String,
    pub wait: bool,
    pub busy: bool,
    pub error: Option<String>,
}

pub enum RollbackMessage {
    History(Result<Vec<HistoryEntry>>),
    Pick(String),
    Wait(bool),
    Apply,
    Applied(Result<()>),
    Close,
}

impl RollbackForm {
    /// Why the change itself cannot be made, if so. A preview still works.
    pub fn blocked(&self) -> Option<String> {
        blocked::change(&self.conn).map(|blocked| blocked.reason())
    }

    pub fn new(conn: ClusterConn, release: Release) -> Self {
        Self {
            conn,
            release,
            history: None,
            revision: String::new(),
            wait: false,
            busy: false,
            error: None,
        }
    }

    pub fn title(&self) -> String {
        helm_view::rollback_title(&self.release.name)
    }

    /// What is certain, above the fields.
    pub fn facts(&self) -> [(&'static str, String); 2] {
        [
            ("Cluster", self.conn.context.name.clone()),
            ("Namespace", self.release.namespace.clone()),
        ]
    }

    pub fn is_loading(&self) -> bool {
        self.history.is_none() && self.error.is_none()
    }

    /// The revisions to choose from with their labels, newest first. `None` if
    /// they are not known.
    pub fn revisions(&self) -> Option<Vec<(String, String)>> {
        let history = self.history.as_deref()?;
        let current = helm_view::current_revision(history);
        let newest_first = history.iter().rev().map(|entry| {
            let label = helm_view::revision_label(entry, current);
            (entry.revision.to_string(), label)
        });
        Some(newest_first.collect())
    }

    pub fn can_apply(&self) -> bool {
        !self.busy && !self.revision.is_empty()
    }

    pub fn apply_label(&self) -> &'static str {
        match self.busy {
            true => "Rolling back…",
            false => "Rollback",
        }
    }

    fn load_history(&self, cx: &mut Context<Self>) {
        let context = self.conn.connected_context();
        let (name, namespace) = (self.release.name.clone(), self.release.namespace.clone());
        cx.start("history", move |out| async move {
            let history = helm_cli::history(&context, &name, &namespace).await;
            out.send(RollbackMessage::History(history));
        });
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        let revision = match helm_view::check_revision(&self.revision) {
            Ok(revision) => revision,
            Err(problem) => {
                self.error = Some(problem);
                return;
            }
        };
        self.busy = true;
        self.error = None;
        let (context, wait) = (self.conn.connected_context(), self.wait);
        let (name, namespace) = (self.release.name.clone(), self.release.namespace.clone());
        let done = helm_view::rolled_back_text(&name, revision);
        cx.finish(
            &self.conn.context.name,
            async move { helm_cli::rollback(&context, &name, &namespace, revision, wait).await },
            move |result| outcome(result, |()| done),
            RollbackMessage::Applied,
        );
    }
}

impl Model for RollbackForm {
    type Message = RollbackMessage;
    type Request = FormRequest;

    fn start(&mut self, cx: &mut Context<Self>) {
        self.load_history(cx);
    }

    fn update(&mut self, message: RollbackMessage, cx: &mut Context<Self>) {
        use RollbackMessage as M;
        match message {
            M::History(Ok(history)) => {
                if let Some(previous) = helm_view::previous_revision(&history) {
                    if self.revision.is_empty() {
                        self.revision = previous.to_string();
                    }
                }
                self.history = Some(history);
            }
            M::History(Err(e)) => self.error = Some(format!("{e:#}")),
            M::Pick(revision) => self.revision = revision,
            M::Wait(on) => self.wait = on,
            M::Apply => self.apply(cx),
            M::Applied(result) => {
                self.busy = false;
                match result {
                    Ok(()) => cx.request(FormRequest::Done),
                    Err(e) => {
                        self.error = Some(format!("{e:#}"));
                        // So that a rollback that is half done can be seen.
                        self.load_history(cx);
                    }
                }
            }
            M::Close if self.busy => {}
            M::Close => cx.request(FormRequest::Close),
        }
    }
}

// ---------------------------------------------------------- uninstall ---

/// Asks before a release is uninstalled.
pub struct UninstallForm {
    conn: ClusterConn,
    release: Release,
    pub busy: bool,
    pub error: Option<String>,
}

pub enum UninstallMessage {
    Apply,
    Applied(Result<()>),
    Close,
}

impl UninstallForm {
    /// Why the change itself cannot be made, if so. A preview still works.
    pub fn blocked(&self) -> Option<String> {
        blocked::change(&self.conn).map(|blocked| blocked.reason())
    }

    pub fn new(conn: ClusterConn, release: Release) -> Self {
        Self {
            conn,
            release,
            busy: false,
            error: None,
        }
    }

    /// The release, its namespace and the cluster, which go between the parts
    /// of [`helm_view::UNINSTALL_QUESTION`].
    pub fn subject(&self) -> [&str; 3] {
        let Release {
            name, namespace, ..
        } = &self.release;
        [name, namespace, &self.conn.context.name]
    }

    pub fn apply_label(&self) -> &'static str {
        match self.busy {
            true => "Uninstalling…",
            false => "Uninstall",
        }
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        let context = self.conn.connected_context();
        let (name, namespace) = (self.release.name.clone(), self.release.namespace.clone());
        let done = helm_view::uninstalled_text(&name);
        cx.finish(
            &self.conn.context.name,
            async move { helm_cli::uninstall(&context, &name, &namespace).await },
            move |result| outcome(result, |()| done),
            UninstallMessage::Applied,
        );
    }
}

impl Model for UninstallForm {
    type Message = UninstallMessage;
    type Request = FormRequest;

    fn start(&mut self, _: &mut Context<Self>) {}

    fn update(&mut self, message: UninstallMessage, cx: &mut Context<Self>) {
        use UninstallMessage as M;
        match message {
            M::Apply => self.apply(cx),
            M::Applied(result) => {
                self.busy = false;
                match result {
                    Ok(()) => cx.request(FormRequest::Done),
                    Err(e) => self.error = Some(format!("{e:#}")),
                }
            }
            M::Close if self.busy => {}
            M::Close => cx.request(FormRequest::Close),
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::ChartMessage as C;
    use super::*;
    use crate::test_support::{conn, release};

    fn send<T: Model>(model: &mut T, message: T::Message) -> Context<T> {
        let mut cx = Context::default();
        model.update(message, &mut cx);
        cx
    }

    fn started<T: Model>(model: &mut T) -> Vec<&'static str> {
        let mut cx = Context::default();
        model.start(&mut cx);
        cx.started()
    }

    fn repos(names: &[&str]) -> Vec<Repo> {
        let repo = |name: &&str| Repo {
            name: name.to_string(),
            url: format!("https://{name}.example.com"),
        };
        names.iter().map(repo).collect()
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

    fn chosen(form: &ChartForm) -> String {
        let ChartRequest {
            repo,
            chart,
            version,
            ..
        } = &form.request;
        format!("{repo}/{chart} {version}")
    }

    fn install() -> ChartForm {
        let mut form = ChartForm::install(conn(), "shop".into());
        send(&mut form, C::Repos(repos(&["a", "b"])));
        send(&mut form, C::Charts(charts()));
        form
    }

    fn upgrade() -> ChartForm {
        let mut form = ChartForm::upgrade(conn(), release("shop", "web"));
        send(&mut form, C::Repos(repos(&["a", "b"])));
        send(&mut form, C::Charts(charts()));
        form
    }

    #[test]
    fn an_install_starts_with_the_first_chart() {
        let mut form = ChartForm::install(conn(), "shop".into());
        assert_eq!(started(&mut form), ["charts", "namespaces"]);
        assert!(form.needs_repo());
        assert_eq!(form.title(), "Helm Install");
        assert_eq!(form.facts(), [("Cluster", "dev".into())]);

        let mut form = install();
        assert!(!form.needs_repo());
        assert_eq!(form.request.namespace, "shop");
        assert_eq!(chosen(&form), "a/other 9.0.0");
        assert_eq!(form.title(), "Helm Install: a/other");
        send(&mut form, C::PickChart("web".into()));
        assert_eq!(chosen(&form), "a/web 2.0.0");
        send(&mut form, C::PickRepo("b".into()));
        assert_eq!(chosen(&form), "b/web 2.0.0");
        assert_eq!(form.versions(), ["2.0.0", "1.0.0"]);
        send(&mut form, C::PickVersion("1.0.0".into()));
        assert_eq!(chosen(&form), "b/web 1.0.0");
    }

    #[test]
    fn a_repository_picked_early_is_the_one_whose_chart_is_offered() {
        let mut form = ChartForm::install(conn(), "shop".into());
        send(&mut form, C::Repos(repos(&["a", "b"])));
        send(&mut form, C::PickRepo("b".into()));
        send(&mut form, C::Charts(charts()));
        assert_eq!(chosen(&form), "b/web 2.0.0");
    }

    #[test]
    fn other_repositories_replace_a_choice_only_if_it_is_gone() {
        let mut form = install();
        send(&mut form, C::PickRepo("b".into()));
        let cx = send(&mut form, C::ReposChanged);
        assert_eq!(cx.started(), ["charts"]);
        send(&mut form, C::Charts(charts()));
        assert_eq!(chosen(&form), "b/web 2.0.0");

        send(&mut form, C::ReposChanged);
        send(&mut form, C::Repos(repos(&["a"])));
        let mut left = charts();
        left.truncate(2);
        send(&mut form, C::Charts(left));
        assert_eq!(chosen(&form), "a/other 9.0.0");

        // The first repository that is added has no charts.
        let mut form = ChartForm::install(conn(), "shop".into());
        send(&mut form, C::ReposChanged);
        send(&mut form, C::Repos(repos(&["empty", "a"])));
        send(&mut form, C::Charts(charts()));
        assert_eq!(chosen(&form), "a/other 9.0.0");
    }

    #[test]
    fn an_install_is_sent_when_it_has_a_name() {
        let mut form = install();
        assert!(!form.can_apply() && form.can_preview());
        // The preview says what is missing.
        let cx = send(&mut form, C::Preview);
        assert_eq!(cx.started(), [""; 0]);
        assert_eq!(form.error.as_deref(), Some("A release name is required."));

        send(&mut form, C::TypeRelease("shop".into()));
        assert!(form.can_apply());
        let cx = send(&mut form, C::Apply);
        assert_eq!((cx.changes(), cx.started().len()), (1, 0));
        assert!(form.applying && !form.can_apply() && form.error.is_none());
        assert_eq!(form.apply_label(), "Installing…");
        // The dialog has to stay to show the outcome.
        assert_eq!(send(&mut form, C::Close).take_requests(), []);

        send(&mut form, C::Applied(Err(anyhow!("no such chart"))));
        assert_eq!(form.error.as_deref(), Some("no such chart"));
        assert!(form.can_apply());
        send(&mut form, C::Apply);
        let mut cx = send(&mut form, C::Applied(Ok(String::new())));
        assert_eq!(cx.take_requests(), [FormRequest::Done]);
    }

    #[test]
    fn a_dry_run_changes_nothing_and_can_be_left() {
        let mut form = install();
        send(&mut form, C::TypeRelease("shop".into()));
        let cx = send(&mut form, C::Preview);
        assert_eq!((cx.changes(), cx.started()), (0, vec!["preview"]));
        assert!(form.busy && !form.can_preview());
        let mut cx = send(&mut form, C::Close);
        assert_eq!(cx.take_requests(), [FormRequest::Close]);

        send(&mut form, C::Previewed(Ok("kind: Service".into())));
        assert_eq!(form.preview.as_deref(), Some("kind: Service"));
        assert_eq!(form.preview_label(), "Hide preview");
        let cx = send(&mut form, C::Preview);
        assert!(cx.started().is_empty() && form.preview.is_none());
    }

    #[test]
    fn an_upgrade_starts_with_the_chart_and_values_of_the_release() {
        let mut form = ChartForm::upgrade(conn(), release("shop", "web"));
        assert_eq!(started(&mut form), ["charts", "current values"]);
        assert_eq!(form.title(), "Helm Upgrade: web");
        assert_eq!(form.facts()[2], ("Current chart", "web 1.0.0".into()));
        // Nothing is chosen that the user did not choose.
        send(&mut form, C::Repos(repos(&["a", "b"])));
        assert_eq!(chosen(&form), "/ ");
        assert!(!form.needs_repo());

        let mut form = upgrade();
        assert_eq!(chosen(&form), "b/web 1.0.0");
        assert!(!form.can_apply() && !form.can_preview() && !form.can_edit_values());
        send(&mut form, C::CurrentValues(Ok("replicas: 2\n".into())));
        assert_eq!(form.request.values, "replicas: 2\n");
        assert!(form.can_apply() && form.can_preview() && form.can_edit_values());

        send(&mut form, C::PickRepo("a".into()));
        assert_eq!(chosen(&form), "a/web ");
        assert!(!form.can_apply());
        send(&mut form, C::PickVersion("2.0.0".into()));
        let cx = send(&mut form, C::Apply);
        assert_eq!(cx.changes(), 1);
        assert_eq!(form.apply_label(), "Upgrading…");
    }

    #[test]
    fn an_upgrade_does_not_start_without_the_values() {
        let mut form = upgrade();
        send(&mut form, C::CurrentValues(Err(anyhow!("denied"))));
        assert!(!form.can_apply());
        assert!(form.error.as_deref().unwrap().contains("denied"));

        // Those of the chart are a choice too.
        let cx = send(&mut form, C::LoadChartValues);
        assert_eq!(cx.started(), ["chart values"]);
        assert!(form.busy && form.error.is_none());
        send(&mut form, C::ChartValues(Ok("replicas: 1\n".into())));
        assert!(form.can_apply());
        // Values that come late do not replace them.
        send(&mut form, C::CurrentValues(Ok("replicas: 2\n".into())));
        assert_eq!(form.request.values, "replicas: 1\n");
    }

    #[test]
    fn a_new_repository_is_listed_and_its_charts_are_loaded() {
        let mut dialog = Repositories::default();
        assert_eq!(started(&mut dialog), ["repositories"]);
        let cx = send(&mut dialog, ReposMessage::Add);
        assert!(cx.started().is_empty() && dialog.error.is_some());

        send(&mut dialog, ReposMessage::TypeName("a".into()));
        send(
            &mut dialog,
            ReposMessage::TypeUrl("https://a.example.com".into()),
        );
        let cx = send(&mut dialog, ReposMessage::Add);
        assert_eq!(cx.started(), ["change"]);
        assert!(dialog.busy && dialog.error.is_none());

        send(&mut dialog, ReposMessage::Added(Err(anyhow!("not found"))));
        assert_eq!(
            (dialog.name.as_str(), dialog.error.as_deref()),
            ("a", Some("not found"))
        );
        let mut cx = send(&mut dialog, ReposMessage::Added(Ok(())));
        assert_eq!(cx.started(), ["repositories"]);
        assert_eq!(cx.take_requests(), [ReposChanged]);
        assert!(dialog.name.is_empty() && dialog.url.is_empty() && !dialog.busy);
    }

    #[test]
    fn removing_a_repository_keeps_what_is_typed() {
        let mut dialog = Repositories::default();
        send(&mut dialog, ReposMessage::Listed(repos(&["a"])));
        send(&mut dialog, ReposMessage::TypeName("b".into()));
        for message in [
            ReposMessage::Remove("a".into()),
            ReposMessage::UpdateIndexes,
        ] {
            assert_eq!(send(&mut dialog, message).started(), ["change"]);
            let mut cx = send(&mut dialog, ReposMessage::Changed(Ok(())));
            assert_eq!(cx.take_requests(), [ReposChanged]);
        }
        assert_eq!(dialog.name, "b");
    }

    fn history() -> Vec<HistoryEntry> {
        helm_cli::parse_history(
            r#"[{"revision":1,"updated":"","status":"superseded","chart":"web-1"},
                {"revision":2,"updated":"","status":"deployed","chart":"web-2"}]"#,
        )
        .unwrap()
    }

    #[test]
    fn a_rollback_suggests_the_revision_before() {
        let mut form = RollbackForm::new(conn(), release("shop", "web"));
        assert_eq!(started(&mut form), ["history"]);
        assert!(form.is_loading() && !form.can_apply());
        send(&mut form, RollbackMessage::History(Ok(history())));
        assert_eq!((form.revision.as_str(), form.can_apply()), ("1", true));
        let revisions = form.revisions().unwrap();
        assert_eq!(revisions[0].0, "2");
        assert!(revisions[0].1.starts_with("Current: #2"));

        let cx = send(&mut form, RollbackMessage::Apply);
        assert_eq!((cx.changes(), form.apply_label()), (1, "Rolling back…"));
        assert_eq!(send(&mut form, RollbackMessage::Close).take_requests(), []);
        // What is left of it is read again.
        let failed = RollbackMessage::Applied(Err(anyhow!("timed out")));
        assert_eq!(send(&mut form, failed).started(), ["history"]);
        assert_eq!(form.error.as_deref(), Some("timed out"));

        send(&mut form, RollbackMessage::Pick("2".into()));
        send(&mut form, RollbackMessage::History(Ok(history())));
        assert_eq!(form.revision, "2");
        let mut cx = send(&mut form, RollbackMessage::Applied(Ok(())));
        assert_eq!(cx.take_requests(), [FormRequest::Done]);
    }

    #[test]
    fn a_rollback_without_a_history_says_why() {
        let mut form = RollbackForm::new(conn(), release("shop", "web"));
        send(&mut form, RollbackMessage::History(Err(anyhow!("denied"))));
        assert!(!form.is_loading() && form.revisions().is_none());
        assert_eq!(form.error.as_deref(), Some("denied"));
        assert!(!form.can_apply());
    }

    #[test]
    fn an_uninstall_runs_once_and_shows_why_it_failed() {
        let mut form = UninstallForm::new(conn(), release("shop", "web"));
        assert_eq!(form.subject(), ["web", "shop", "dev"]);
        assert_eq!(send(&mut form, UninstallMessage::Apply).changes(), 1);
        assert_eq!(send(&mut form, UninstallMessage::Close).take_requests(), []);
        send(&mut form, UninstallMessage::Applied(Err(anyhow!("denied"))));
        assert_eq!(form.error.as_deref(), Some("denied"));
        let mut cx = send(&mut form, UninstallMessage::Close);
        assert_eq!(cx.take_requests(), [FormRequest::Close]);
        let mut cx = send(&mut form, UninstallMessage::Applied(Ok(())));
        assert_eq!(cx.take_requests(), [FormRequest::Done]);
    }

    /// Goes through the real runner, with a helm that refuses every change.
    #[test]
    fn a_change_whose_dialog_is_gone_becomes_a_notice() {
        use futures::StreamExt;

        use crate::model::{handle, Runner};

        let mut notices = crate::notice::subscribe();
        let mut connected = conn();
        let mut context = (*connected.context).clone();
        context.name = "cluster-of-this-test".into();
        connected.context = context.into();
        let mut form = UninstallForm::new(connected, release("shop", "web"));
        let (mut runner, inbox) = Runner::new();
        runner.start(&mut form);
        runner.step(&mut form, [UninstallMessage::Apply]);
        drop((form, runner, inbox));
        // Other tests can show notices of their own.
        let notice = handle().block_on(async {
            loop {
                let notice = notices.next().await.unwrap();
                if notice.text.starts_with("cluster-of-this-test: ") {
                    return notice;
                }
            }
        });
        assert!(!notice.ok);
        assert!(notice.text.contains("uninstall"));
    }
}
