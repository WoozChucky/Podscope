//! The page with the table of one kind of Flux or External Secrets objects,
//! drawn from [`podscope_core::integration_table`].

use std::ops::Range;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::Sizable;
use gpui_kit::*;
use podscope_core::grid::Shown;
use podscope_core::integration_table::{IntegrationMessage as M, IntegrationTable, Source};
use podscope_core::k8s::ClusterConn;
use podscope_core::object_panel::PanelMessage;
use podscope_core::rows::RowView;

use crate::columns;
use crate::dialogs::{self, FocusBefore};
use crate::object_details::ObjectDetails;
use crate::object_menu::{Owner, Target};
use crate::part::Part;
use crate::table::{self, Rows};
use crate::theme::colors;
use crate::widgets::{column, loading, meta, outcome, title, toolbar, warning};

pub struct IntegrationList {
    conn: ClusterConn,
    table: Entity<Part<IntegrationTable>>,
    owner: Owner,
    filter: Entity<InputState>,
    rows: Rows,
    before_dialog: FocusBefore,
    _subscriptions: [Subscription; 2],
}

impl IntegrationList {
    pub fn new(
        conn: ClusterConn,
        table: Entity<Part<IntegrationTable>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter…"));
        let _subscriptions = [
            cx.observe_in(&table, window, Self::table_changed),
            cx.subscribe(&filter, |this, filter, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = filter.read(cx).value().to_string();
                    this.send(M::Filter(text), cx);
                }
            }),
        ];
        let sent = table.clone();
        let send = move |message, cx: &mut App| {
            sent.update(cx, |table, cx| table.send(M::Grid(message), cx));
        };
        Self {
            conn,
            owner: Owner::Integration(table.clone()),
            table,
            filter,
            rows: Rows::new(send, cx),
            before_dialog: FocusBefore::default(),
            _subscriptions,
        }
    }

    pub fn send(&self, message: M, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| table.send(message, cx));
    }

    fn table_changed(
        &mut self,
        table: Entity<Part<IntegrationTable>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let model = table.read(cx).model();
        let has_dialog = dialogs::is_panel_open(&model.panel);
        self.before_dialog.follow(has_dialog, window, cx);
        cx.notify();
    }

    fn toolbar(&self, model: &IntegrationTable, cx: &Context<Self>) -> impl IntoElement {
        let table = self.table.clone();
        let choices = move |cx: &App| table.read(cx).model().grid().choices();
        toolbar(cx)
            .child(title(model.source().title(), cx))
            .child(meta(model.count_text(), cx))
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
    }

    fn rows_table(&self, model: &IntegrationTable, cx: &Context<Self>) -> impl IntoElement {
        let source = model.source();
        let count = model.shown_rows().len();
        let empty = match (model.loading_text(), model.empty_text()) {
            (Some(text), _) => Some(loading(text, cx).into_any_element()),
            (None, Some(text)) => Some(table::nothing(source.icon(), text, cx)),
            (None, None) => None,
        };
        let list = uniform_list(
            "rows",
            count,
            cx.processor(|this, range, _, cx| this.visible_rows(range, cx)),
        );
        let shown = self.rows.columns.layout(model.grid(), px(0.0));
        let heads = self.rows.columns.heads(&shown, |_| None, cx);
        let head = table::head(cx).children(heads);
        let width = columns::width(&shown);
        self.rows
            .draw(source.title(), width, head, count, list, empty)
    }

    fn visible_rows(&self, places: Range<usize>, cx: &Context<Self>) -> Vec<AnyElement> {
        let model = self.table.read(cx).model();
        let rows = model.shown_rows();
        let shown = self.rows.columns.layout(model.grid(), px(0.0));
        let rows =
            places.filter_map(|place| Some(self.row(model, &shown, place, rows.get(place)?, cx)));
        rows.collect()
    }

    fn row(
        &self,
        model: &IntegrationTable,
        shown: &[Shown],
        place: usize,
        object: &RowView,
        cx: &Context<Self>,
    ) -> AnyElement {
        let key = IntegrationTable::key(object);
        let cells = shown.iter().map(|shown| {
            let cell = IntegrationTable::cell_at(object, shown.index);
            columns::text(shown, &cell, cx)
        });
        let (name, selected) = (object.name.clone(), model.is_selected(object));
        let (table, owner, clicked) = (self.table.clone(), self.owner.clone(), key.clone());
        let line = self
            .rows
            .line(key.clone().into(), name, place, selected, cx)
            .cursor_pointer()
            .on_key_down(cx.listener(move |this, event, window, cx| {
                this.walk(place, event, window, cx);
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                let found = this.table.read(cx).model().find(&clicked).cloned();
                if let Some(row) = found {
                    this.send(M::Panel(PanelMessage::Open(row)), cx);
                }
            }))
            .children(cells);
        self.rows
            .with_menu(line, place, move |menu, window, cx| {
                let found = table.read(cx).model().find(&key).cloned();
                match found {
                    Some(row) => Target::new(&owner, row, cx).fill(menu, window, cx),
                    None => menu,
                }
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
        let model = self.table.read(cx).model();
        let panel = &model.panel;
        if self.rows.closes(event) && panel.selected.is_some() && panel.editing.is_none() {
            cx.stop_propagation();
            return self.send(M::Panel(PanelMessage::CloseDetails), cx);
        }
        let rows = model.shown_rows();
        let next = self.rows.next(event, place, rows.len());
        if let Some((next, row)) = next.and_then(|next| Some((next, rows.get(next)?))) {
            let id = IntegrationTable::key(row).into();
            self.rows.go_to(next, id, window, cx);
            cx.stop_propagation();
            cx.notify();
        }
    }
}

/// What a page says when the cluster has none of the kinds it is about.
pub fn not_installed(source: Source, cx: &App) -> AnyElement {
    let (text, hint) = source.not_installed();
    notice(source.icon(), text, hint, cx).into_any_element()
}

/// Why there is nothing to see on a page, and what helps.
pub fn notice(icon: &'static str, text: &'static str, hint: &'static str, cx: &App) -> Div {
    let p = colors(cx);
    column()
        .items_center()
        .text_center()
        .gap(px(8.0))
        .p(px(40.0))
        .text_color(rgba(p.text_dimmed))
        .child(div().text_size(px(34.0)).child(icon))
        .child(text)
        .child(div().max_w(px(520.0)).child(hint))
}

impl Render for IntegrationList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.table.read(cx).model();
        let page = column().id("page").relative().size_full();
        if model.not_installed {
            let source = model.source();
            return page
                .child(toolbar(cx).child(title(source.title(), cx)))
                .child(not_installed(source, cx));
        }
        let problem = model.problem().map(|(is_partial, text)| match is_partial {
            true => warning("problem", text.to_string(), cx),
            false => outcome("problem", false, text.to_string(), cx),
        });
        let status = model.panel.status.clone();
        let status = status.map(|(ok, text)| outcome("status", ok, text, cx));
        let bands: Vec<_> = [problem, status].into_iter().flatten().collect();
        let selected = model.panel.selected.as_ref().map(|row| {
            let uid = row.object["metadata"]["uid"].as_str().unwrap_or_default();
            SharedString::from(format!("{}/{uid}", IntegrationTable::key(row)))
        });
        let page = page
            .child(self.toolbar(model, cx))
            .children(table::bands(bands))
            .child(self.rows_table(model, cx));
        let details = selected.map(|id| {
            let (conn, owner) = (self.conn.clone(), self.owner.clone());
            window.use_keyed_state(id, cx, |window, cx| {
                ObjectDetails::new(conn, owner, window, cx)
            })
        });
        page.children(details)
            .children(dialogs::draw_panel(&self.owner.clone(), window, cx))
    }
}
