//! The palette: searches the pages and clusters and runs what is chosen.

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{ActiveTheme, Disableable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::main_window::WindowMessage as W;
use podscope_core::palette::{
    page_key, PaletteMessage as P, PaletteRow, ShortcutEdit, KEYS, NO_MATCHES, PLACEHOLDER,
    SHORTCUT_HELP, SHORTCUT_PLACEHOLDER,
};

use crate::dialogs::{cancel_button, text, Modal};
use crate::frame::Main;
use crate::hotbar;
use crate::theme::colors;
use crate::widgets::{button, column, cover, key, over_all, row, sends};

const ROW_HEIGHT: Pixels = px(33.0);
const MAX_HEIGHT: Pixels = px(340.0);

/// The palette while it is open.
pub struct PaletteView {
    main: Main,
    field: Entity<InputState>,
    list: UniformListScrollHandle,
    rows: Vec<PaletteRow>,
    /// What had the focus before.
    before: Option<FocusHandle>,
    _subscriptions: [Subscription; 3],
}

impl PaletteView {
    pub fn new(main: Main, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let before = window.focused(cx);
        let field = cx.new(|cx| InputState::new(window, cx).placeholder(PLACEHOLDER));
        field.focus_handle(cx).focus(window, cx);
        let this = cx.weak_entity();
        let own = window.window_handle();
        let _subscriptions = [
            cx.observe(&main, |this, _, cx| this.read(cx)),
            cx.subscribe(&field, |this, field, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = field.read(cx).value().to_string();
                    this.send(P::Search(text), cx);
                    this.list.scroll_to_item(0, ScrollStrategy::Top);
                }
            }),
            // The field has a use of its own for some of these keys.
            cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle() != own || event.keystroke.modifiers.modified() {
                    return;
                }
                let key = event.keystroke.key.as_str();
                let used = this.update(cx, |this, cx| this.press(key, window, cx));
                if used.unwrap_or(false) {
                    cx.stop_propagation();
                }
            }),
        ];
        let mut view = Self {
            main,
            field,
            list: UniformListScrollHandle::new(),
            rows: Vec::new(),
            before,
            _subscriptions,
        };
        view.read(cx);
        view
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        self.rows = self.main.read(cx).model().palette_rows();
        cx.notify();
    }

    fn send(&self, message: P, cx: &mut Context<Self>) {
        let message = W::InPalette(message);
        self.main.update(cx, |main, cx| main.send(message, cx));
    }

    /// Whether the palette has a use for this key.
    fn press(&mut self, key: &str, window: &Window, cx: &mut Context<Self>) -> bool {
        let palette = self.main.read(cx).model().palette.as_ref();
        // The dialog for a shortcut takes its keys itself.
        if palette.is_none_or(|palette| palette.editing.is_some()) {
            return false;
        }
        let is_typing = self.field.focus_handle(cx).is_focused(window);
        match key {
            "escape" => self
                .main
                .update(cx, |main, cx| main.send(W::Palette(false), cx)),
            "down" => self.step(P::SelectNext, cx),
            "up" => self.step(P::SelectPrevious, cx),
            // It is for the button that has the focus, if one has it.
            "enter" if is_typing => self.send(P::RunSelected, cx),
            _ => return false,
        }
        true
    }

    /// Moves the selection and keeps it in sight.
    fn step(&mut self, message: P, cx: &mut Context<Self>) {
        self.send(message, cx);
        let rows = self.main.read(cx).model().palette_rows();
        if let Some(place) = rows.iter().position(|row| row.is_selected) {
            self.list.scroll_to_item(place, ScrollStrategy::Nearest);
        }
    }

    /// What had the focus before the palette, to give it back.
    pub fn before(&self) -> Option<FocusHandle> {
        self.before.clone()
    }

    /// A small button in a row. It is there for every row, but only seen where
    /// it is of use.
    fn tool(
        &self,
        id: &'static str,
        label: impl IntoElement,
        tip: SharedString,
        (is_on, color): (bool, u32),
        is_seen: bool,
        cx: &App,
    ) -> Button {
        let p = colors(cx);
        let look = ButtonCustomVariant::new(cx)
            .foreground(rgba(if is_on { color } else { p.text_dimmed }).into())
            .hover_foreground(rgba(color).into());
        Button::new(id)
            .custom(look)
            .h(px(24.0))
            .min_w(px(25.0))
            .px(px(4.0))
            .text_size(px(13.0))
            .accessibility_label(tip.clone())
            .tooltip(tip)
            .when(!is_seen, |this| this.opacity(0.0))
            .child(label)
    }

    fn row(&self, place: usize, item: &PaletteRow, cx: &Context<Self>) -> AnyElement {
        let p = colors(cx);
        let kind = item.item.kind.clone();
        let is_selected = item.is_selected;
        let pin = item.page.as_ref().map(|page| {
            let (key, is_on) = (page_key(page), item.is_pinned);
            let label = if is_on { "★" } else { "☆" };
            let is_seen = is_on || is_selected;
            self.tool(
                "pin",
                label,
                item.pin_tip().into(),
                (is_on, p.notice),
                is_seen,
                cx,
            )
            .on_click(sends(&self.main, move || W::TogglePin(key.clone())))
        });
        let shortcut = match &item.shortcut {
            Some(shortcut) => key(shortcut.clone(), cx).into_any_element(),
            None => div().child("⌨").into_any_element(),
        };
        let is_on = item.shortcut.is_some();
        let shortcut = self
            .tool(
                "shortcut",
                shortcut,
                item.shortcut_tip().into(),
                (is_on, p.accent),
                is_on || is_selected,
                cx,
            )
            .on_click(sends(&self.main, move || {
                W::InPalette(P::EditShortcut(place))
            }));
        let entry = row()
            .id(("palette", place))
            .role(Role::ListBoxOption)
            .aria_label(item.item.label.clone())
            .aria_selected(is_selected)
            .h(ROW_HEIGHT)
            .w_full()
            .gap(px(10.0))
            .px(px(14.0))
            .text_size(px(13.0))
            .text_color(rgba(p.text_secondary))
            .cursor_pointer()
            .when(is_selected, |this| {
                this.bg(rgba(p.active_bg)).text_color(rgba(p.text_primary))
            })
            // Rows that move below a mouse that rests are not chosen by it.
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if !is_selected {
                    this.send(P::Select(place), cx);
                }
            }))
            .on_click(sends(&self.main, move || W::Run(kind.clone())))
            .child(
                div()
                    .flex_none()
                    .w(px(18.0))
                    .text_center()
                    .text_color(rgba(p.text_dimmed))
                    .child(item.item.icon),
            )
            .child(div().flex_1().truncate().child(item.item.label.clone()))
            .children(pin)
            .child(shortcut);
        match &item.page {
            Some(page) => hotbar::draggable(entry, page),
            None => entry,
        }
        .test_support()
        .into_any_element()
    }

    fn rows_in(&self, range: Range<usize>, cx: &Context<Self>) -> Vec<AnyElement> {
        let rows = range.filter_map(|place| Some((place, self.rows.get(place)?)));
        rows.map(|(place, row)| self.row(place, row, cx)).collect()
    }

    fn results(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = colors(cx);
        if self.rows.is_empty() {
            return div()
                .p(px(14.0))
                .text_size(px(13.0))
                .text_center()
                .text_color(rgba(p.text_dimmed))
                .child(NO_MATCHES)
                .into_any_element();
        }
        let count = self.rows.len();
        let height = (ROW_HEIGHT * count as f32).min(MAX_HEIGHT);
        let rows = cx.processor(|this, range, _, cx| this.rows_in(range, cx));
        div()
            .id("palette-results")
            .role(Role::ListBox)
            .relative()
            .my(px(6.0))
            .h(height)
            .child(
                uniform_list("palette-rows", count, rows)
                    .track_scroll(&self.list)
                    .size_full(),
            )
            .child(Scrollbar::vertical(&self.list))
            .into_any_element()
    }

    /// Asks for the shortcut of a command. [`crate::keys`] tells what is
    /// pressed.
    fn shortcut_dialog(
        &self,
        edit: ShortcutEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = colors(cx);
        let has_shortcut = self.main.read(cx).model().has_shortcut(&edit);
        let main = self.main.clone();
        let cancel: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
            let cancel = W::InPalette(P::CancelShortcut);
            main.update(cx, |main, cx| main.send(cancel, cx));
        });
        let is_empty = edit.shortcut.is_empty();
        let (shown, color) = match is_empty {
            true => (SHORTCUT_PLACEHOLDER.to_string(), p.text_dimmed),
            false => (edit.shortcut.clone(), p.text_accent),
        };
        let pressed = row()
            .id("shortcut-pressed")
            .test_support()
            .role(Role::Status)
            .aria_label(shown.clone())
            .h(px(34.0))
            .mt(px(12.0))
            .px(px(10.0))
            .bg(rgba(p.bg_main))
            .border_1()
            .border_color(rgba(p.accent))
            .rounded(cx.theme().radius)
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(px(13.0))
            .text_color(rgba(color))
            .child(shown);
        let send = |message: fn() -> P| sends(&self.main, move || W::InPalette(message()));
        let mut buttons = Vec::new();
        if has_shortcut {
            let remove = button("remove-shortcut", "Remove").danger().outline();
            buttons.push(
                remove
                    .on_click(send(|| P::RemoveShortcut))
                    .into_any_element(),
            );
        }
        buttons.push(cancel_button(&cancel));
        buttons.push(
            button("save-shortcut", "Save shortcut")
                .primary()
                .disabled(is_empty)
                .on_click(send(|| P::SaveShortcut))
                .into_any_element(),
        );
        let modal = Modal {
            id: "shortcut-dialog",
            title: edit.title().into(),
            width: 420.0,
            cancel,
            focus: None,
        };
        modal.draw(text(SHORTCUT_HELP, cx).child(pressed), buttons, window, cx)
    }
}

impl Render for PaletteView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let palette = self.main.read(cx).model().palette.as_ref();
        let editing = palette.and_then(|palette| palette.editing.clone());
        let editing = editing.map(|edit| self.shortcut_dialog(edit, window, cx));
        let keys = KEYS.into_iter().map(|(keys, what)| {
            row()
                .gap(px(4.0))
                .child(key(keys, cx))
                .child(what)
                .into_any_element()
        });
        let keys: Vec<_> = keys.collect();
        let width = px(560.0).min(window.viewport_size().width - px(40.0));
        let panel = column()
            .id("palette-panel")
            .occlude()
            .absolute()
            .top(px(80.0))
            .left((window.viewport_size().width - width) / 2.0)
            .w(width)
            .overflow_hidden()
            .bg(rgba(p.bg_primary))
            .border_1()
            .border_color(rgba(p.border))
            .rounded(px(6.0))
            .shadow_lg()
            .text_color(rgba(p.text_primary))
            // A press here does not close it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                row()
                    .h(px(42.0))
                    .px(px(4.0))
                    .border_b_1()
                    .border_color(rgba(p.border))
                    .child(
                        Input::new(&self.field)
                            .appearance(false)
                            .aria_label(PLACEHOLDER)
                            .text_size(px(14.0)),
                    ),
            )
            .child(self.results(cx))
            .child(
                row()
                    .gap(px(12.0))
                    .px(px(14.0))
                    .py(px(6.0))
                    .border_t_1()
                    .border_color(rgba(p.border))
                    .text_size(px(11.0))
                    .text_color(rgba(p.text_dimmed))
                    .children(keys),
            );
        // A page can be dragged from here to the title bar.
        let content = match hotbar::is_dragging(cx) {
            true => div().child(panel),
            false => {
                let main = self.main.clone();
                let close = move |cx: &mut App| {
                    main.update(cx, |main, cx| main.send(W::Palette(false), cx));
                };
                div().child(cover("palette-cover", 0x00000055, close, window).child(panel))
            }
        };
        div().child(over_all(content)).children(editing)
    }
}
