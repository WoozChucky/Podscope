//! The pages and prompts in the title bar, and dragging pages there.

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::main_window::WindowMessage as W;
use podscope_core::navigation::{
    can_fill_empty_slot, empty_slot_label, shows_empty_slot, HotbarCommand, NEXT_BANK,
    PREVIOUS_BANK, REMOVE_FROM_HOTBAR,
};
use podscope_core::page::Page;

use crate::cluster_menu::item;
use crate::frame::Main;
use crate::theme::colors;
use crate::widgets::{button, focus_line, hint, row, sends};

/// A page on its way to the hotbar.
struct DraggedPage(Page);

/// What is at the mouse during that.
pub struct Preview(pub SharedString);

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        div()
            .px(px(8.0))
            .py(px(3.0))
            .bg(rgba(p.bg_primary))
            .border_1()
            .border_color(rgba(p.accent))
            .rounded(cx.theme().radius)
            .text_size(px(12.0))
            .text_color(rgba(p.text_accent))
            .child(self.0.clone())
    }
}

/// The last preview. It is there for as long as the drag.
struct LastPreview(WeakEntity<Preview>);

impl Global for LastPreview {}

/// Lets the user drag `page` from this element to the hotbar.
pub fn draggable<E: StatefulInteractiveElement>(element: E, page: &Page) -> E {
    element.on_drag(DraggedPage(page.clone()), |dragged, _, _, cx| {
        let preview = cx.new(|_| Preview(dragged.0.title().into()));
        cx.set_global(LastPreview(preview.downgrade()));
        // Every place that takes the page is to be seen.
        cx.refresh_windows();
        preview
    })
}

/// Whether a page is being dragged.
pub fn is_dragging(cx: &App) -> bool {
    let last = cx.try_global::<LastPreview>();
    cx.has_active_drag() && last.is_some_and(|last| last.0.upgrade().is_some())
}

/// Takes a dragged page at this place of the hotbar.
fn takes_page(element: Stateful<Div>, main: &Main, place: usize, cx: &App) -> Stateful<Div> {
    let p = colors(cx);
    let main = main.clone();
    element
        .drag_over::<DraggedPage>(|style, _, _, _| {
            style.border_color(rgba(p.accent)).bg(rgba(p.active_bg))
        })
        .on_drop(move |dragged: &DraggedPage, _, cx| {
            let message = W::PlaceInHotbar(place, dragged.0.clone());
            main.update(cx, |main, cx| main.send(message, cx));
            cx.refresh_windows();
        })
}

/// What all places have in common.
fn place(id: String, label: String, cx: &App) -> Stateful<Div> {
    let p = colors(cx);
    row()
        .id(SharedString::from(id))
        .role(Role::Button)
        .aria_label(label.clone())
        .tooltip(hint(label))
        .flex_none()
        .h(px(26.0))
        .bg(rgba(p.bg_primary))
        .border_1()
        .rounded(cx.theme().radius)
        .text_size(px(11.0))
        // Otherwise the title bar moves the window.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

fn pin(main: &Main, slot: usize, command: HotbarCommand, cx: &App) -> AnyElement {
    let p = colors(cx);
    let is_missing = command.is_missing();
    let pin = place(format!("hotbar-{slot}"), command.tip(), cx)
        .gap(px(5.0))
        .max_w(px(120.0))
        .px(px(7.0))
        .border_color(rgba(p.border_faint))
        .text_color(rgba(p.text_secondary));
    let pin = takes_page(pin, main, slot, cx);
    let pin = match &command.page {
        Some(page) => draggable(pin, page),
        None => pin,
    };
    let pin = pin
        .child(div().flex_none().child(command.icon))
        .child(div().truncate().child(command.label.clone()));
    let used = command.clone();
    let pin = match is_missing {
        false => pin
            .tab_index(0)
            .cursor_pointer()
            .hover(|style| {
                let style = style.bg(rgba(p.hover)).border_color(rgba(p.accent));
                style.text_color(rgba(p.text_accent))
            })
            .focus_visible(|style| style.shadow(focus_line(p)))
            .on_click(uses(main, used)),
        true => pin.opacity(0.5).cursor_default(),
    };
    let main = main.clone();
    pin.test_support()
        .context_menu(move |menu, _, _| {
            let menu = match command.use_label() {
                Some(label) => {
                    let used = uses(&main, command.clone());
                    menu.item(PopupMenuItem::new(label).on_click(used))
                }
                None => menu,
            };
            let key = command.key.clone();
            item(menu, &main, REMOVE_FROM_HOTBAR, move || {
                W::TogglePin(key.clone())
            })
        })
        .into_any_element()
}

/// Opens the page of the command or runs its prompt.
fn uses(main: &Main, command: HotbarCommand) -> impl Fn(&ClickEvent, &mut Window, &mut App) {
    let main = main.clone();
    move |_, _, cx| {
        if let Some(message) = command.message() {
            main.update(cx, |main, cx| main.send(message, cx));
        }
    }
}

/// A place without anything. A click puts the open page there.
fn empty(main: &Main, slot: usize, cx: &App) -> AnyElement {
    let p = colors(cx);
    let model = main.read(cx).model();
    let page = model.page().cloned();
    let title = page.as_ref().map(Page::title);
    let (is_pinned, is_dragging) = (model.is_page_pinned(), is_dragging(cx));
    let label = empty_slot_label(title.as_deref(), is_pinned);
    let (border, bg, text) = match is_dragging {
        true => (p.accent, p.active_bg, p.accent),
        false => (p.border_faint, p.bg_primary, p.text_dimmed),
    };
    let slot_id = format!("hotbar-empty-{slot}");
    let slot_view = place(slot_id, label, cx)
        .w(px(28.0))
        .justify_center()
        .border_dashed()
        .border_color(rgba(border))
        .bg(rgba(bg))
        .text_color(rgba(text))
        .child("+");
    let slot_view = takes_page(slot_view, main, slot, cx);
    let can_fill = can_fill_empty_slot(page.is_some(), is_pinned, is_dragging);
    match page.filter(|_| can_fill) {
        Some(page) => slot_view
            .tab_index(0)
            .cursor_pointer()
            .hover(|style| {
                let style = style.bg(rgba(p.hover)).border_color(rgba(p.accent));
                style.text_color(rgba(p.text_accent))
            })
            .focus_visible(|style| style.shadow(focus_line(p)))
            .on_click(sends(main, move || W::PlaceInHotbar(slot, page.clone()))),
        None => slot_view
            .when(!can_fill, |this| this.opacity(0.5))
            .cursor_default(),
    }
    .test_support()
    .into_any_element()
}

/// Goes to another page of the hotbar.
fn bank_button(
    main: &Main,
    label: &'static str,
    tip: &'static str,
    bank: Option<usize>,
) -> impl IntoElement {
    button(tip, label)
        .ghost()
        .with_size(px(22.0))
        .accessibility_label(tip)
        .tooltip(tip)
        .disabled(bank.is_none())
        .on_click(sends(main, move || {
            W::ShowHotbarBank(bank.unwrap_or_default())
        }))
}

pub fn draw(main: &Main, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let model = main.read(cx).model();
    let (bank, banks) = (model.hotbar_bank(), model.hotbar_banks());
    let commands = model.hotbar_commands();
    let is_dragging = is_dragging(cx);
    let places = commands
        .iter()
        .enumerate()
        .filter_map(|(slot, command)| match command {
            Some(command) => Some(pin(main, slot, command.clone(), cx)),
            None => shows_empty_slot(&commands, slot, is_dragging).then(|| empty(main, slot, cx)),
        });
    let places: Vec<_> = places.collect();
    let before = (banks > 1).then(|| bank_button(main, "‹", PREVIOUS_BANK, bank.checked_sub(1)));
    let after = (banks > 1).then(|| {
        let next = Some(bank + 1).filter(|next| *next < banks);
        let label = div()
            .flex_none()
            .text_size(px(10.0))
            .text_color(rgba(p.text_dimmed));
        row()
            .flex_none()
            .gap(px(4.0))
            .child(label.child(format!("{}/{banks}", bank + 1)))
            .child(bank_button(main, "›", NEXT_BANK, next))
    });
    row()
        .id("hotbar")
        .role(Role::Toolbar)
        .aria_label("Hotbar")
        .min_w_0()
        .max_w(px(340.0))
        .overflow_x_scroll()
        .gap(px(4.0))
        .children(before)
        .children(places)
        .children(after)
}
