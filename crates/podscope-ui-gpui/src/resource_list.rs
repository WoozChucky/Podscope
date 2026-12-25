//! The page with the table of one kind of resource, drawn from
//! [`podscope_core::resource_table`].

use std::ops::Range;

use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::grid::Shown;
use podscope_core::k8s::ClusterConn;
use podscope_core::object_panel::PanelMessage;
use podscope_core::resource_table::{Insights, Key, ResourceTable, TableCell, TableMessage as M};
use podscope_core::rows::RowView;

use crate::columns;
use crate::dialogs::{self, FocusBefore};
use crate::object_details::ObjectDetails;
use crate::object_menu::{Owner, Table, Target};
use crate::table::{self, Rows};
use crate::theme::colors;
use crate::widgets::{button, column, hint, loading, meta, outcome, row, title, toolbar, unless};

const CHECK_WIDTH: Pixels = px(34.0);

pub struct ResourceList {
    conn: ClusterConn,
    table: Table,
    filter: Entity<InputState>,
    rows: Rows,
    before_dialog: FocusBefore,
    _subscriptions: [Subscription; 2],
}

impl ResourceList {
    pub fn new(
        conn: ClusterConn,
        table: Table,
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
        let owner = table.clone();
        let send = move |message, cx: &mut App| {
            owner.update(cx, |table, cx| table.send(M::Grid(message), cx));
        };
        Self {
            conn,
            table,
            filter,
            rows: Rows::new(send, cx),
            before_dialog: FocusBefore::default(),
            _subscriptions,
        }
    }

    #[cfg(test)]
    pub fn table(&self) -> Table {
        self.table.clone()
    }

    pub fn send(&self, message: M, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| table.send(message, cx));
    }

    fn table_changed(&mut self, table: Table, window: &mut Window, cx: &mut Context<Self>) {
        let model = table.read(cx).model();
        // A jump to this page clears the filter.
        let filter = model.filter.clone();
        let has_dialog = dialogs::is_open(model);
        if self.filter.read(cx).value() != filter {
            self.filter
                .update(cx, |input, cx| input.set_value(filter, window, cx));
        }
        self.before_dialog.follow(has_dialog, window, cx);
        cx.notify();
    }

    /// Tells the table when a button or box is used.
    fn sends<E: ?Sized + 'static>(
        &self,
        message: impl Fn(&E) -> M + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let table = self.table.clone();
        move |event, _, cx| table.update(cx, |table, cx| table.send(message(event), cx))
    }

    fn toolbar(&self, model: &ResourceTable, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let deleting = model.deleting;
        toolbar(cx)
            .child(title(model.title().to_string(), cx))
            .when(model.loaded, |this| {
                this.child(meta(model.count_text(), cx))
                    .children(model.only_text().map(|what| {
                        button("show-all", format!("{what} ✕"))
                            .secondary()
                            .max_w(px(380.0))
                            .tooltip(format!("{what}. Click to show all."))
                            .on_click(self.sends(|_| M::ShowAll))
                    }))
                    .children(model.stale_text().map(|text| meta(text, cx)))
            })
            .children(model.checked_text().map(|text| {
                let label = if deleting {
                    "Deleting…"
                } else {
                    "Delete selected"
                };
                row()
                    .gap(px(12.0))
                    .child(meta(text, cx).text_color(rgba(p.accent)))
                    .child(unless(
                        button("delete-checked", label)
                            .danger()
                            .outline()
                            .disabled(deleting)
                            .on_click(self.sends(|_| M::AskToDelete)),
                        model.delete_blocked(),
                    ))
                    .child(
                        button("clear-checked", "Clear")
                            .link()
                            .disabled(deleting)
                            .on_click(self.sends(|_| M::ClearChecked)),
                    )
            }))
            .child(div().flex_1())
            .child(
                div().w(px(240.0)).child(
                    Input::new(&self.filter)
                        .small()
                        .id("filter")
                        .aria_label("Filter…"),
                ),
            )
            .child(
                self.rows
                    .columns
                    .chooser("columns", self.reads(|table| table.grid().choices())),
            )
            .child(unless(
                button("create", "+ Create")
                    .primary()
                    .tooltip("Create a resource from a YAML manifest")
                    .on_click(self.sends(|_| M::OpenCreate)),
                model.create_blocked(),
            ))
    }

    /// Reads something of the table later.
    fn reads<T: 'static>(&self, read: fn(&ResourceTable) -> T) -> impl Fn(&App) -> T + 'static {
        let table = self.table.clone();
        move |cx| read(table.read(cx).model())
    }

    fn rows_table(&self, model: &ResourceTable, cx: &Context<Self>) -> impl IntoElement {
        let shown = self.rows.columns.layout(model.grid(), CHECK_WIDTH);
        let width = CHECK_WIDTH + columns::width(&shown);
        let empty = match (model.loading_text(), model.empty_text()) {
            (Some(text), _) => Some(loading(text, cx).into_any_element()),
            (None, Some(text)) => Some(table::nothing("▤", text, cx)),
            (None, None) => None,
        };
        let list = uniform_list(
            "rows",
            model.len(),
            cx.processor(|this, range, _, cx| this.visible_rows(range, cx)),
        );
        let header = self.header_row(model, &shown, cx);
        let title = model.title().to_string();
        self.rows
            .draw(title, width, header, model.len(), list, empty)
    }

    fn header_row(
        &self,
        model: &ResourceTable,
        shown: &[Shown],
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let hint = |name: &str| model.column_hint(name);
        let headers = self.rows.columns.heads(shown, hint, cx);
        table::head(cx)
            .child(check_cell(
                Checkbox::new("check-all")
                    .accessibility_label("Select all visible resources")
                    .tooltip("Select all visible resources")
                    .checked(model.all_checked())
                    .disabled(model.deleting)
                    .on_change(self.sends(|all: &bool| M::CheckAll(*all))),
            ))
            .children(headers)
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
        // What is being edited is only closed with the button for it.
        if self.rows.closes(event) && panel.selected.is_some() && panel.editing.is_none() {
            cx.stop_propagation();
            return self.send(M::Panel(PanelMessage::CloseDetails), cx);
        }
        let next = self.rows.next(event, place, model.len());
        if let Some((next, row)) = next.and_then(|next| Some((next, model.row(next)?))) {
            let id = row_id(row);
            self.rows.go_to(next, id, window, cx);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn visible_rows(&self, places: Range<usize>, cx: &Context<Self>) -> Vec<AnyElement> {
        let model = self.table.read(cx).model();
        let shown = self.rows.columns.layout(model.grid(), CHECK_WIDTH);
        places
            .filter_map(|place| Some(self.row(model, &shown, place, model.row(place)?, cx)))
            .collect()
    }

    fn row(
        &self,
        model: &ResourceTable,
        shown: &[Shown],
        place: usize,
        object: &RowView,
        cx: &Context<Self>,
    ) -> AnyElement {
        let key: Key = (object.namespace.clone(), object.name.clone());
        let (clicked, checked) = (key.clone(), key.clone());
        let cells = shown.iter().map(|shown| {
            let cell = model.cell_at(object, shown.index);
            match (used_cell(&cell, cx), cell.used_text()) {
                (Some(bar), Some(tip)) => columns::place(shown, bar).tooltip(hint(tip)),
                _ => columns::text(shown, &cell.cell, cx),
            }
        });
        let (id, name) = (row_id(object), object.name.clone());
        let line = self
            .rows
            .line(id, name, place, model.is_selected(object), cx)
            .on_key_down(cx.listener(move |this, event, window, cx| {
                this.walk(place, event, window, cx);
            }))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                let found = this.table.read(cx).model().find(&clicked).cloned();
                if let Some(row) = found {
                    this.send(M::Panel(PanelMessage::Open(row)), cx);
                }
            }))
            .child(check_cell(
                Checkbox::new("check")
                    .accessibility_label(object.name.clone())
                    .checked(model.is_checked(object))
                    .disabled(model.deleting)
                    .on_change(self.sends(move |on: &bool| M::Check(checked.clone(), *on))),
            ))
            .children(cells);
        if !model.has_menu() {
            return line.into_any_element();
        }
        let table = self.table.clone();
        self.rows
            .with_menu(line, place, move |menu, window, cx| {
                let found = table.read(cx).model().find(&key).cloned();
                match found {
                    Some(row) => Target::new(&Owner::Resources(table.clone()), row, cx)
                        .fill(menu, window, cx),
                    None => menu,
                }
            })
            .into_any_element()
    }
}

/// The place of a tick box, which keeps clicks beside it from the row.
fn check_cell(check: Checkbox) -> impl IntoElement {
    row()
        .id("check-cell")
        .flex_none()
        .justify_center()
        .w(CHECK_WIDTH)
        .h_full()
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(check.small())
}

/// A bar and a text for how much of a node is used.
fn used_cell(cell: &TableCell, cx: &App) -> Option<Div> {
    let p = colors(cx);
    let percent = cell.used?;
    let text = table::cell(&cell.cell, cx);
    let color = if cell.is_cpu { p.accent } else { 0xc93dceff };
    let fill = div()
        .h_full()
        .min_w(px(1.0))
        .rounded(px(2.0))
        .bg(rgba(color));
    let track = div().flex_none().w(px(55.0)).h(px(4.0)).rounded(px(2.0));
    let track = track.bg(rgba(p.border_faint));
    let fill = fill.w(relative(percent.clamp(0.0, 100.0) as f32 / 100.0));
    Some(row().gap(px(7.0)).child(track.child(fill)).child(text))
}

fn row_id(row: &RowView) -> SharedString {
    format!("{}/{}", row.namespace, row.name).into()
}

/// What went wrong or was done, above the table.
fn bands(model: &ResourceTable, cx: &App) -> Option<impl IntoElement> {
    let p = colors(cx);
    let error = model
        .error
        .clone()
        .map(|text| outcome("error", false, text, cx));
    let metrics = model.metrics_text().map(|(is_error, text)| match is_error {
        true => outcome("metrics", false, text, cx),
        false => div()
            .id("metrics")
            .text_size(px(12.5))
            .text_color(rgba(p.text_dimmed))
            .child(text),
    });
    let status = model.panel.status.clone();
    let status = status.map(|(ok, text)| outcome("status", ok, text, cx));
    table::bands([error, metrics, status].into_iter().flatten().collect())
}

/// The strip above the Deployments that sums up those in view.
fn insights_bar(insights: &Insights, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let value = |id: SharedString, text: String, tip: String| {
        div()
            .id(id)
            .px(px(8.0))
            .py(px(1.0))
            .border_1()
            .border_color(rgba(p.border))
            .rounded(px(10.0))
            .bg(rgba(p.bg_primary))
            .tooltip(hint(tip))
            .child(text)
    };
    let group = |label: &'static str| {
        let label = div().text_color(rgba(p.text_dimmed)).child(label);
        row().gap(px(6.0)).whitespace_nowrap().child(label)
    };
    let statuses = insights.statuses.iter().map(|(status, count)| {
        let text = format!("{}: {count}", status.label());
        value(status.label().into(), text, status.description().into())
    });
    row()
        .flex_none()
        .flex_wrap()
        .gap(px(18.0))
        .px(px(16.0))
        .py(px(7.0))
        .border_b_1()
        .border_color(rgba(p.border))
        .bg(rgba(p.bg_secondary))
        .text_size(px(12.0))
        .child(group("Items:").child(value("items".into(), insights.items.to_string(), insights.items_tooltip.clone())))
        .child(group("Availability:").child(value("availability".into(), insights.availability.clone(), "Availability = total available ÷ total desired (current view). If total desired is 0, shows n/a".into())))
        .child(group("Status:").children(statuses))
        .child(group("Namespaces:").child(value("namespaces".into(), insights.namespaces.to_string(), "Number of unique namespaces that have at least one deployment in the currently filtered list".into())))
        .child(group("Warnings:").child(value("warnings".into(), insights.warnings.to_string(), "Number of deployments in this view that have warnings".into())))
}

impl Render for ResourceList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.table.read(cx).model();
        let selected = model.panel.selected.as_ref().map(|row| {
            let uid = row.object["metadata"]["uid"].as_str().unwrap_or_default();
            SharedString::from(format!("{}/{}/{uid}", row.namespace, row.name))
        });
        let page = column()
            .id("page")
            .relative()
            .size_full()
            .child(self.toolbar(model, cx))
            .children(bands(model, cx))
            .children(model.insights().map(|insights| insights_bar(insights, cx)))
            .child(self.rows_table(model, cx));
        let details = selected.map(|id| {
            let (conn, owner) = (self.conn.clone(), Owner::Resources(self.table.clone()));
            window.use_keyed_state(id, cx, |window, cx| {
                ObjectDetails::new(conn, owner, window, cx)
            })
        });
        page.children(details)
            .children(dialogs::draw(&self.table.clone(), window, cx))
    }
}
