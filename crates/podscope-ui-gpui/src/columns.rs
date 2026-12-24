//! The columns of a table: its head, where they are sorted, moved and resized,
//! and the list to choose them from. All tables of the app have them from here.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::grid::{self, Choice, Grid, GridMessage, Shown, WIDTH_STEP};
use podscope_core::rows::CellView;

use crate::hotbar::Preview;
use crate::overview::SIDE;
use crate::table;
use crate::theme::colors;
use crate::widgets::{button, column, focus_line, hint, row};

/// Left and right of the text of a cell.
const CELL_PADDING: Pixels = px(12.0);

thread_local! {
    /// How wide the last table was, which the next one starts with. It only
    /// knows its own width once it is drawn.
    static LAST_ROOM: Cell<Pixels> = const { Cell::new(px(1000.0)) };
}

type Send = Rc<dyn Fn(GridMessage, &mut App)>;

/// A column while it is dragged to another place.
struct Dragged {
    table: EntityId,
    name: String,
}

/// The columns of one table, as they are drawn and changed.
#[derive(Clone)]
pub struct Columns {
    send: Send,
    room: Rc<Cell<Option<Pixels>>>,
    resizing: Entity<Resizing>,
}

impl Columns {
    pub fn new(send: impl Fn(GridMessage, &mut App) + 'static, cx: &mut App) -> Self {
        let send: Send = Rc::new(send);
        Self {
            resizing: cx.new(|_| Resizing {
                send: send.clone(),
                drag: None,
            }),
            send,
            room: Rc::default(),
        }
    }

    /// What the columns can fill. The scrollbar lies over the end of the rows.
    fn room(&self) -> f32 {
        let room = self.room.get().unwrap_or_else(|| LAST_ROOM.get());
        f32::from(room - table::START) - SIDE
    }

    /// The columns with `before` in front of them. A table that they do not fit
    /// in is scrolled.
    pub fn layout(&self, grid: &Grid, before: Pixels) -> Vec<Shown> {
        grid.layout(self.room() - f32::from(before))
    }

    /// The columns of a table on a page that is not scrolled sideways.
    pub fn layout_fitted(&self, grid: &Grid) -> Vec<Shown> {
        grid.layout_fitted(self.room())
    }

    /// Takes over how wide the table is, from its `on_prepaint`.
    pub fn measured(&self) -> impl Fn(Bounds<Pixels>, &mut Window, &mut App) + 'static {
        let room = self.room.clone();
        move |bounds, window, _| {
            let width = bounds.size.width;
            LAST_ROOM.set(width);
            if room.replace(Some(width)) != Some(width) {
                // It cannot be drawn again in the middle of this.
                window.on_next_frame(|window, _| window.refresh());
            }
        }
    }

    /// Has to be drawn over the page, for while a column is resized.
    pub fn overlay(&self) -> Entity<Resizing> {
        self.resizing.clone()
    }

    /// The heads of the columns. `note` is for those whose name does not say it
    /// all.
    pub fn heads(
        &self,
        shown: &[Shown],
        note: impl Fn(&str) -> Option<String>,
        cx: &App,
    ) -> Vec<AnyElement> {
        let heads = shown.iter().map(|shown| {
            let note = note(&shown.name);
            self.head(shown, note, cx).into_any_element()
        });
        heads.collect()
    }

    fn head(&self, shown: &Shown, note: Option<String>, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let Shown {
            name,
            width,
            sorted,
            is_number,
            ..
        } = shown.clone();
        let (order, arrow) = match sorted {
            None => (name.clone(), None),
            Some(true) => (format!("{name}, ascending"), Some("▲")),
            Some(false) => (format!("{name}, descending"), Some("▼")),
        };
        let table = self.resizing.entity_id();
        let dragged = Dragged {
            table,
            name: name.clone(),
        };
        let (sort, sorts) = (self.send.clone(), name.clone());
        let (drop, onto) = (self.send.clone(), name.clone());
        let text = div().truncate().child(name.to_uppercase());
        let arrow = arrow.map(|arrow| div().flex_none().text_size(px(9.0)).child(arrow));
        row()
            .id(SharedString::from(format!("header-{name}")))
            .test_support()
            .role(Role::ColumnHeader)
            .aria_label(order)
            .relative()
            .flex_none()
            .h_full()
            .w(px(width))
            .px(CELL_PADDING)
            .gap(px(5.0))
            .when(is_number, |this| this.justify_end())
            .when(sorted.is_some(), |this| {
                this.text_color(rgba(p.text_primary))
            })
            .tab_index(0)
            .cursor_pointer()
            .hover(|style| style.bg(rgba(p.hover)).text_color(rgba(p.text_primary)))
            .focus_visible(|style| style.shadow(focus_line(p)))
            .on_click(move |_, _, cx| sort(GridMessage::Sort(sorts.clone()), cx))
            .on_drag(dragged, |dragged, _, _, cx| {
                cx.new(|_| Preview(dragged.name.clone().into()))
            })
            .can_drop(move |dragged, _, _| {
                let dragged = dragged.downcast_ref::<Dragged>();
                dragged.is_some_and(|dragged| dragged.table == table)
            })
            .drag_over::<Dragged>(|style, _, _, _| {
                style.bg(rgba(p.active_bg)).text_color(rgba(p.text_accent))
            })
            .on_drop(move |dragged: &Dragged, _, cx| {
                let (name, to) = (dragged.name.clone(), onto.clone());
                drop(GridMessage::Move { name, to }, cx);
            })
            .when_some(note, |this, text| this.tooltip(hint(text)))
            .child(text)
            .children(arrow)
            .child(self.handle(name, width, cx))
    }

    /// Where a column is resized: with the mouse, the arrow keys, or a double
    /// click for what is in it.
    fn handle(&self, name: String, width: f32, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let (resizing, dragged) = (self.resizing.clone(), name.clone());
        let (fit, fitted, keys) = (self.send.clone(), name.clone(), self.send.clone());
        let line = div().h_full().w(px(1.0)).bg(rgba(p.border_faint));
        div()
            .id("resize")
            .test_support()
            .role(Role::Splitter)
            .aria_label(format!("Resize {name} column"))
            .group("resize")
            .absolute()
            .right_0()
            .top(relative(0.1))
            .h(relative(0.8))
            .w(px(10.0))
            .pl(px(8.0))
            .cursor_col_resize()
            .tab_index(0)
            .focus_visible(|style| style.bg(rgba(p.accent)))
            .child(line.group_hover("resize", |style| style.bg(rgba(p.accent)).w(px(2.0))))
            .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                cx.stop_propagation();
                let drag = ColumnDrag {
                    name: dragged.clone(),
                    start_x: event.position.x,
                    start_width: width,
                    moved: false,
                };
                // The second press of a double click does not start another one.
                let drag = (event.click_count == 1).then_some(drag);
                resizing.update(cx, |resizing, cx| {
                    resizing.drag = drag;
                    cx.notify();
                });
                if event.click_count == 2 {
                    fit(GridMessage::Fit(fitted.clone()), cx);
                }
            })
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                let by = match event.keystroke.key.as_str() {
                    "left" => -WIDTH_STEP,
                    "right" => WIDTH_STEP,
                    _ => return,
                };
                cx.stop_propagation();
                keys(GridMessage::SetWidth(name.clone(), width as i32 + by), cx);
                keys(GridMessage::SaveWidths, cx);
            })
    }

    /// The button with the list of columns. `choices` reads them when the list
    /// is drawn.
    pub fn chooser(
        &self,
        id: impl Into<ElementId>,
        choices: impl Fn(&App) -> Vec<Choice> + 'static,
    ) -> impl IntoElement {
        let columns = self.clone();
        Popover::new(id)
            .anchor(Anchor::TopRight)
            .p_0()
            .trigger(
                button("choose-columns", "Columns")
                    .secondary()
                    .dropdown_caret(true)
                    .tooltip("Show, hide and move columns"),
            )
            .content(move |_, window, cx| {
                let max_height = (window.viewport_size().height - px(100.0)).min(px(440.0));
                columns.choices(choices(cx), cx).max_h(max_height)
            })
    }

    fn choices(&self, choices: Vec<Choice>, cx: &App) -> Stateful<Div> {
        let p = colors(cx);
        let reset = |id: &'static str, label: &'static str, message: GridMessage| {
            let send = self.send.clone();
            let button = button(id, label)
                .link()
                .on_click(move |_, _, cx| send(message.clone(), cx));
            let line = div().mx(px(8.0)).mt(px(6.0)).pt(px(5.0)).border_t_1();
            line.border_color(rgba(p.border)).child(button)
        };
        column()
            .id("column-choices")
            .overflow_y_scroll()
            .min_w(px(230.0))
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
            .children(choices.into_iter().map(|choice| self.choice(choice)))
            .child(reset(
                "reset-columns",
                "Reset visible columns",
                GridMessage::ResetColumns,
            ))
            .child(reset(
                "reset-widths",
                "Reset column widths",
                GridMessage::ResetWidths,
            ))
    }

    fn choice(&self, choice: Choice) -> impl IntoElement {
        let name = choice.name;
        let shift = |id: &'static str, label: &'static str, tip, enabled: bool, later| {
            let (send, name) = (self.send.clone(), name.clone());
            let button = Button::new(id).ghost().xsmall().compact().label(label);
            button
                .tooltip(tip)
                .disabled(!enabled)
                .on_click(move |_, _, cx| {
                    let name = name.clone();
                    send(GridMessage::Shift { name, later }, cx);
                })
        };
        let (send, toggled) = (self.send.clone(), name.clone());
        let check = Checkbox::new("shown")
            .small()
            .label(name.clone())
            .checked(choice.is_shown)
            .disabled(!choice.can_hide)
            .on_change(move |on, _, cx| send(GridMessage::Show(toggled.clone(), *on), cx));
        row()
            .id(SharedString::from(format!("column-{name}")))
            .flex_none()
            .h(px(31.0))
            .pl(px(12.0))
            .pr(px(6.0))
            .child(div().flex_1().child(check))
            .child(shift(
                "up",
                "↑",
                "Move column earlier",
                choice.can_move_up,
                false,
            ))
            .child(shift(
                "down",
                "↓",
                "Move column later",
                choice.can_move_down,
                true,
            ))
    }
}

/// How wide all columns are.
pub fn width(shown: &[Shown]) -> Pixels {
    table::START + px(shown.iter().map(|shown| shown.width).sum())
}

/// Puts what is in a cell into its column.
pub fn place(shown: &Shown, content: Div) -> Stateful<Div> {
    content
        .id(shown.index)
        .role(Role::Cell)
        .flex_none()
        .w(px(shown.width))
        .px(CELL_PADDING)
        .when(shown.is_number, |this| this.text_right())
}

/// The cell with a text, which says all of it if the column is too narrow.
pub fn text(shown: &Shown, view: &CellView, cx: &App) -> Stateful<Div> {
    let is_cut = grid::text_width(&view.text, view.dot.is_some()) > shown.width;
    let tip = is_cut.then(|| view.text.clone());
    place(shown, table::cell(view, cx).truncate())
        .when_some(tip, |this, tip| this.tooltip(hint(tip)))
}

/// A column that is being resized with the mouse.
struct ColumnDrag {
    name: String,
    start_x: Pixels,
    start_width: f32,
    moved: bool,
}

/// Covers the window while a column is resized, so that the mouse can leave the
/// narrow handle.
pub struct Resizing {
    send: Send,
    drag: Option<ColumnDrag>,
}

impl Resizing {
    fn finish(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.drag.take().is_some_and(|drag| drag.moved) {
            let send = self.send.clone();
            cx.defer(move |cx| send(GridMessage::SaveWidths, cx));
        }
        cx.notify();
    }

    fn drag(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.drag else { return };
        let width = drag.start_width + f32::from(event.position.x - drag.start_x);
        drag.moved = true;
        let message = GridMessage::SetWidth(drag.name.clone(), width.round() as i32);
        let send = self.send.clone();
        cx.defer(move |cx| send(message, cx));
    }
}

impl Render for Resizing {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        let cover = self.drag.is_some().then(|| {
            let cover = div()
                .w(size.width)
                .h(size.height)
                .occlude()
                .cursor_col_resize()
                .on_mouse_move(cx.listener(Self::drag))
                .on_mouse_up(MouseButton::Left, cx.listener(Self::finish))
                .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish));
            deferred(anchored().position(Point::default()).child(cover))
        });
        div().absolute().children(cover)
    }
}
