//! The page with the table of one kind of resource, drawn from
//! [`podscope_core::resource_table`].

use std::ops::Range;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::ContextMenuExt;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::k8s::ClusterConn;
use podscope_core::object_panel::PanelMessage;
use podscope_core::resource_table::{
    ColumnChoice, Header, Insights, Key, ResourceTable, TableCell, TableMessage as M,
};
use podscope_core::rows::RowView;

use crate::dialogs;
use crate::object_details::ObjectDetails;
use crate::object_menu::{Table, Target};
use crate::theme::colors;
use crate::widgets::{button, class_color, column, dot, focus_line, hint, loading, outcome, row};

const ROW_HEIGHT: Pixels = px(35.0);
const HEADER_HEIGHT: Pixels = px(36.0);
const CHECK_WIDTH: Pixels = px(34.0);

/// A column that is being resized with the mouse.
struct ColumnDrag {
    key: String,
    start_x: Pixels,
    start_width: u16,
}

pub struct ResourceList {
    conn: ClusterConn,
    table: Table,
    filter: Entity<InputState>,
    rows: UniformListScrollHandle,
    across: ScrollHandle,
    drag: Option<ColumnDrag>,
    /// What had the focus before a dialog took it.
    before_dialog: Option<Option<FocusHandle>>,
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
        Self {
            conn,
            table,
            filter,
            rows: UniformListScrollHandle::new(),
            across: ScrollHandle::new(),
            drag: None,
            before_dialog: None,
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
        if has_dialog && self.before_dialog.is_none() {
            self.before_dialog = Some(window.focused(cx));
        } else if !has_dialog {
            if let Some(focus) = self.before_dialog.take().flatten() {
                focus.focus(window, cx);
            }
        }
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
        let meta = |text: String| {
            let meta = div().text_size(px(12.5)).text_color(rgba(p.text_dimmed));
            meta.whitespace_nowrap().child(text)
        };
        let deleting = model.deleting;
        row()
            .id("toolbar")
            .role(Role::Toolbar)
            .flex_none()
            .flex_wrap()
            .gap(px(12.0))
            .px(px(16.0))
            .py(px(10.0))
            .bg(rgba(p.bg_primary))
            .border_b_1()
            .border_color(rgba(p.border))
            .child(
                div()
                    .id("title")
                    .role(Role::Heading)
                    .aria_label(model.title().to_string())
                    .text_size(px(16.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgba(p.text_accent))
                    .child(model.title().to_string()),
            )
            .when(model.loaded, |this| {
                this.child(meta(model.count_text()))
                    .children(model.only_text().map(|what| {
                        button("show-all", format!("{what} ✕"))
                            .secondary()
                            .max_w(px(380.0))
                            .tooltip(format!("{what}. Click to show all."))
                            .on_click(self.sends(|_| M::ShowAll))
                    }))
                    .children(model.stale_text().map(|text| meta(text.to_string())))
            })
            .children(model.checked_text().map(|text| {
                let label = if deleting {
                    "Deleting…"
                } else {
                    "Delete selected"
                };
                row()
                    .gap(px(12.0))
                    .child(meta(text).text_color(rgba(p.accent)))
                    .child(
                        button("delete-checked", label)
                            .danger()
                            .outline()
                            .disabled(deleting)
                            .on_click(self.sends(|_| M::AskToDelete)),
                    )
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
            .child(self.column_chooser(cx))
            .child(
                button("create", "+ Create")
                    .primary()
                    .tooltip("Create a resource from a YAML manifest")
                    .on_click(self.sends(|_| M::OpenCreate)),
            )
    }

    fn column_chooser(&self, cx: &Context<Self>) -> impl IntoElement {
        let list = cx.entity();
        Popover::new("columns")
            .anchor(Anchor::TopRight)
            .p_0()
            .trigger(
                button("choose-columns", "Columns")
                    .secondary()
                    .dropdown_caret(true)
                    .tooltip("Choose visible columns"),
            )
            .content(move |_, window, cx| {
                let max_height = (window.viewport_size().height - px(100.0)).min(px(440.0));
                list.update(cx, |list, cx| list.column_choices(cx))
                    .max_h(max_height)
            })
    }

    fn column_choices(&self, cx: &Context<Self>) -> Stateful<Div> {
        let p = colors(cx);
        let choices = self.table.read(cx).model().column_choices().into_iter();
        let reset = |id: &'static str, label: &'static str, message: fn() -> M| {
            let button = button(id, label)
                .link()
                .on_click(self.sends(move |_| message()));
            let line = div().mx(px(8.0)).mt(px(6.0)).pt(px(5.0)).border_t_1();
            line.border_color(rgba(p.border)).child(button)
        };
        column()
            .id("column-choices")
            .overflow_y_scroll()
            .min_w(px(220.0))
            .py(px(6.0))
            .child(
                div()
                    .px(px(12.0))
                    .pt(px(7.0))
                    .pb(px(8.0))
                    .mb(px(4.0))
                    .border_b_1()
                    .border_color(rgba(p.border))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(p.text_secondary))
                    .child("VISIBLE COLUMNS"),
            )
            .children(choices.map(|choice| self.column_choice(choice)))
            .child(reset("reset-columns", "Reset visible columns", || {
                M::ResetColumns
            }))
            .child(reset("reset-widths", "Reset column widths", || {
                M::ResetWidths
            }))
    }

    fn column_choice(&self, choice: ColumnChoice) -> impl IntoElement {
        let ColumnChoice {
            name,
            shown,
            can_move_up,
            can_move_down,
        } = choice;
        let shift = |id: &'static str, label: &'static str, tip, enabled: bool, later| {
            let name = name.clone();
            let send = self.sends(move |_| M::MoveColumn {
                name: name.clone(),
                later,
            });
            let button = Button::new(id).ghost().xsmall().compact().label(label);
            button.tooltip(tip).disabled(!enabled).on_click(send)
        };
        let toggled = name.clone();
        let check = move |shown: &bool| M::ShowColumn(toggled.clone(), *shown);
        let check = Checkbox::new("shown")
            .small()
            .label(name.clone())
            .checked(shown)
            .on_change(self.sends(check));
        row()
            .id(SharedString::from(format!("column-{name}")))
            .flex_none()
            .h(px(31.0))
            .pl(px(12.0))
            .pr(px(6.0))
            .child(div().flex_1().child(check))
            .child(shift("up", "↑", "Move column earlier", can_move_up, false))
            .child(shift("down", "↓", "Move column later", can_move_down, true))
    }

    fn rows_table(&self, model: &ResourceTable, cx: &Context<Self>) -> impl IntoElement {
        let headers = model.headers();
        let widths = headers.iter().map(|header| f32::from(header.width));
        let width = CHECK_WIDTH + px(widths.sum::<f32>());
        let empty = match (model.loading_text(), model.empty_text()) {
            (Some(text), _) => Some(loading(text, cx).into_any_element()),
            (None, Some(text)) => Some(nothing(text, cx).into_any_element()),
            (None, None) => None,
        };
        let list = uniform_list(
            "rows",
            model.len(),
            cx.processor(|this, range, _, cx| this.visible_rows(range, cx)),
        );
        let table = column()
            .h_full()
            .min_w_full()
            .w(width)
            .child(self.header_row(model, headers, cx))
            .child(list.track_scroll(&self.rows).flex_1().min_h_0());
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("table")
                    .role(Role::Table)
                    .aria_label(model.title().to_string())
                    .aria_row_count(model.len())
                    .size_full()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .track_scroll(&self.across)
                    .child(table),
            )
            .children(empty.map(|text| {
                let below = div().absolute().left_0().right_0().top(HEADER_HEIGHT);
                below.child(text)
            }))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .top(HEADER_HEIGHT)
                    .child(Scrollbar::vertical(&self.rows)),
            )
            .child(Scrollbar::horizontal(&self.across))
    }

    fn header_row(
        &self,
        model: &ResourceTable,
        headers: Vec<Header>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = colors(cx);
        let headers = headers.into_iter().map(|header| self.header(header, cx));
        row()
            .id("header")
            .role(Role::Row)
            .flex_none()
            .h(HEADER_HEIGHT)
            .bg(rgba(p.bg_primary))
            .border_b_1()
            .border_color(rgba(p.border))
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgba(p.text_secondary))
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

    fn header(&self, header: Header, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let Header {
            text,
            label,
            sort,
            key,
            width,
            hint: no_values,
        } = header;
        let resize = format!("Resize {label} column");
        let dragged = key.clone();
        row()
            .id(SharedString::from(format!("header-{key}")))
            .group("header")
            .test_support()
            .role(Role::ColumnHeader)
            .aria_label(label)
            .relative()
            .flex_none()
            .h_full()
            .w(px(width.into()))
            .px(px(12.0))
            .tab_index(0)
            .hover(|style| style.bg(rgba(p.hover)).text_color(rgba(p.text_primary)))
            .focus_visible(|style| style.shadow(focus_line(p)))
            .cursor_pointer()
            .on_click(self.sends(move |_| M::Sort(sort)))
            .when_some(no_values, |this, text| this.tooltip(hint(text)))
            .child(div().truncate().child(text.to_uppercase()))
            .child(
                div()
                    .id("resize")
                    .role(Role::Splitter)
                    .aria_label(resize.clone())
                    .tooltip(hint(resize))
                    .group("resize")
                    .absolute()
                    .right_0()
                    .top(relative(0.1))
                    .h(relative(0.8))
                    .w(px(14.0))
                    .pl(px(6.0))
                    .cursor_col_resize()
                    .tab_index(0)
                    .focus_visible(|style| style.bg(rgba(p.accent)))
                    .child(
                        div()
                            .h_full()
                            .w(px(1.0))
                            .bg(rgba(p.border_faint))
                            .group_hover("resize", |style| style.bg(rgba(p.accent)).w(px(2.0))),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.drag = Some(ColumnDrag {
                                key: dragged.clone(),
                                start_x: event.position.x,
                                start_width: width,
                            });
                            cx.notify();
                        }),
                    )
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        let by = match event.keystroke.key.as_str() {
                            "left" => -16,
                            "right" => 16,
                            _ => return,
                        };
                        cx.stop_propagation();
                        this.send(M::ChangeWidth(key.clone(), by), cx);
                    })),
            )
    }

    /// Covers the window while a column is resized, so that the mouse can leave
    /// the narrow handle.
    fn drag_overlay(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        self.drag.as_ref()?;
        let finish = |this: &mut Self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>| {
            this.drag = None;
            this.send(M::SaveWidths, cx);
        };
        let overlay = div()
            .absolute()
            .inset_0()
            .occlude()
            .cursor_col_resize()
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if let Some(drag) = &this.drag {
                    let moved = f32::from(event.position.x - drag.start_x);
                    let width = f32::from(drag.start_width) + moved;
                    this.send(M::SetWidth(drag.key.clone(), width.round() as i32), cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(finish))
            .on_mouse_up_out(MouseButton::Left, cx.listener(finish));
        Some(overlay)
    }

    fn visible_rows(&self, places: Range<usize>, cx: &Context<Self>) -> Vec<AnyElement> {
        let model = self.table.read(cx).model();
        let widths: Vec<Pixels> = model
            .headers()
            .iter()
            .map(|header| px(header.width.into()))
            .collect();
        places
            .filter_map(|place| Some(self.row(model, &widths, place, model.row(place)?, cx)))
            .collect()
    }

    fn row(
        &self,
        model: &ResourceTable,
        widths: &[Pixels],
        place: usize,
        object: &RowView,
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = colors(cx);
        let selected = model.is_selected(object);
        let background = match (selected, place % 2) {
            (true, _) => Some(p.selected),
            (false, 1) => Some(p.stripe),
            _ => None,
        };
        let key: Key = (object.namespace.clone(), object.name.clone());
        let (clicked, checked) = (key.clone(), key.clone());
        let namespace = model.namespaced().then(|| {
            let namespace = div().text_color(rgba(p.text_dimmed));
            namespace.child(object.namespace.clone())
        });
        let name = div().child(object.name.clone());
        let cells = model.cells(object).map(|cell| self::cell(cell, cx));
        let cells = namespace.into_iter().chain([name]).chain(cells);
        let cells = cells.zip(widths).map(|(cell, width)| {
            let cell = cell.truncate().w(*width).flex_none().px(px(12.0));
            cell.id("cell").role(Role::Cell)
        });
        let line = row()
            .id(SharedString::from(format!("{}/{}", key.0, key.1)))
            .test_support()
            .role(Role::Row)
            .aria_label(object.name.clone())
            .aria_row_index(place)
            .aria_selected(selected)
            .w_full()
            .h(ROW_HEIGHT)
            .border_b_1()
            .border_color(rgba(p.row_border))
            .text_size(px(13.0))
            .when(selected, |this| this.text_color(rgba(p.text_accent)))
            .when_some(background, |this, color| this.bg(rgba(color)))
            .when(!selected, |this| {
                this.hover(|style| style.bg(rgba(p.hover)))
            })
            .tab_index(0)
            .focus_visible(|style| style.shadow(focus_line(p)))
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
        line.context_menu(move |menu, window, cx| {
            let found = table.read(cx).model().find(&key).cloned();
            match found {
                Some(row) => Target::new(&table, row, cx).fill(menu, window, cx),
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

fn cell(cell: TableCell, cx: &App) -> Div {
    let p = colors(cx);
    let view = &cell.cell;
    let text = div()
        .truncate()
        .when_some(class_color(view.class, p), |this, color| {
            this.text_color(color)
        })
        .when(view.class == "mono", |this| {
            let mono = cx.theme().mono_font_family.clone();
            this.font_family(mono).text_size(px(12.0))
        })
        .child(view.text.clone());
    if let Some(percent) = cell.used {
        let color = if cell.is_cpu { p.accent } else { 0xc93dceff };
        let fill = div()
            .h_full()
            .min_w(px(1.0))
            .rounded(px(2.0))
            .bg(rgba(color));
        let track = div().flex_none().w(px(55.0)).h(px(4.0)).rounded(px(2.0));
        let track = track.bg(rgba(p.border_faint));
        let fill = fill.w(relative(percent.clamp(0.0, 100.0) as f32 / 100.0));
        return row().gap(px(7.0)).child(track.child(fill)).child(text);
    }
    match view.dot {
        Some(class) => row().gap(px(8.0)).child(dot(class, p)).child(text),
        None => text,
    }
}

fn nothing(text: String, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    column()
        .id("empty")
        .role(Role::Status)
        .aria_label(text.clone())
        .items_center()
        .p(px(40.0))
        .text_color(rgba(p.text_dimmed))
        .child(div().text_size(px(34.0)).mb(px(12.0)).child("▤"))
        .child(text)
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
    let bands: Vec<_> = [error, metrics, status].into_iter().flatten().collect();
    let place = column().flex_none().gap(px(12.0)).px(px(16.0)).py(px(12.0));
    (!bands.is_empty()).then(|| place.children(bands))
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
            let (conn, table) = (self.conn.clone(), self.table.clone());
            window.use_keyed_state(id, cx, |window, cx| {
                ObjectDetails::new(conn, table, window, cx)
            })
        });
        page.children(details)
            .children(dialogs::draw(&self.table.clone(), window, cx))
            .children(self.drag_overlay(cx))
    }
}
