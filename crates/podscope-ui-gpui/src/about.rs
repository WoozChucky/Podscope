//! The About window, and the card about a new version.

use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::radio::Radio;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::interface::{self, Interface};
use podscope_core::page::Page;
use podscope_core::update_view::{
    self, Interfaces, Offer, State, UpdateMessage as U, UpdateRequest, Updates,
};
use podscope_core::{copy_files, debug_container, links};

use crate::dialogs::{text, Modal};
use crate::frame::Main;
use crate::part::Part;
use crate::theme::colors;
use crate::widgets::{button, column, outcome, row, Secondary};

pub type Update = Entity<Part<Updates>>;

/// Starts to look for updates, if the user wants that.
pub fn updates(model: Updates, main: &Main, cx: &mut App) -> Update {
    let main = main.downgrade();
    let on_request = move |updates: &mut Part<Updates>, request, cx: &mut Context<_>| match request
    {
        UpdateRequest::Install(installer) => {
            // The installer ends Podscope at once.
            debug_container::end_all();
            copy_files::end_copies_from_pods();
            if let Some(problem) = installer.run() {
                updates.send(U::Failed(problem), cx);
            }
        }
        UpdateRequest::Restart(interface) => {
            let main = main.upgrade();
            let page = main.and_then(|main| main.read(cx).model().page().cloned());
            match start(interface, &page.unwrap_or(Page::Overview)) {
                Ok(()) => cx.quit(),
                Err(text) => updates.send(U::NotRestarted(text), cx),
            }
        }
        UpdateRequest::OpenUrl(url) => cx.open_url(url),
    };
    cx.new(|cx| Part::new(model, on_request, cx))
}

fn sends(
    updates: &Update,
    message: impl Fn() -> U + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let updates = updates.clone();
    move |_, _, cx| updates.update(cx, |updates, cx| updates.send(message(), cx))
}

/// What is new, to open.
fn notes(notes: String, window: &mut Window, cx: &mut App) -> impl IntoElement {
    let is_open = window.use_keyed_state("notes-open", cx, |_, _| false);
    let is_shown = *is_open.read(cx);
    let caret = if is_shown { "▾" } else { "▸" };
    let toggle = button("notes", format!("{caret} {}", update_view::NOTES))
        .ghost()
        .xsmall()
        .on_click(move |_, _, cx| {
            is_open.update(cx, |is_open, cx| {
                *is_open = !*is_open;
                cx.notify();
            });
        });
    let height = window.viewport_size().height * 0.3;
    column()
        .items_start()
        .mt(px(8.0))
        .child(toggle)
        .when(is_shown, |this| {
            this.child(
                div()
                    .id("notes-text")
                    .w_full()
                    .max_h(height)
                    .mt(px(6.0))
                    .overflow_y_scroll()
                    .child(TextView::markdown("notes-markdown", notes).selectable(true)),
            )
        })
}

/// What there is to say and do about the update that was found.
fn offer(updates: &Update, window: &mut Window, cx: &mut App) -> Option<Div> {
    let p = colors(cx);
    let say = |text: String| {
        div()
            .mt(px(6.0))
            .text_color(rgba(p.text_secondary))
            .child(text)
    };
    let (version, news, error) = match updates.read(cx).model().offer()? {
        Offer::Downloading(text) => return Some(div().child(say(text))),
        Offer::Ready {
            version,
            notes,
            error,
        } => (version, notes, error),
    };
    let buttons = row()
        .flex_wrap()
        .gap(px(8.0))
        .mt(px(12.0))
        .child(
            button("install", update_view::INSTALL)
                .primary()
                .on_click(sends(updates, || U::Install)),
        )
        .child(
            button("snooze", update_view::SNOOZE)
                .secondary()
                .tooltip(update_view::SNOOZE_TIP)
                .on_click(sends(updates, || U::Snooze)),
        )
        .child(
            button("skip", update_view::SKIP)
                .secondary()
                .tooltip(update_view::skip_tip(&version))
                .on_click(sends(updates, || U::Skip)),
        );
    let news = news.map(|text| notes(text, window, cx).into_any_element());
    Some(
        column()
            .child(say(update_view::install_text()))
            .children(news)
            .children(error.map(|text| outcome("update-error", false, text, cx).mt(px(10.0))))
            .child(buttons),
    )
}

/// The card in the corner, if there is something to tell.
pub fn card(updates: &Update, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let title = updates.read(cx).model().card_title()?;
    let offer = offer(updates, window, cx);
    let p = colors(cx);
    let close = Button::new("close-update")
        .ghost()
        .with_size(px(18.0))
        .label("✕")
        .text_size(px(10.0))
        .accessibility_label(update_view::CLOSE_CARD)
        .tooltip(update_view::CLOSE_CARD)
        .on_click(sends(updates, || U::CloseCard));
    let title_text = div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgba(p.text_accent))
        .child(title.clone());
    let card = column()
        .id("update-card")
        .test_support()
        .role(Role::Status)
        .aria_label(title)
        .occlude()
        .absolute()
        .right(px(16.0))
        .bottom(px(36.0))
        .w(px(400.0))
        .px(px(14.0))
        .py(px(12.0))
        .bg(rgba(p.bg_primary))
        .border_1()
        .border_l_3()
        .border_color(rgba(p.border))
        .rounded(cx.theme().radius)
        .shadow_lg()
        .text_size(px(12.5))
        .child(
            row()
                .justify_between()
                .gap(px(12.0))
                .child(title_text)
                .child(close),
        )
        .children(offer);
    Some(card.into_any_element())
}

/// The interfaces to choose from, and the restart that this takes.
fn interface_choice(updates: &Update, interfaces: Interfaces, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let choices = Interface::ALL.into_iter().map(|which| {
        let radio = Radio::new(which.name())
            .label(interface::label(which))
            .accessibility_label(interface::full_label(which))
            .small()
            .checked(interfaces.chosen == which);
        let updates = updates.clone();
        let radio = radio.on_click(move |_, _, cx| {
            let message = U::ChooseInterface(which);
            updates.update(cx, |updates, cx| updates.send(message, cx));
        });
        let tag = interface::mark(which).map(|mark| {
            div()
                .px(px(6.0))
                .border_1()
                .border_color(rgba(p.border_faint))
                .rounded(cx.theme().radius)
                .text_size(px(11.0))
                .text_color(rgba(p.notice))
                .child(mark)
        });
        row().gap(px(8.0)).child(radio).children(tag)
    });
    let restart = interfaces.restart_text().map(|note| {
        column()
            .items_start()
            .gap(px(10.0))
            .child(text(note, cx))
            .children(interfaces.error.clone().map(|error| {
                outcome("restart-error", false, error, cx)
                    .test_support()
                    .w_full()
            }))
            .child(
                button("restart", interface::RESTART)
                    .primary()
                    .on_click(sends(updates, || U::Restart)),
            )
    });
    column()
        .id("interface")
        .role(Role::RadioGroup)
        .aria_label(interface::TITLE)
        .gap(px(8.0))
        .mt(px(16.0))
        .pt(px(14.0))
        .border_t_1()
        .border_color(rgba(p.border))
        .children(choices)
        .children(restart)
}

/// The About window, if it is open.
pub fn dialog(updates: &Update, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let model = updates.read(cx).model();
    if !model.is_about_open {
        return None;
    }
    let (unsupported, can_check) = (model.unsupported, model.can_check());
    let is_checking = matches!(model.state, State::Checking);
    let (state, check_on_start) = (model.state.about_text(), model.check_on_start);
    let interfaces = model.interfaces.clone();
    let body = match unsupported {
        Some(reason) => text(reason, cx),
        None => {
            let state = state.map(|state| {
                let state: SharedString = state.into();
                text(state.clone(), cx)
                    .id("update-state")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(state)
            });
            let offer = offer(updates, window, cx);
            let updates = updates.clone();
            let on_start = Checkbox::new("check-on-start")
                .label(update_view::CHECK_ON_START)
                .checked(check_on_start)
                .small()
                .on_click(move |is_on, _, cx| {
                    let message = U::CheckOnStart(*is_on);
                    updates.update(cx, |updates, cx| updates.send(message, cx));
                });
            column()
                .children(state)
                .children(offer)
                .child(div().mt(px(12.0)).child(on_start))
        }
    };
    let interfaces = interfaces.map(|interfaces| interface_choice(updates, interfaces, cx));
    let p = colors(cx);
    let links = links::ABOUT.into_iter().map(|(label, url)| {
        let link = button(label, label).link().p_0().tooltip(url);
        link.on_click(sends(updates, move || U::OpenLink(url)))
    });
    let links = row()
        .flex_wrap()
        .gap_x(px(18.0))
        .gap_y(px(8.0))
        .mt(px(16.0))
        .pt(px(14.0))
        .border_t_1()
        .border_color(rgba(p.border))
        .children(links);
    let mut buttons = Vec::new();
    if can_check {
        let check = button("check-now", update_view::CHECK_NOW).secondary_if(!is_checking);
        buttons.push(
            check
                .on_click(sends(updates, || U::Check))
                .into_any_element(),
        );
    }
    let close = button("close-about", "Close").secondary();
    buttons.push(
        close
            .on_click(sends(updates, || U::About(false)))
            .into_any_element(),
    );
    let updates = updates.clone();
    let modal = Modal {
        id: "about-dialog",
        title: update_view::about_title().into(),
        width: 420.0,
        cancel: Rc::new(move |cx| {
            updates.update(cx, |updates, cx| updates.send(U::About(false), cx));
        }),
        focus: None,
    };
    let body = column().child(body).children(interfaces).child(links);
    Some(modal.draw(body, buttons, window, cx))
}

/// Opens another Podscope with `interface` on this page. The caller then ends
/// this one.
#[cfg(not(test))]
fn start(interface: Interface, page: &Page) -> Result<(), String> {
    podscope_core::restart::restart_into(interface, page)
}

/// The program that would start again is the one with the tests.
#[cfg(test)]
fn start(interface: Interface, page: &Page) -> Result<(), String> {
    panic!("a test asked for {} in {interface:?}", page.title());
}
