//! The dialogs of Ask AI: the question before a web search, the name for a
//! draft and the settings.

use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{
    Input, InputContentType, InputEvent, InputState, Textarea, TextareaState,
};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable};
use gpui_kit::*;
use podscope_core::ask_ai::settings_form::{
    self as words, FieldView, SettingsForm, SettingsMessage as S,
};
use podscope_core::ask_ai::AskMessage as M;
use podscope_core::chat;

use crate::ask_ai::{disclosure, tells, Chat};
use crate::cluster_manager::caption;
use crate::dialogs::{cancel_button, text, Modal};
use crate::markdown::copy_button;
use crate::theme::colors;
use crate::widgets::{button, column, row, selectable};

/// Takes what was typed.
pub type Typed = Rc<dyn Fn(String, &mut App)>;

/// A field and what listens to it.
struct Field<T> {
    state: Entity<T>,
    /// What the core had when this was last drawn. It can be behind the field.
    known: String,
    _typed: Subscription,
}

/// Whether the core has another text than before.
fn is_news<T: 'static>(field: &Entity<Field<T>>, value: &str, cx: &mut App) -> bool {
    let is_news = field.read(cx).known != value;
    if is_news {
        field.update(cx, |field, _| field.known = value.to_string());
    }
    is_news
}

/// A field with one line for a text that the core has.
pub fn line(
    id: impl Into<ElementId>,
    value: String,
    placeholder: &'static str,
    typed: Typed,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InputState> {
    let (first, known) = (value.clone(), value.clone());
    let field = window.use_keyed_state(id, cx, |window, cx| {
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(first)
        });
        let _typed = cx.subscribe(&state, move |_, state, event, cx| {
            if let InputEvent::Change = event {
                let text = state.read(cx).value().to_string();
                typed(text, cx);
            }
        });
        Field {
            state,
            known,
            _typed,
        }
    });
    let state = field.read(cx).state.clone();
    if is_news(&field, &value, cx) && state.read(cx).value() != value {
        state.update(cx, |state, cx| state.set_value(value, window, cx));
    }
    state
}

/// Like [`line`], for a long text.
pub fn area(
    id: impl Into<ElementId>,
    value: String,
    placeholder: &'static str,
    typed: Typed,
    window: &mut Window,
    cx: &mut App,
) -> Entity<TextareaState> {
    let (first, known) = (value.clone(), value.clone());
    let field = window.use_keyed_state(id, cx, |window, cx| {
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(placeholder)
                .default_value(first)
        });
        let _typed = cx.subscribe(&state, move |_, state, event, cx| {
            if let InputEvent::Change = event {
                let text = state.read(cx).value().to_string();
                typed(text, cx);
            }
        });
        Field {
            state,
            known,
            _typed,
        }
    });
    let state = field.read(cx).state.clone();
    if is_news(&field, &value, cx) && state.read(cx).value() != value {
        state.update(cx, |state, cx| state.set_value(value, window, cx));
    }
    state
}

pub fn draw(chat: &Chat, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
    let model = chat.read(cx).model();
    // The panel comes back with the question.
    let query = model.search_question().filter(|_| model.is_open());
    let query = query.map(str::to_string);
    let naming = model.naming.clone();
    let has_form = model.form.is_some();
    let mut open = Vec::new();
    if let Some(query) = query {
        open.push(search(chat, query, window, cx));
    }
    if let Some(name) = naming {
        open.push(name_draft(chat, name, window, cx));
    }
    if has_form {
        open.push(settings(chat, window, cx));
    }
    open
}

fn cancels(chat: &Chat, message: fn() -> M) -> Rc<dyn Fn(&mut App)> {
    let chat = chat.clone();
    Rc::new(move |cx| chat.update(cx, |chat, cx| chat.send(message(), cx)))
}

/// Asks before something leaves this computer. Whatever closes it is a no.
fn search(chat: &Chat, query: String, window: &mut Window, cx: &mut App) -> AnyElement {
    let p = colors(cx);
    let body = column().child(text(chat::SEARCH_NOTE, cx)).child(
        div()
            .id("search-query-scroll")
            .max_h(px(200.0))
            .overflow_y_scroll()
            .mt(px(12.0))
            .px(px(10.0))
            .py(px(8.0))
            .bg(rgba(p.bg_main))
            .border_1()
            .border_color(rgba(p.border_faint))
            .rounded(cx.theme().radius)
            .text_size(px(12.0))
            .text_color(rgba(p.text_accent))
            .child(selectable("search-query", query)),
    );
    let buttons = vec![
        button("do-not-search", chat::DO_NOT_SEARCH)
            .secondary()
            .on_click(tells(chat, || M::AnswerSearch(false)))
            .into_any_element(),
        button("search-web", chat::SEARCH)
            .primary()
            .on_click(tells(chat, || M::AnswerSearch(true)))
            .into_any_element(),
    ];
    let modal = Modal {
        id: "search-dialog",
        title: chat::SEARCH_TITLE.into(),
        width: 520.0,
        cancel: cancels(chat, || M::AnswerSearch(false)),
        focus: None,
    };
    modal.draw(body, buttons, window, cx)
}

fn name_draft(chat: &Chat, name: String, window: &mut Window, cx: &mut App) -> AnyElement {
    let p = colors(cx);
    let told = chat.clone();
    let typed: Typed = Rc::new(move |name, cx| {
        told.update(cx, |chat, cx| chat.send(M::TypeName(name), cx));
    });
    let placeholder = chat::PROMPT_NAME_PLACEHOLDER;
    let field = line("prompt-name", name, placeholder, typed, window, cx);
    let model = chat.read(cx).model();
    let (draft, can_save) = (model.draft().to_string(), model.can_save_draft());
    let body = column()
        .child(
            column()
                .gap(px(4.0))
                .mt(px(12.0))
                .child(caption(chat::PROMPT_NAME_LABEL, cx))
                .child(
                    Input::new(&field)
                        .small()
                        .aria_label(chat::PROMPT_NAME_LABEL),
                ),
        )
        .child(text(chat::SAVE_PROMPT_NOTE, cx))
        .child(
            div()
                .id("draft-scroll")
                .max_h(px(120.0))
                .overflow_y_scroll()
                .mt(px(8.0))
                .p(px(8.0))
                .bg(rgba(p.bg_main))
                .border_1()
                .border_color(rgba(p.border))
                .rounded(cx.theme().radius)
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(px(11.0))
                .child(selectable("draft", draft)),
        );
    let cancel = cancels(chat, || M::DoNotSaveDraft);
    let save = button("save-prompt", chat::SAVE_PROMPT)
        .primary()
        .disabled(!can_save)
        .on_click(tells(chat, || M::SaveDraft));
    let buttons = vec![cancel_button(&cancel), save.into_any_element()];
    let modal = Modal {
        id: "save-prompt-dialog",
        title: chat::SAVE_PROMPT_TITLE.into(),
        width: 420.0,
        cancel,
        focus: Some(field.focus_handle(cx)),
    };
    modal.draw(body, buttons, window, cx)
}

// ------------------------------------------------------------- settings ---

fn setting(
    chat: &Chat,
    provider: &'static str,
    view: FieldView,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let (told, field) = (chat.clone(), view.field);
    let typed: Typed = Rc::new(move |text, cx| {
        let message = M::Settings(S::Type(field, text));
        told.update(cx, |chat, cx| chat.send(message, cx));
    });
    // Another provider has other fields, also where they have the same name.
    let id = SharedString::from(format!("{provider}-{field:?}"));
    let (is_long, is_secret) = (view.is_long(), view.is_secret());
    let field = if is_long {
        let state = area(id.clone(), view.value, view.placeholder, typed, window, cx);
        Textarea::new(&state)
            .aria_label(view.label)
            .h(px(72.0))
            .into_any_element()
    } else {
        let state = line(id.clone(), view.value, view.placeholder, typed, window, cx);
        let input = Input::new(&state).id(id).small().aria_label(view.label);
        match is_secret {
            true => {
                state.update(cx, |state, cx| state.set_masked(true, window, cx));
                // Also keeps it from screen readers.
                let input = input.content_type(InputContentType::Password);
                input.into_any_element()
            }
            false => input.into_any_element(),
        }
    };
    column()
        .gap(px(4.0))
        .mt(px(12.0))
        .child(caption(view.label, cx))
        .child(field)
}

fn choose_provider(chat: &Chat, form: &SettingsForm, cx: &App) -> impl IntoElement {
    let chosen = form.provider();
    let label = chat::provider_label(chosen);
    let chat = chat.clone();
    let choice = button("ai-provider", format!("{label} ▾"))
        .secondary()
        .accessibility_label(format!("{} {label}", words::PROVIDER_LABEL))
        .dropdown_menu(move |menu, _, _| {
            chat::PROVIDERS.into_iter().fold(menu, |menu, provider| {
                let item = PopupMenuItem::new(chat::provider_label(provider));
                let choose = tells(&chat, move || M::Settings(S::Provider(provider)));
                menu.item(item.checked(provider == chosen).on_click(choose))
            })
        });
    column()
        .items_start()
        .gap(px(4.0))
        .mt(px(12.0))
        .child(caption(words::PROVIDER_LABEL, cx))
        .child(choice)
}

/// How something went, in the color for it.
fn result(id: &'static str, (ok, text): (bool, String), cx: &App) -> impl IntoElement {
    let p = colors(cx);
    div()
        .id(id)
        .test_support()
        .role(if ok { Role::Status } else { Role::Alert })
        .aria_label(text.clone())
        .mt(px(12.0))
        .text_color(rgba(if ok { p.ok } else { p.error_text }))
        .child(selectable((ElementId::from(id), "text"), text))
}

/// Starts the AI CLI, after a question.
fn launch(chat: &Chat, form: &SettingsForm, cx: &App) -> impl IntoElement {
    let asks = form.asks_to_launch;
    let can_launch = form.can_launch();
    let result = form
        .launched
        .clone()
        .map(|told| result("launched", told, cx));
    let open = (!asks).then(|| {
        button("open-cli", words::CLI_OPEN)
            .secondary()
            .disabled(!can_launch)
            .on_click(tells(chat, || M::Settings(S::AskToLaunch)))
    });
    let confirm = asks.then(|| {
        let buttons = row()
            .justify_end()
            .gap(px(8.0))
            .child(
                button("do-not-launch", "Cancel")
                    .secondary()
                    .on_click(tells(chat, || M::Settings(S::DoNotLaunch))),
            )
            .child(
                button("launch-cli", words::CLI_CONFIRM)
                    .primary()
                    .disabled(!can_launch)
                    .on_click(tells(chat, || M::Settings(S::Launch))),
            );
        column()
            .w_full()
            .gap(px(8.0))
            .child(form.launch_question())
            .child(buttons)
    });
    column()
        .items_start()
        .mt(px(10.0))
        .children(open)
        .children(confirm)
        .children(result)
}

/// How to give other programs the tools of Podscope.
fn mcp(window: &mut Window, cx: &mut App) -> impl IntoElement {
    let config = podscope_core::ask_ai::mcp_config();
    let copy = copy_button("copy-mcp", chat::COPY_TIP, &config, window, cx);
    let p = colors(cx);
    column()
        .items_start()
        .mt(px(16.0))
        .pt(px(12.0))
        .border_t_1()
        .border_color(rgba(p.border))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(12.0))
                .child(words::MCP_TITLE),
        )
        .child(text(chat::MCP_NOTE, cx))
        .child(
            div()
                .id("mcp-scroll")
                .w_full()
                .max_h(px(120.0))
                .overflow_y_scroll()
                .my(px(8.0))
                .p(px(8.0))
                .bg(rgba(p.bg_secondary))
                .border_1()
                .border_color(rgba(p.border))
                .rounded(cx.theme().radius)
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(px(10.5))
                .text_color(rgba(p.text_secondary))
                .child(selectable("mcp-config", config)),
        )
        .child(copy)
}

fn settings(chat: &Chat, window: &mut Window, cx: &mut App) -> AnyElement {
    let p = colors(cx);
    let Some(form) = &chat.read(cx).model().form else {
        return Empty.into_any_element();
    };
    let provider = chat::provider_label(form.provider());
    let (fields, advanced, cli) = (form.fields(), form.advanced_fields(), form.cli_field());
    let choice = choose_provider(chat, form, cx).into_any_element();
    let launch = launch(chat, form, cx).into_any_element();
    let (is_checking, check_label) = (form.is_checking, form.check_label());
    let outcome = form.outcome.clone();
    let outcome = outcome.map(|told| result("ai-outcome", told, cx).into_any_element());

    let fields = fields.into_iter();
    let fields: Vec<_> = fields
        .map(|view| setting(chat, provider, view, window, cx))
        .collect();
    let owner = chat.clone();
    let more = move |window: &mut Window, cx: &mut App| {
        let views = advanced.into_iter();
        let views = views.map(|view| setting(&owner, provider, view, window, cx));
        column()
            .children(views.collect::<Vec<_>>())
            .into_any_element()
    };
    let id = SharedString::from(format!("advanced-{provider}"));
    let more = disclosure(
        id,
        words::ADVANCED,
        p.text_secondary,
        Some(more),
        window,
        cx,
    );
    let owner = chat.clone();
    let tools = move |window: &mut Window, cx: &mut App| {
        column()
            .child(text(chat::CLI_NOTE, cx))
            .child(setting(&owner, "", cli, window, cx))
            .child(launch)
            .into_any_element()
    };
    let color = p.text_secondary;
    let tools = disclosure("ai-cli", words::CLI_TITLE, color, Some(tools), window, cx);
    let mcp = mcp(window, cx).into_any_element();

    let body = column()
        .id("ai-settings-body")
        .test_support()
        .max_h((window.viewport_size().height - px(170.0)).max(px(160.0)))
        .overflow_y_scroll()
        // Room for the line around what has the focus, and for the scrollbar.
        .px(px(2.0))
        .pr(px(8.0))
        .child(text(chat::KEYS_NOTE, cx).flex_none())
        .child(choice)
        .children(fields)
        .child(more.mt(px(12.0)))
        .child(tools.mt(px(12.0)))
        .child(mcp);
    let body = column().child(body).children(outcome);
    let cancel = cancels(chat, || M::CloseSettings);
    let buttons = vec![
        cancel_button(&cancel),
        button("check-connection", check_label)
            .secondary()
            .disabled(is_checking)
            .on_click(tells(chat, || M::Settings(S::Check)))
            .into_any_element(),
        button("save-ai-settings", "Save")
            .primary()
            .on_click(tells(chat, || M::Settings(S::Save)))
            .into_any_element(),
    ];
    let modal = Modal {
        id: "ai-settings-dialog",
        title: words::TITLE.into(),
        width: 480.0,
        cancel,
        focus: None,
    };
    modal.draw(body, buttons, window, cx)
}
