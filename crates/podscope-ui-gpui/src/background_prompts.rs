//! The dialog for prompts that run in the background.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::*;
use podscope_core::background_prompts::{
    PromptForm, PromptFormMessage as P, COMMANDS_LABEL, DELETE, NAME_LABEL, NAME_PLACEHOLDER, NOTE,
    NO_COMMAND, NO_SHORTCUT, PROMPT_LABEL, PROMPT_PLACEHOLDER, RUN, SAVE, SAVE_AND_PIN,
    SHORTCUTS_LABEL, TITLE,
};
use podscope_core::main_window::WindowMessage as W;
use podscope_settings::PromptShortcut;

use crate::ask_ai_dialogs::{area, line, Typed};
use crate::cluster_manager::{caption, closes};
use crate::dialogs::{cancel_button, error, text, Modal};
use crate::frame::Main;
use crate::widgets::{button, column, sends};

/// A list to choose from. `chosen` is what it shows.
fn choice<T: Clone + 'static>(
    main: &Main,
    id: &'static str,
    (label, chosen): (&'static str, String),
    items: Vec<(String, T)>,
    message: impl Fn(T) -> P + Clone + 'static,
    cx: &App,
) -> Div {
    let main = main.clone();
    let list = Button::new(id)
        .secondary()
        .small()
        .label(format!("{chosen} ▾"))
        .accessibility_label(format!("{label}: {chosen}"))
        .dropdown_menu(move |menu, _, _| {
            let items = items.iter().cloned();
            let menu = menu.scrollable(true).max_h(px(300.0));
            items.fold(menu, |menu, (label, item)| {
                let (main, message) = (main.clone(), message.clone());
                let choose = sends(&main, move || W::InPrompts(message(item.clone())));
                menu.item(PopupMenuItem::new(label).on_click(choose))
            })
        });
    labelled(label, list, cx).items_start()
}

fn labelled(label: &'static str, field: impl IntoElement, cx: &App) -> Div {
    column()
        .gap(px(5.0))
        .mt(px(14.0))
        .child(caption(label, cx))
        .child(field)
}

fn typed(main: &Main, message: fn(String) -> P) -> Typed {
    let main = main.clone();
    Rc::new(move |text, cx| {
        main.update(cx, |main, cx| main.send(W::InPrompts(message(text)), cx));
    })
}

pub fn draw(
    main: &Main,
    form: PromptForm,
    shortcuts: Vec<PromptShortcut>,
    has_provider: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let name = line(
        "command-name",
        form.label.clone(),
        NAME_PLACEHOLDER,
        typed(main, P::Label),
        window,
        cx,
    );
    let prompt = area(
        "command-prompt",
        form.prompt.clone(),
        PROMPT_PLACEHOLDER,
        typed(main, P::Prompt),
        window,
        cx,
    );
    let model = main.read(cx).model();
    let problem = model.prompt_problem(has_provider);
    let saved = model.prompts.clone();
    let commands = (!saved.is_empty()).then(|| {
        let chosen = saved
            .iter()
            .find(|command| Some(&command.id) == form.id.as_ref());
        let chosen = chosen.map_or(NO_COMMAND, |command| &command.label);
        let shown = (COMMANDS_LABEL, chosen.to_string());
        let items = saved
            .iter()
            .cloned()
            .map(|command| (command.label.clone(), Some(command)));
        let items = std::iter::once((NO_COMMAND.to_string(), None)).chain(items);
        choice(
            main,
            "saved-commands",
            shown,
            items.collect(),
            P::Choose,
            cx,
        )
    });
    let shortcuts = (!shortcuts.is_empty()).then(|| {
        let shown = (SHORTCUTS_LABEL, NO_SHORTCUT.to_string());
        let items = shortcuts.into_iter();
        let items = items.map(|shortcut| (shortcut.label.clone(), shortcut));
        choice(
            main,
            "saved-shortcuts",
            shown,
            items.collect(),
            P::Insert,
            cx,
        )
    });
    let body = column()
        .child(text(NOTE, cx))
        .children(commands)
        .children(shortcuts)
        .child(labelled(
            NAME_LABEL,
            Input::new(&name).small().aria_label(NAME_LABEL),
            cx,
        ))
        .child(labelled(
            PROMPT_LABEL,
            Textarea::new(&prompt).aria_label(PROMPT_LABEL).h(px(150.0)),
            cx,
        ))
        .children(problem.map(|problem| error(problem.to_string(), cx)));

    let tells = |message: fn() -> P| sends(main, move || W::InPrompts(message()));
    let cancel = closes(main);
    let mut buttons = Vec::new();
    if form.id.is_some() {
        let delete = button("delete-command", DELETE).secondary();
        buttons.push(delete.on_click(tells(|| P::Delete)).into_any_element());
    }
    let save = button("save-command", SAVE)
        .secondary()
        .disabled(!form.can_save())
        .on_click(tells(|| P::Save { pin: false }));
    let save_and_pin = button("save-and-pin", SAVE_AND_PIN)
        .secondary()
        .disabled(!form.can_save())
        .on_click(tells(|| P::Save { pin: true }));
    let run = button("run-prompt", RUN)
        .primary()
        .disabled(!form.can_run(problem))
        .on_click(tells(|| P::Run));
    buttons.extend([
        save.into_any_element(),
        save_and_pin.into_any_element(),
        cancel_button(&cancel),
        run.into_any_element(),
    ]);
    let modal = Modal {
        id: "background-prompt-dialog",
        title: TITLE.into(),
        width: 640.0,
        cancel,
        focus: Some(prompt.focus_handle(cx)),
    };
    modal.draw(body, buttons, window, cx)
}
