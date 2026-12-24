//! The table of one kind of Flux or External Secrets objects.

use std::time::Duration;

use podscope_integrations::VersionCache;

use crate::eso::{self, EsoView, ListTarget};
use crate::flux::FluxView;
use crate::grid::{self, count_text, Column, Grid, GridMessage};
use crate::k8s::ClusterConn;
use crate::model::{Context, Model};
use crate::object_details::facts;
use crate::object_menu::{kind_of, JumpTo};
use crate::object_panel::{ObjectPanel, PanelMessage, PanelRequest};
use crate::page::Page;
use crate::rows::{CellView, RowView};
use crate::{eso_view, flux_view};

/// The page that a table is on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Flux(FluxView),
    ExternalSecrets(EsoView),
}

/// What one attempt to list the objects led to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listed {
    /// `None` when it is unknown what there is, so that earlier rows can stay.
    pub rows: Option<Vec<RowView>>,
    pub not_installed: bool,
    pub problem: Option<String>,
    /// Whether the problem is only with some of the kinds of the page.
    pub partial: bool,
}

impl Source {
    pub fn title(self) -> &'static str {
        match self {
            Self::Flux(view) => view.title(),
            Self::ExternalSecrets(view) => view.title(),
        }
    }

    pub fn page(self) -> Page {
        match self {
            Self::Flux(view) => Page::Flux(view),
            Self::ExternalSecrets(view) => Page::ExternalSecrets(view),
        }
    }

    /// Stands for the page when it has nothing to list.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Flux(_) => flux_view::ICON,
            Self::ExternalSecrets(_) => eso_view::ICON,
        }
    }

    /// What the page says when the cluster has none of its kinds, and what to do.
    pub fn not_installed(self) -> (&'static str, &'static str) {
        match self {
            Self::Flux(_) => (flux_view::NOT_INSTALLED, flux_view::NOT_INSTALLED_HINT),
            Self::ExternalSecrets(_) => (eso_view::NOT_INSTALLED, eso_view::NOT_INSTALLED_HINT),
        }
    }

    fn targets(self) -> Vec<ListTarget> {
        match self {
            Self::Flux(_) => Vec::new(),
            Self::ExternalSecrets(view) => eso::list_targets(view).unwrap_or_default(),
        }
    }

    pub fn columns(self) -> &'static [&'static str] {
        match self {
            Self::Flux(view) => view.kind().map_or(&[], |kind| kind.columns()),
            Self::ExternalSecrets(_) => eso_view::columns(&self.targets()),
        }
    }

    pub fn group(self) -> &'static str {
        match self {
            Self::Flux(view) => view.kind().map_or("", |kind| kind.group()),
            Self::ExternalSecrets(_) => self.targets().first().map_or("", |target| target.group),
        }
    }

    async fn list(self, client: &kube::Client, versions: &VersionCache) -> Listed {
        match self {
            Self::Flux(view) => {
                let Some(kind) = view.kind() else {
                    return Listed::default();
                };
                match flux_view::list(client, versions, kind).await {
                    flux_view::Listing::Rows(rows) => Listed {
                        rows: Some(rows),
                        ..Listed::default()
                    },
                    flux_view::Listing::NotInstalled => Listed {
                        rows: Some(Vec::new()),
                        not_installed: true,
                        ..Listed::default()
                    },
                    flux_view::Listing::Failed(problem) => Listed {
                        problem: Some(problem),
                        ..Listed::default()
                    },
                }
            }
            Self::ExternalSecrets(_) => {
                let listing = eso_view::list(client, versions, &self.targets()).await;
                Listed {
                    rows: listing.rows,
                    not_installed: listing.not_installed,
                    problem: listing.problem,
                    partial: listing.any_listed,
                }
            }
        }
    }
}

pub struct IntegrationTable {
    conn: ClusterConn,
    source: Source,
    pub panel: ObjectPanel,
    rows: Vec<RowView>,
    pub loaded: bool,
    pub not_installed: bool,
    problem: Option<String>,
    partial: bool,
    namespaces: Vec<String>,
    pub filter: String,
    shown: Vec<RowView>,
    grid: Grid,
}

// GPUI makes `serde_json` keep the order of keys, and with it values larger.
#[allow(clippy::large_enum_variant)]
pub enum IntegrationMessage {
    Panel(PanelMessage),
    Arrive(JumpTo),
    Namespaces(Vec<String>),
    Filter(String),
    /// Something about the columns.
    Grid(GridMessage),
    Listed(Listed),
}

impl IntegrationTable {
    pub fn new(
        conn: ClusterConn,
        source: Source,
        namespaces: Vec<String>,
        main_window: bool,
    ) -> Self {
        Self {
            panel: ObjectPanel::new(conn.clone(), main_window),
            conn,
            source,
            rows: Vec::new(),
            loaded: false,
            not_installed: false,
            problem: None,
            partial: false,
            namespaces,
            filter: String::new(),
            shown: Vec::new(),
            grid: load_grid(source),
        }
    }

    pub fn source(&self) -> Source {
        self.source
    }

    pub fn shown_rows(&self) -> &[RowView] {
        &self.shown
    }

    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    /// The cell of a row in the column at this place in
    /// [`IntegrationTable::grid`].
    pub fn cell_at(row: &RowView, index: usize) -> CellView {
        let plain = |text: &str, class| CellView {
            text: text.to_string(),
            class,
            dot: None,
        };
        match index.checked_sub(2) {
            None if index == 0 => plain(&row.namespace, "dim"),
            None => plain(&row.name, ""),
            Some(index) => row
                .cells
                .get(index)
                .cloned()
                .unwrap_or_else(|| plain("", "")),
        }
    }

    pub fn count_text(&self) -> String {
        count_text(self.shown.len(), self.rows.len())
    }

    /// What went wrong, and whether some of the rows are there all the same.
    pub fn problem(&self) -> Option<(bool, &str)> {
        let problem = self.problem.as_deref()?;
        Some((self.partial, problem))
    }

    pub fn loading_text(&self) -> Option<String> {
        (!self.loaded).then(|| format!("Loading {}…", self.source.title()))
    }

    pub fn empty_text(&self) -> Option<String> {
        let empty = self.loaded && self.shown.is_empty() && self.problem.is_none();
        empty.then(|| format!("No {} found", self.source.title()))
    }

    /// Tells rows apart: some pages list several kinds, whose objects can share
    /// a name.
    pub fn key(row: &RowView) -> String {
        eso_view::row_key(row)
    }

    /// The row with this [`IntegrationTable::key`], if it is still there.
    pub fn find(&self, key: &str) -> Option<&RowView> {
        self.rows.iter().find(|row| Self::key(row) == key)
    }

    pub fn is_selected(&self, row: &RowView) -> bool {
        let selected = self.panel.selected.as_ref();
        selected.is_some_and(|open| Self::key(open) == Self::key(row))
    }

    /// The kind of the object, for its menu and details.
    pub fn kind(&self, row: &RowView) -> String {
        match self.source {
            Source::Flux(view) => view
                .kind()
                .map_or_else(String::new, |kind| kind.kind().to_string()),
            Source::ExternalSecrets(_) => kind_of(row),
        }
    }

    pub fn facts(&self, row: &RowView) -> Vec<(String, String)> {
        let mut facts = facts(self.source.columns(), row);
        if matches!(self.source, Source::ExternalSecrets(_)) {
            let status = eso::status_details(&row.object).into_iter();
            facts.extend(status.map(|(label, text)| (label.to_string(), text)));
        }
        facts
    }

    /// Lists the objects now and every ten seconds from then on.
    fn follow_rows(&self, cx: &mut Context<Self>) {
        let source = self.source;
        let client = self.conn.client.clone();
        let versions = self.conn.integration_versions.clone();
        cx.start("rows", move |out| async move {
            while out.send(IntegrationMessage::Listed(
                source.list(&client, &versions).await,
            )) {
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });
    }
}

impl Model for IntegrationTable {
    type Message = IntegrationMessage;
    type Request = PanelRequest;

    fn start(&mut self, cx: &mut Context<Self>) {
        self.follow_rows(cx);
    }

    fn update(&mut self, message: IntegrationMessage, cx: &mut Context<Self>) {
        match message {
            IntegrationMessage::Panel(message) => {
                let mut refresh = false;
                cx.part(
                    IntegrationMessage::Panel,
                    |request| request,
                    |inner| {
                        self.panel.update(message, inner);
                        refresh = inner.take_refresh();
                    },
                );
                if refresh {
                    self.follow_rows(cx);
                }
            }
            // These pages are not limited to a part of the list.
            IntegrationMessage::Arrive(jump) => self.panel.want(jump),
            IntegrationMessage::Namespaces(namespaces) => self.namespaces = namespaces,
            IntegrationMessage::Filter(text) => self.filter = text,
            IntegrationMessage::Grid(message) => {
                self.grid.update(message, cx);
            }
            IntegrationMessage::Listed(listed) => {
                self.loaded = true;
                self.not_installed = listed.not_installed;
                self.problem = listed.problem;
                self.partial = listed.partial;
                if let Some(rows) = listed.rows {
                    self.rows = rows;
                    self.panel.follow(&self.rows);
                }
            }
        }
    }

    fn settle(&mut self) {
        self.panel.arrive(&self.rows, self.loaded);
        self.shown = match self.source {
            Source::Flux(_) => flux_view::visible_rows(&self.rows, &self.namespaces, &self.filter),
            Source::ExternalSecrets(_) => {
                eso_view::visible_rows(&self.rows, &self.namespaces, &self.filter)
            }
        };
        if let Some((column, ascending)) = self.grid.sort() {
            let text = |row: &RowView| Self::cell_at(row, column).text;
            grid::sort_rows(&mut self.shown, ascending, text);
        }
        for row in &self.shown {
            let names = [row.namespace.as_str(), row.name.as_str()];
            let cells = row.cells.iter();
            let cells = cells.map(|cell| (cell.text.as_str(), cell.dot.is_some()));
            let names = names.into_iter().map(|name| (name, false));
            self.grid.measure(names.chain(cells));
        }
    }
}

fn load_grid(source: Source) -> Grid {
    let key = match source {
        Source::Flux(view) => format!("flux:{}", view.title()),
        Source::ExternalSecrets(view) => format!("external-secrets:{}", view.title()),
    };
    let names = ["Namespace", "Name"].iter().chain(source.columns());
    Grid::load(&key, names.map(|name| Column::new(*name)).collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::object_menu::DetailTab;
    use crate::test_support::{conn, row};

    fn send(table: &mut IntegrationTable, message: IntegrationMessage) {
        table.update(message, &mut Context::default());
        table.settle();
    }

    fn of_kind(kind: &str, name: &str) -> RowView {
        let mut row = row("shop", name);
        row.object["kind"] = json!(kind);
        row
    }

    fn listed(rows: Vec<RowView>) -> IntegrationMessage {
        IntegrationMessage::Listed(Listed {
            rows: Some(rows),
            ..Listed::default()
        })
    }

    #[test]
    fn earlier_rows_stay_when_a_list_fails() {
        let source = Source::Flux(FluxView::Kustomizations);
        let mut table = IntegrationTable::new(conn(), source, Vec::new(), true);
        assert_eq!(table.empty_text(), None);
        assert_eq!(
            table.loading_text().as_deref(),
            Some("Loading Kustomizations…")
        );
        send(&mut table, listed(vec![of_kind("Kustomization", "apps")]));
        assert_eq!(table.loading_text(), None);
        send(
            &mut table,
            IntegrationMessage::Listed(Listed {
                problem: Some("timeout".into()),
                ..Listed::default()
            }),
        );
        assert_eq!(table.shown_rows().len(), 1);
        assert_eq!(table.problem(), Some((false, "timeout")));
        send(&mut table, IntegrationMessage::Filter("none".into()));
        assert_eq!(table.count_text(), "0 of 1");
    }

    #[test]
    fn objects_of_several_kinds_can_share_a_name() {
        let source = Source::ExternalSecrets(EsoView::SecretStores);
        let mut table = IntegrationTable::new(conn(), source, Vec::new(), true);
        let store = of_kind("SecretStore", "vault");
        let cluster = of_kind("ClusterSecretStore", "vault");
        let jump = JumpTo::Object {
            kind: "ClusterSecretStore".into(),
            namespace: "shop".into(),
            name: "vault".into(),
            tab: DetailTab::Yaml,
        };
        send(&mut table, IntegrationMessage::Arrive(jump));
        send(&mut table, listed(vec![store.clone(), cluster.clone()]));
        assert!(table.is_selected(&cluster) && !table.is_selected(&store));
        assert_eq!(table.panel.tab, DetailTab::Yaml);
        // Only the other one is left.
        send(&mut table, listed(vec![store]));
        assert_eq!(table.panel.selected, None);
    }
}
