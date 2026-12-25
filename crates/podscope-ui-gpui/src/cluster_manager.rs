//! The dialogs that add and remove a cluster and change how it looks.

use std::rc::Rc;

use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{Editor, Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable};
use gpui_kit::*;
use podscope_core::clusters::{
    paste_folder, settings_title, RemoveTarget, CHOOSE_CURRENT, COLOR_LABEL, NAME_HELP, NAME_LABEL,
    NO_CURRENT, PASTE_HELP, PASTE_PLACEHOLDER, PASTE_TITLE, REMOVE_QUESTION, REMOVE_TITLE,
    RESET_COLOR_TIP,
};
use podscope_core::main_window::{Dialog, WindowMessage as W};
use podscope_core::read_only::{LockDialog, WAITING};

use crate::dialogs::{cancel_button, error, text, Modal};
use crate::frame::Main;
use crate::theme::colors;
use crate::widgets::{button, column, row, sends};
use crate::{background_prompts, yaml};

/// The dialog that is open.
pub fn draw(main: &Main, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    match main.read(cx).model().dialog.clone()? {
        Dialog::PasteKubeconfig { error, is_busy } => Some(paste(main, error, is_busy, window, cx)),
        Dialog::RemoveCluster {
            target,
            new_current,
            error,
            is_busy,
        } => Some(remove(
            main,
            target,
            new_current,
            (error, is_busy),
            window,
            cx,
        )),
        Dialog::ClusterSettings { context, name } => {
            Some(settings(main, context, name, window, cx))
        }
        Dialog::IconColor(context) => Some(icon_color(main, context, window, cx)),
        Dialog::Lock(dialog) => Some(lock(main, dialog, window, cx)),
        Dialog::BackgroundPrompts {
            shortcuts,
            has_provider,
            form,
        } => Some(background_prompts::draw(
            main,
            form,
            shortcuts,
            has_provider,
            window,
            cx,
        )),
    }
}

/// Closes the dialog that is open.
pub fn closes(main: &Main) -> Rc<dyn Fn(&mut App)> {
    let main = main.clone();
    Rc::new(move |cx| main.update(cx, |main, cx| main.send(W::CloseDialog, cx)))
}

fn paste(
    main: &Main,
    problem: Option<String>,
    is_busy: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let p = colors(cx);
    let editor = window.use_keyed_state("kubeconfig-text", cx, |window, cx| {
        let editor = yaml::editor(String::new(), false, window, cx);
        editor.update(cx, |editor, cx| {
            editor.set_placeholder(PASTE_PLACEHOLDER, window, cx);
        });
        editor
    });
    let editor = editor.read(cx).clone();
    let folder = window.use_keyed_state("kubeconfig-folder", cx, |_, _| paste_folder());
    let help = format!("{}{}{}", PASTE_HELP.0, folder.read(cx), PASTE_HELP.1);
    let (main_for_add, typed) = (main.clone(), editor.clone());
    let add = button("add", "Add")
        .primary()
        .disabled(is_busy)
        .on_click(move |_, _, cx| {
            let text = typed.read(cx).value().to_string();
            main_for_add.update(cx, |main, cx| main.send(W::PasteKubeconfig(text), cx));
        });
    let body = column()
        .child(text(help, cx))
        .child(
            Editor::new(&editor)
                .aria_label(PASTE_TITLE)
                .mt(px(12.0))
                .h(px(340.0))
                .bg(rgba(p.bg_code)),
        )
        .children(problem.map(|problem| error(problem, cx)));
    let cancel = closes(main);
    let buttons = vec![cancel_button(&cancel), add.into_any_element()];
    let modal = Modal {
        id: "paste-dialog",
        title: PASTE_TITLE.into(),
        width: 760.0,
        cancel,
        focus: Some(editor.focus_handle(cx)),
    };
    modal.draw(body, buttons, window, cx)
}

/// Asks which context takes over as the current one of the file.
fn choose_current(
    main: &Main,
    target: &RemoveTarget,
    chosen: Option<String>,
    cx: &App,
) -> impl IntoElement {
    let main = main.clone();
    let others = target.other_contexts.clone();
    let label = chosen.clone().unwrap_or(NO_CURRENT.into());
    let names = button("new-current", format!("{label} ▾"))
        .secondary()
        .accessibility_label(format!("{CHOOSE_CURRENT} {label}"))
        .dropdown_menu(move |menu, _, _| {
            let names = others.iter().cloned().map(Some);
            let names = std::iter::once(None).chain(names);
            names.fold(menu.scrollable(true).max_h(px(300.0)), |menu, name| {
                let main = main.clone();
                let label = name.clone().unwrap_or(NO_CURRENT.into());
                let item = PopupMenuItem::new(label).checked(name == chosen);
                menu.item(item.on_click(move |_, _, cx| {
                    let message = W::ChooseCurrent(name.clone());
                    main.update(cx, |main, cx| main.send(message, cx));
                }))
            })
        });
    column()
        .items_start()
        .gap(px(4.0))
        .mt(px(14.0))
        .child(caption(CHOOSE_CURRENT, cx))
        .child(names)
}

fn remove(
    main: &Main,
    target: RemoveTarget,
    new_current: Option<String>,
    (problem, is_busy): (Option<String>, bool),
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let p = colors(cx);
    let (remove, from, unchanged) = REMOVE_QUESTION;
    let (name, file) = (&target.context, &target.source_label);
    let choice = target
        .can_choose_current()
        .then(|| choose_current(main, &target, new_current, cx));
    let body = column()
        .child(text(format!("{remove}{name}{from}{file}{unchanged}"), cx))
        .child(text(target.consequence(), cx).text_color(rgba(p.warning)))
        .children(choice)
        .children(problem.map(|problem| error(problem, cx)));
    let cancel = closes(main);
    let go = button("remove", "Remove")
        .danger()
        .outline()
        .disabled(is_busy)
        .on_click(sends(main, || W::Remove));
    let buttons = vec![cancel_button(&cancel), go.into_any_element()];
    let modal = Modal {
        id: "remove-dialog",
        title: REMOVE_TITLE.into(),
        width: 420.0,
        cancel,
        focus: None,
    };
    modal.draw(body, buttons, window, cx)
}

/// Asks before a cluster becomes read-only, and before it is not any more.
fn lock(main: &Main, dialog: LockDialog, window: &mut Window, cx: &mut App) -> AnyElement {
    let lines = dialog.text().into_iter().map(|line| text(line, cx));
    let waiting = dialog.is_busy.then(|| text(WAITING, cx));
    let body = column()
        .gap(px(8.0))
        .children(lines)
        .children(waiting)
        .children(dialog.error.as_ref().map(|e| error(e.clone(), cx)));
    let cancel = closes(main);
    let mut buttons = vec![cancel_button(&cancel)];
    let answers = dialog.answers();
    for (place, (label, lock)) in answers.iter().enumerate() {
        let lock = *lock;
        let is_usual = place + 1 == answers.len();
        let answer = button(*label, *label).disabled(dialog.is_busy);
        let answer = match is_usual {
            true => answer.primary(),
            false => answer.secondary(),
        };
        let answer = answer.on_click(sends(main, move || W::Lock(lock)));
        buttons.push(answer.into_any_element());
    }
    let modal = Modal {
        id: "lock-dialog",
        title: dialog.title().into(),
        width: 460.0,
        cancel,
        focus: None,
    };
    modal.draw(body, buttons, window, cx)
}

/// The small text above a field.
pub fn caption(text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .text_size(px(12.0))
        .text_color(rgba(colors(cx).text_secondary))
        .child(text)
}

/// The way that the settings write a color, which is without transparency.
fn hex(color: Hsla) -> String {
    let color = Rgba::from(color);
    let part = |part: f32| (part.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        part(color.r),
        part(color.g),
        part(color.b)
    )
}

/// The picker of a color. What is picked is saved at once.
struct Color {
    picker: Entity<ColorPickerState>,
    _picked: Subscription,
}

fn color(main: &Main, context: &str, window: &mut Window, cx: &mut App) -> (ColorPicker, String) {
    let saved = main.read(cx).model().cluster_color(context);
    let (window_part, name) = (main.clone(), context.to_string());
    let id = SharedString::from(format!("color-{context}"));
    let state = window.use_keyed_state(id, cx, |window, cx| {
        let picker = cx.new(|cx| ColorPickerState::new(window, cx));
        let _picked = cx.subscribe(&picker, move |_, _, event, cx| {
            let ColorPickerEvent::Change(picked) = event;
            if let Some(picked) = picked {
                let message = W::Color(name.clone(), Some(hex(*picked)));
                window_part.update(cx, |main, cx| main.send(message, cx));
            }
        });
        Color { picker, _picked }
    });
    let picker = state.read(cx).picker.clone();
    // Reset changes it from outside.
    let shown = picker.read(cx).value().map(hex);
    if shown.as_deref() != Some(saved.to_lowercase().as_str()) {
        if let Ok(color) = Rgba::try_from(saved.as_str()) {
            picker.update(cx, |picker, cx| picker.set_value(color, window, cx));
        }
    }
    let view = ColorPicker::new(&picker)
        .small()
        .accessibility_label(COLOR_LABEL);
    (view, saved)
}

fn reset_button(main: &Main, context: String) -> component::button::Button {
    button("reset-color", "Reset")
        .secondary()
        .on_click(sends(main, move || W::Color(context.clone(), None)))
}

fn close_dialog_button(close: &Rc<dyn Fn(&mut App)>) -> AnyElement {
    let close = close.clone();
    button("close-dialog", "Close")
        .primary()
        .on_click(move |_, _, cx| close(cx))
        .into_any_element()
}

/// The field for the name. The core has what is typed.
struct Name {
    field: Entity<InputState>,
    _typed: Subscription,
}

fn settings(
    main: &Main,
    context: String,
    name: String,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let p = colors(cx);
    let (window_part, placeholder) = (main.clone(), context.clone());
    let state = window.use_keyed_state("cluster-name", cx, |window, cx| {
        let field = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(name)
        });
        let _typed = cx.subscribe(&field, move |_, field, event, cx| {
            let message = match event {
                InputEvent::Change => W::TypeName(field.read(cx).value().to_string()),
                InputEvent::PressEnter { .. } | InputEvent::Blur => W::SaveName,
                InputEvent::Focus => return,
            };
            window_part.update(cx, |main, cx| main.send(message, cx));
        });
        Name { field, _typed }
    });
    let field = state.read(cx).field.clone();
    let title = settings_title(&main.read(cx).model().cluster_name(&context));
    let (picker, _) = color(main, &context, window, cx);
    let main_for_close = main.clone();
    // Also when the field still has the focus.
    let close: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
        main_for_close.update(cx, |main, cx| {
            main.send(W::SaveName, cx);
            main.send(W::CloseDialog, cx);
        });
    });
    let body = column()
        .child(
            column()
                .gap(px(4.0))
                .mt(px(14.0))
                .child(caption(NAME_LABEL, cx))
                .child(Input::new(&field).small().aria_label(NAME_LABEL))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgba(p.text_dimmed))
                        .child(NAME_HELP),
                ),
        )
        .child(
            column()
                .gap(px(4.0))
                .mt(px(14.0))
                .child(caption(COLOR_LABEL, cx))
                .child(
                    row()
                        .gap(px(10.0))
                        .child(picker)
                        .child(reset_button(main, context).tooltip(RESET_COLOR_TIP)),
                ),
        );
    let buttons = vec![close_dialog_button(&close)];
    let modal = Modal {
        id: "cluster-settings-dialog",
        title: title.into(),
        width: 420.0,
        cancel: close,
        focus: Some(field.focus_handle(cx)),
    };
    modal.draw(body, buttons, window, cx)
}

fn icon_color(main: &Main, context: String, window: &mut Window, cx: &mut App) -> AnyElement {
    let (picker, value) = color(main, &context, window, cx);
    let body = row().gap(px(10.0)).mt(px(12.0)).child(picker).child(
        div()
            .font_family(cx.theme().mono_font_family.clone())
            .child(value),
    );
    let close = closes(main);
    let buttons = vec![
        reset_button(main, context).into_any_element(),
        close_dialog_button(&close),
    ];
    let modal = Modal {
        id: "color-dialog",
        title: COLOR_LABEL.into(),
        width: 320.0,
        cancel: close,
        focus: None,
    };
    modal.draw(body, buttons, window, cx)
}
