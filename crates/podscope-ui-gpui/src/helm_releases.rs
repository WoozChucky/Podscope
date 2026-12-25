//! The page with the Helm releases of a cluster, drawn from
//! [`podscope_core::helm_releases`].

use std::ops::Range;

use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::Sizable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::clipboard::copy;
use podscope_core::grid::{Cell, Shown};
use podscope_core::helm_releases::{HelmDialog, HelmMessage as M, HelmReleases, HelmRequest};
use podscope_core::helm_view::{self as text, ReleaseCommand, ReleaseMenuEntry};
use podscope_core::k8s::ClusterConn;
use podscope_core::object_menu::Jump;
use podscope_core::page::Page;
use podscope_integrations::helm::Release;

use crate::columns;
use crate::dialogs::FocusBefore;
use crate::helm_details::{copy_items, HelmDetails};
use crate::helm_forms;
use crate::part::Part;
use crate::side_panel::SidePanel;
use crate::table::{self, Rows};
use crate::theme::colors;
use crate::widgets::{button, column, hint, loading, meta, outcome, title, toolbar};

pub type Releases = Entity<Part<HelmReleases>>;

pub struct HelmPage {
    releases: Releases,
    rows: Rows,
    side: Entity<SidePanel>,
    /// The open details with the revision they are for.
    details: Option<(String, Entity<HelmDetails>)>,
    dialog: Option<(HelmDialog, AnyView)>,
    before_dialog: FocusBefore,
    filter: Entity<InputState>,
    _releases: Subscription,
    _filter: Subscription,
}

/// The releases, with work that ends with the page. `jump` goes to a resource
/// of one.
pub fn open(
    conn: ClusterConn,
    namespaces: Vec<String>,
    jump: impl Fn(Jump, &mut App) + 'static,
    cx: &mut App,
) -> Releases {
    let on_request =
        move |page: &mut Part<HelmReleases>, request, cx: &mut Context<_>| match request {
            HelmRequest::Jump(to) => jump(to, cx),
            HelmRequest::Copy(text) => {
                if let Err(e) = copy(text, false) {
                    page.send(M::Failed(e), cx);
                }
            }
        };
    cx.new(|cx| Part::new(HelmReleases::new(conn, namespaces), on_request, cx))
}

impl HelmPage {
    pub fn new(releases: Releases, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter…"));
        let sent = releases.clone();
        let send = move |message, cx: &mut App| {
            sent.update(cx, |page, cx| page.send(M::Grid(message), cx));
        };
        Self {
            _releases: cx.observe_in(&releases, window, |this, _, window, cx| {
                this.follow(window, cx);
            }),
            _filter: cx.subscribe(&filter, |this, filter, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = filter.read(cx).value().to_string();
                    this.send(M::Filter(text), cx);
                }
            }),
            filter,
            releases,
            rows: Rows::new(send, cx),
            side: SidePanel::new(cx),
            details: None,
            dialog: None,
            before_dialog: FocusBefore::default(),
        }
    }

    pub fn send(&self, message: M, cx: &mut Context<Self>) {
        self.releases.update(cx, |page, cx| page.send(message, cx));
    }

    #[cfg(test)]
    pub fn open_details(&self) -> Option<Entity<HelmDetails>> {
        self.details.as_ref().map(|(_, details)| details.clone())
    }

    #[cfg(test)]
    pub fn open_dialog(&self) -> Option<AnyView> {
        self.dialog.as_ref().map(|(_, view)| view.clone())
    }

    /// Opens and closes the details and the dialogs that the page wants.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.releases.read(cx).model();
        let conn = model.conn().clone();
        let (selected, dialog) = (model.selected.clone(), model.dialog.clone());

        // Another release or revision loads its own data.
        let key = selected.as_ref().map(text::revision_key);
        if key.as_ref() != self.details.as_ref().map(|(key, _)| key) {
            self.details = key.zip(selected).map(|(key, release)| {
                let (conn, page, side) = (conn.clone(), self.releases.clone(), self.side.clone());
                let details = cx.new(|cx| HelmDetails::new(conn, release, page, side, window, cx));
                (key, details)
            });
        }
        self.before_dialog.follow(dialog.is_some(), window, cx);
        if dialog.as_ref() != self.dialog.as_ref().map(|(dialog, _)| dialog) {
            self.dialog = dialog.map(|dialog| {
                let view = helm_forms::open(dialog.clone(), conn, &self.releases, window, cx);
                (dialog, view)
            });
        }
        cx.notify();
    }

    fn visible_rows(&self, places: Range<usize>, cx: &Context<Self>) -> Vec<AnyElement> {
        let model = self.releases.read(cx).model();
        let shown = self.rows.columns.layout(&model.sheet().grid, px(0.0));
        let rows = places.filter_map(|place| {
            let (release, cells) = model.sheet().row(place)?;
            let selected = model.is_selected(release);
            Some(self.row(place, &shown, release, cells, selected, cx))
        });
        rows.collect()
    }

    fn row(
        &self,
        place: usize,
        shown: &[Shown],
        release: &Release,
        cells: &[Cell],
        selected: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let cells = shown.iter().filter_map(|shown| {
            let cell = columns::text(shown, &cells.get(shown.index)?.view, cx);
            Some(match shown.name == text::UPDATED {
                true => cell.tooltip(hint(release.updated.clone())),
                false => cell,
            })
        });
        let (page, target, opened) = (self.releases.clone(), release.clone(), release.clone());
        let line = self
            .rows
            .line(row_id(release), release.name.clone(), place, selected, cx)
            .cursor_pointer()
            .on_key_down(cx.listener(move |this, event, window, cx| {
                this.walk(place, event, window, cx);
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.send(M::Open(opened.clone()), cx);
            }))
            .children(cells);
        self.rows
            .with_menu(line, place, move |menu, window, cx| {
                fill(menu, &page, &target, window, cx)
            })
            .into_any_element()
    }

    /// Goes to another row with the keys.
    fn walk(
        &mut self,
        place: usize,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let model = self.releases.read(cx).model();
        if self.rows.closes(event) && model.selected.is_some() {
            cx.stop_propagation();
            return self.send(M::CloseDetails, cx);
        }
        let sheet = model.sheet();
        let next = self.rows.next(event, place, sheet.len());
        if let Some((next, (release, _))) = next.and_then(|next| Some((next, sheet.row(next)?))) {
            let id = row_id(release);
            self.rows.go_to(next, id, window, cx);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn toolbar(&self, model: &HelmReleases, cx: &Context<Self>) -> impl IntoElement {
        let create = match model.has_helm() {
            true => button("create", text::CREATE)
                .primary()
                .on_click(cx.listener(|this, _, _, cx| this.send(M::Install, cx)))
                .into_any_element(),
            false => meta(text::HELM_MISSING, cx)
                .id("helm-missing")
                .text_color(rgba(colors(cx).warning))
                .tooltip(hint(text::HELM_MISSING_HINT))
                .into_any_element(),
        };
        let page = self.releases.clone();
        let choices = move |cx: &App| page.read(cx).model().sheet().grid.choices();
        let versions = div()
            .id("versions")
            .text_color(rgba(colors(cx).text_dimmed));
        toolbar(cx)
            .child(title(Page::HelmReleases.title(), cx))
            .when(model.loaded, |this| {
                this.child(meta(model.sheet().count_text(), cx))
            })
            .child(
                versions
                    .text_size(px(12.5))
                    .child("ⓘ")
                    .tooltip(hint(text::VERSIONS_HINT)),
            )
            .child(div().flex_1())
            .child(
                div().w(px(240.0)).child(
                    Input::new(&self.filter)
                        .small()
                        .id("filter")
                        .aria_label("Filter…"),
                ),
            )
            .child(self.rows.columns.chooser("columns", choices))
            .child(create)
    }
}

/// The menu of a row.
fn fill(
    menu: PopupMenu,
    page: &Releases,
    release: &Release,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let item = |label: &'static str, message: Box<dyn Fn() -> M>| {
        let page = page.clone();
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            page.update(cx, |page, cx| page.send(message(), cx));
        })
    };
    let entries = text::release_menu(text::can_change(release)).into_iter();
    entries.fold(menu, |menu, entry| match entry {
        ReleaseMenuEntry::OpenDetails => {
            let release = release.clone();
            let open = Box::new(move || M::Open(release.clone()));
            menu.item(item(text::OPEN_DETAILS, open))
        }
        ReleaseMenuEntry::Separator => menu.separator(),
        ReleaseMenuEntry::Command(ReleaseCommand::Copy) => {
            let (page, release) = (page.clone(), release.clone());
            let label = ReleaseCommand::Copy.menu_label();
            menu.submenu(label, window, cx, move |menu, _, _| {
                copy_items(menu, &page, &release)
            })
        }
        ReleaseMenuEntry::Command(command) => {
            let release = release.clone();
            let run = Box::new(move || M::Run(release.clone(), command));
            menu.item(item(command.menu_label(), run))
        }
    })
}

fn row_id(release: &Release) -> SharedString {
    text::release_key(release).into()
}

impl Render for HelmPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.releases.read(cx).model();
        let error = model.error.clone();
        let error = error.map(|text| outcome("problem", false, text, cx));
        let count = model.sheet().len();
        let empty = match (model.loaded, model.empty_text()) {
            (false, _) => Some(loading(text::LOADING_RELEASES, cx).into_any_element()),
            (true, Some(empty)) => Some(table::nothing(text::ICON, empty.into(), cx)),
            (true, None) => None,
        };
        let rows = cx.processor(|this, range, _, cx| this.visible_rows(range, cx));
        let list = uniform_list("rows", count, rows);
        let shown = self.rows.columns.layout(&model.sheet().grid, px(0.0));
        let heads = self.rows.columns.heads(&shown, |_| None, cx);
        let head = table::head(cx).children(heads);
        let (name, width) = (Page::HelmReleases.title(), columns::width(&shown));
        let details = self.details.as_ref();
        let dialog = self.dialog.as_ref();
        column()
            .id("page")
            .relative()
            .size_full()
            .child(self.toolbar(model, cx))
            .children(table::bands(error.into_iter().collect()))
            .child(self.rows.draw(name, width, head, count, list, empty))
            .children(details.map(|(_, details)| details.clone()))
            .children(dialog.map(|(_, dialog)| dialog.clone()))
    }
}
