//! What the tables of the pages have in common: a head above rows of one
//! height, of which only those in view are drawn, and the keys to walk through
//! them.

use std::rc::Rc;

use gpui_kit::base::{layer_priority, TestSupportExt, POPUP_PRIORITY};
use gpui_kit::component::menu::{PopupMenu, ShowContextMenu};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::rows::CellView;

use crate::theme::colors;
use crate::widgets::{class_color, column, dot, focus_line, row};

pub const ROW_HEIGHT: Pixels = px(35.0);
pub const HEADER_HEIGHT: Pixels = px(36.0);
/// Left and right of the text of a cell.
const CELL_PADDING: Pixels = px(12.0);

/// The rows of a table, as they are scrolled and focused.
pub struct Rows {
    down: UniformListScrollHandle,
    across: ScrollHandle,
    /// The row that a key went to. It has the focus even if it was not drawn
    /// before, which the focus of the rows themselves could not do.
    at: Option<SharedString>,
    focus: FocusHandle,
    menu: Entity<RowMenu>,
}

impl Rows {
    pub fn new(cx: &mut App) -> Self {
        Self {
            down: UniformListScrollHandle::new(),
            across: ScrollHandle::new(),
            at: None,
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            menu: cx.new(|_| RowMenu::default()),
        }
    }

    /// The table. `width` is what it needs, and `empty` is there instead of rows.
    pub fn draw(
        &self,
        title: impl Into<SharedString>,
        width: Pixels,
        header: impl IntoElement,
        count: usize,
        rows: UniformList,
        empty: Option<AnyElement>,
    ) -> impl IntoElement {
        let table = column()
            .h_full()
            .min_w_full()
            .w(width)
            .child(header)
            .child(rows.track_scroll(&self.down).flex_1().min_h_0());
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("table")
                    .role(Role::Table)
                    .aria_label(title)
                    .aria_row_count(count)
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
                    .child(Scrollbar::vertical(&self.down)),
            )
            .child(Scrollbar::horizontal(&self.across))
            .child(self.menu.clone())
    }

    /// A row without its cells.
    pub fn line(
        &self,
        id: SharedString,
        name: String,
        place: usize,
        selected: bool,
        cx: &App,
    ) -> impl StatefulInteractiveElement + ParentElement + Styled + Element + use<> {
        let p = colors(cx);
        let background = match (selected, place % 2) {
            (true, _) => Some(p.selected),
            (false, 1) => Some(p.stripe),
            _ => None,
        };
        let line = row()
            .id(id.clone())
            .test_support()
            .role(Role::Row)
            .aria_label(name)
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
            .focus_visible(|style| style.shadow(focus_line(p)));
        match self.at == Some(id) {
            true => line.track_focus(&self.focus),
            false => line.tab_index(0),
        }
    }

    /// Gives a row its menu, which a right click or Shift+F10 opens.
    pub fn with_menu<E: InteractiveElement>(
        &self,
        line: E,
        place: usize,
        fill: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> E {
        let (menu, fill) = (self.menu.clone(), Rc::new(fill));
        let open = move |at: Point<Pixels>, window: &mut Window, cx: &mut App| {
            let (menu, fill) = (menu.clone(), fill.clone());
            // A menu that was open sees the same click and closes first.
            window.defer(cx, move |window, cx| {
                let filled =
                    PopupMenu::build(window, cx, |menu, window, cx| fill(menu, window, cx));
                if !filled.read(cx).is_empty() {
                    menu.update(cx, |menu, cx| menu.open(filled, at, window, cx));
                }
            });
        };
        let (clicked, down) = (open.clone(), self.down.clone());
        line.on_mouse_down(MouseButton::Right, move |event, window, cx| {
            cx.stop_propagation();
            clicked(event.position, window, cx);
        })
        .on_action(move |_: &ShowContextMenu, window, cx| {
            let list = down.0.borrow().base_handle.clone();
            let bottom = list.bounds().top() + list.offset().y + ROW_HEIGHT * (place + 1) as f32;
            open(point(list.bounds().left(), bottom), window, cx);
        })
    }

    /// The row that a key leads to from the one at `place`.
    pub fn next(&self, event: &KeyDownEvent, place: usize, count: usize) -> Option<usize> {
        if event.keystroke.modifiers.modified() {
            return None;
        }
        let shown = self.down.0.borrow().last_item_size;
        let shown = shown.map_or(0.0, |size| size.item.height / ROW_HEIGHT);
        // One row stays in view, to see where one is.
        let page = (shown as usize).saturating_sub(1).max(1);
        let last = count.checked_sub(1)?;
        let next = match event.keystroke.key.as_str() {
            "up" => place.saturating_sub(1),
            "down" => place + 1,
            "pageup" => place.saturating_sub(page),
            "pagedown" => place + page,
            "home" => 0,
            "end" => last,
            _ => return None,
        };
        Some(next.min(last))
    }

    /// Moves the focus to a row and brings it into view.
    pub fn go_to(&mut self, place: usize, id: SharedString, window: &mut Window, cx: &mut App) {
        self.at = Some(id);
        self.focus.focus(window, cx);
        self.down.scroll_to_item(place, ScrollStrategy::Nearest);
    }
}

/// The open menu of a row. It belongs to the table, because the menu that GPUI
/// gives an element is gone as soon as that moves, and rows do when others
/// come and go.
#[derive(Default)]
struct RowMenu(Option<OpenMenu>);

struct OpenMenu {
    menu: Entity<PopupMenu>,
    at: Point<Pixels>,
    /// What had the focus before.
    before: Option<FocusHandle>,
    _closes: Subscription,
}

impl RowMenu {
    fn open(
        &mut self,
        menu: Entity<PopupMenu>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = window.focused(cx);
        menu.focus_handle(cx).focus(window, cx);
        self.0 = Some(OpenMenu {
            at,
            before,
            _closes: cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, window, cx| {
                this.close(window, cx);
            }),
            menu,
        });
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.0.take() else {
            return;
        };
        // What was chosen may have taken the focus, like a dialog.
        let has_focus = open.menu.focus_handle(cx).contains_focused(window, cx);
        if let Some(before) = open.before.filter(|_| has_focus) {
            before.focus(window, cx);
        }
        cx.notify();
    }
}

impl Render for RowMenu {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        // What is behind the menu does not scroll.
        let behind = div().w(size.width).h(size.height);
        let behind = behind.on_scroll(|_, _, cx| cx.stop_propagation());
        let menu = self.0.as_ref().map(|open| {
            let menu = anchored()
                .position(open.at)
                .snap_to_window_with_margin(px(8.0))
                .child(open.menu.clone());
            deferred(
                anchored()
                    .position(Point::default())
                    .child(behind.child(menu)),
            )
            .with_priority(layer_priority(POPUP_PRIORITY))
        });
        div().absolute().children(menu)
    }
}

/// The head of a table without its cells.
pub fn head(cx: &App) -> Stateful<Div> {
    let p = colors(cx);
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
}

/// The columns of a table that nobody can change: as wide as what is in them,
/// and what is left over is shared.
pub struct Columns {
    /// Columns that come before the others on every page of its kind.
    first: &'static [&'static str],
    names: &'static [&'static str],
    widths: Vec<Pixels>,
}

impl Columns {
    /// `rows` are the texts of the cells.
    pub fn fit<'a, R: IntoIterator<Item = &'a str>>(
        first: &'static [&'static str],
        names: &'static [&'static str],
        rows: impl IntoIterator<Item = R>,
    ) -> Self {
        // Capitals are wider.
        let heads = first.iter().chain(names);
        let mut chars: Vec<f32> = heads
            .map(|name| name.chars().count() as f32 * 1.15)
            .collect();
        for cells in rows {
            for (longest, text) in chars.iter_mut().zip(cells) {
                *longest = longest.max(text.chars().count() as f32);
            }
        }
        let width = |chars: f32| px((chars * 7.2).min(340.0)) + CELL_PADDING * 2.0;
        Self {
            first,
            names,
            widths: chars.into_iter().map(width).collect(),
        }
    }

    pub fn width(&self) -> Pixels {
        self.widths.iter().fold(px(0.0), |sum, width| sum + *width)
    }

    /// Makes cells of these, which are those of a row in their order.
    pub fn cells(&self, cells: impl IntoIterator<Item = Div>) -> Vec<AnyElement> {
        let cells = cells.into_iter().zip(&self.widths);
        let cells = cells.enumerate().map(|(place, (cell, width))| {
            cell.id(place)
                .role(Role::Cell)
                .w(*width)
                // In proportion, so that a head is as wide as its cells.
                .flex_grow(f32::from(*width))
                .flex_shrink(1.0)
                .min_w_0()
                .px(CELL_PADDING)
                .into_any_element()
        });
        cells.collect()
    }

    pub fn heads(&self) -> Vec<AnyElement> {
        let names = self.first.iter().chain(self.names);
        self.cells(names.map(|name| div().truncate().child(name.to_uppercase())))
    }
}

/// What is in a cell, with a dot before it if it has a state.
pub fn cell(view: &CellView, cx: &App) -> Div {
    let p = colors(cx);
    let text = div()
        .truncate()
        .when_some(class_color(view.class, p), |this, color| {
            this.text_color(color)
        })
        .when(view.class.split(' ').any(|class| class == "mono"), |this| {
            let mono = cx.theme().mono_font_family.clone();
            this.font_family(mono).text_size(px(12.0))
        })
        .child(view.text.clone());
    match view.dot {
        Some(class) => row().gap(px(8.0)).child(dot(class, p)).child(text),
        None => text,
    }
}

/// A short text where the rows would be.
pub fn nothing(icon: &'static str, text: String, cx: &App) -> AnyElement {
    let p = colors(cx);
    column()
        .id("empty")
        .test_support()
        .role(Role::Status)
        .aria_label(text.clone())
        .items_center()
        .p(px(40.0))
        .text_color(rgba(p.text_dimmed))
        .child(div().text_size(px(34.0)).mb(px(12.0)).child(icon))
        .child(text)
        .into_any_element()
}

/// What went wrong or was done, above the table.
pub fn bands(bands: Vec<Stateful<Div>>) -> Option<Div> {
    let place = column().flex_none().gap(px(12.0)).px(px(16.0)).py(px(12.0));
    (!bands.is_empty()).then(|| place.children(bands.into_iter().map(|band| band.test_support())))
}
