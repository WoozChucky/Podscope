//! What the core's panel for one object needs from this front end: jumps to a
//! page, menus and buttons for the commands, and the dialogs.

use dioxus::prelude::*;
use podscope_core::object_menu::{
    kind_of, tool_buttons, Command, Entry, ToolAction, ToolButton, ValueEntry,
};
pub use podscope_core::object_menu::{Jump, JumpTo, ToolIcon};
use podscope_core::object_panel::{ObjectPanel, PanelMessage, PanelRequest, Values};

use crate::actions::Action;
use crate::app::{AskSeed, Page};
use crate::rows::RowView;
use crate::ui::context_menu::MenuItem;
use crate::ui::dock::DockRequest;
use crate::ui::port_forwards::PortForwardModal;
use crate::ui::yaml_editor::YamlEditorModal;

// --------------------------------------------------------------- jumps ---

/// A jump on its way to the page that was opened for it, with the key of the
/// pane it happens in.
#[derive(Clone, Copy)]
pub struct JumpSlot(pub Signal<Option<(String, Jump)>>);

impl JumpSlot {
    /// The jump to `page` in this pane, once. Subscribes the caller to jumps.
    pub fn take(mut self, pane: &str, page: &Page) -> Option<JumpTo> {
        let mine =
            matches!(&*self.0.read(), Some((key, jump)) if key == pane && jump.page == *page);
        if !mine {
            return None;
        }
        self.0.write().take().map(|(_, jump)| jump.to)
    }
}

/// Calls `on_arrival` for the jumps to the page of the caller.
pub fn use_jumps(pane_key: String, page: Page, mut on_arrival: impl FnMut(JumpTo) + 'static) {
    let jumps = use_context::<JumpSlot>();
    use_effect(move || {
        if let Some(to) = jumps.take(&pane_key, &page) {
            on_arrival(to);
        }
    });
}

/// Sets the namespaces that the cluster tab in front shows.
#[derive(Clone, Copy, PartialEq)]
pub struct NamespacePicker(pub Callback<Vec<String>>);

/// Where the requests of a panel go.
#[derive(Clone, Copy)]
pub struct PanelHost {
    pub on_jump: EventHandler<Jump>,
    pub on_ask_ai: EventHandler<AskSeed>,
    pub on_open_dock: EventHandler<DockRequest>,
    pub namespaces: Option<NamespacePicker>,
}

impl PanelHost {
    /// Does what a panel asks for. An error is for its status.
    pub fn run(self, request: PanelRequest) -> Result<(), String> {
        match request {
            PanelRequest::Jump(jump) => self.on_jump.call(jump),
            PanelRequest::AskAi(seed) => self.on_ask_ai.call(seed),
            PanelRequest::OpenDock(dock) => self.on_open_dock.call(dock),
            PanelRequest::PickNamespaces(names) => {
                if let Some(NamespacePicker(pick)) = self.namespaces {
                    pick.call(names);
                }
            }
            PanelRequest::Copy(text) => copy(text, false)?,
            PanelRequest::OpenUrl(url) => {
                webbrowser::open(&url).map_err(|e| format!("Could not open {url}: {e}"))?;
            }
            // The table takes these itself.
            PanelRequest::Refresh => {}
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- menu ---

/// The command of a menu or button for this object, as a message.
fn command_runner(
    group: &str,
    kind: &str,
    row: &RowView,
    send: Callback<PanelMessage>,
) -> impl Fn(Command) -> Callback {
    let (group, kind, row) = (group.to_string(), kind.to_string(), row.clone());
    move |command| {
        let (group, kind, row) = (group.clone(), kind.clone(), row.clone());
        Callback::new(move |()| {
            send.call(PanelMessage::Run {
                group: group.clone(),
                kind: kind.clone(),
                row: row.clone(),
                command: command.clone(),
            });
        })
    }
}

/// The menu items for one row of a table of `group`/`kind`.
pub fn row_menu(
    panel: &ObjectPanel,
    group: &str,
    kind: &str,
    row: &RowView,
    send: Callback<PanelMessage>,
) -> Vec<MenuItem> {
    let run = command_runner(group, kind, row, send);
    let to_item = |(label, command)| MenuItem::action(label, run(command));
    let entries = panel.menu(group, kind, row).into_iter();
    entries
        .map(|entry| match entry {
            Entry::Item(label, command) => to_item((label, command)),
            Entry::Separator => MenuItem::separator(),
            Entry::Submenu(label, items) => {
                MenuItem::submenu(label, items.into_iter().map(to_item).collect())
            }
        })
        .collect()
}

pub enum ToolRun {
    Now(Callback),
    Menu(Vec<MenuItem>),
}

/// A button of the details of an object.
pub struct Tool {
    pub icon: ToolIcon,
    pub label: String,
    /// The label, and what one should know before clicking.
    pub tip: String,
    pub danger: bool,
    pub run: ToolRun,
}

/// The buttons for an object, with `None` between groups.
pub fn toolbar(
    menu: Vec<Entry>,
    group: &str,
    kind: &str,
    row: &RowView,
    send: Callback<PanelMessage>,
) -> Vec<Option<Tool>> {
    let run = command_runner(group, kind, row, send);
    let to_tool = |button: ToolButton| Tool {
        icon: button.icon,
        label: button.label,
        tip: button.tip,
        danger: button.danger,
        run: match button.action {
            ToolAction::Run(command) => ToolRun::Now(run(command)),
            ToolAction::Choose(items) => {
                let items = items.into_iter();
                let items = items.map(|(label, command)| MenuItem::action(label, run(command)));
                ToolRun::Menu(items.collect())
            }
        },
    };
    let buttons = tool_buttons(menu, kind).into_iter();
    buttons.map(|button| button.map(to_tool)).collect()
}

/// Put text on the clipboard. What is `private` is kept out of the clipboard
/// history of Windows and is not synchronized to other devices.
pub fn copy(text: String, private: bool) -> Result<(), String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("Could not copy: {e}"))?;
    let set = clipboard.set();
    #[cfg(windows)]
    let set = {
        use arboard::SetExtWindows;
        if private {
            set.exclude_from_history().exclude_from_cloud()
        } else {
            set
        }
    };
    #[cfg(not(windows))]
    let _ = private;
    set.text(text).map_err(|e| format!("Could not copy: {e}"))
}

// ------------------------------------------------------------- dialogs ---

/// The dialogs of a panel. They belong to the page and not to the details of an
/// object, because those close when it goes away.
pub fn panel_dialogs(panel: &ObjectPanel, send: Callback<PanelMessage>) -> Element {
    let confirming = panel.confirming.clone();
    let editing = panel.editing.clone();
    let forwarding = panel.forwarding.clone();
    let values = panel.values.clone();
    rsx! {
        if let Some((row, action)) = confirming {
            ConfirmAction {
                row,
                action,
                on_confirm: move |action| send.call(PanelMessage::Confirm(action)),
                on_cancel: move |()| send.call(PanelMessage::CancelConfirm),
            }
        }
        if let Some(editing) = editing {
            YamlEditorModal {
                title: editing.title(),
                initial: editing.initial,
                error: editing.error,
                busy: editing.busy,
                on_apply: move |yaml| send.call(PanelMessage::ApplyEdit(yaml)),
                on_cancel: move |_| send.call(PanelMessage::CancelEdit),
            }
        }
        if let Some(forward) = forwarding {
            PortForwardModal {
                init_namespace: forward.namespace,
                init_pod: forward.pod,
                init_local_port: forward.local_port.to_string(),
                init_pod_port: forward.pod_port.to_string(),
                on_apply: move |forward| send.call(PanelMessage::StartForward(forward)),
                on_cancel: move |_| send.call(PanelMessage::CancelForward),
            }
        }
        if let Some(values) = values {
            {values_dialog(values, move |()| send.call(PanelMessage::CloseValues))}
        }
    }
}

/// Says what an action does and asks whether to go on. For scaling it also
/// asks for the number.
#[component]
fn ConfirmAction(
    row: RowView,
    action: Action,
    on_confirm: EventHandler<Action>,
    on_cancel: EventHandler<()>,
) -> Element {
    let mut replicas = use_signal(move || match action {
        Action::Scale(n) => n.to_string(),
        _ => String::new(),
    });
    let is_scale = matches!(action, Action::Scale(_));
    let chosen = if is_scale {
        let number = replicas.read().trim().parse::<u16>();
        number.ok().map(|n| Action::Scale(n.into()))
    } else {
        Some(action)
    };
    let button = if action.is_destructive() {
        "btn danger"
    } else {
        "btn primary"
    };

    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_cancel.call(()) }
        div { class: "modal",
            div { class: "modal-title", "{action.label(&kind_of(&row))} \"{row.name}\"" }
            div { class: "modal-text", "{action.confirm_text(&row.object)}" }
            if is_scale {
                div { class: "pf-form",
                    label { class: "pf-field",
                        span { class: "pf-label", "Replicas" }
                        input {
                            class: "pf-input",
                            r#type: "number",
                            min: "0",
                            value: "{replicas}",
                            oninput: move |ev: FormEvent| replicas.set(ev.value()),
                        }
                    }
                }
            }
            div { class: "modal-buttons",
                button { class: "btn", onclick: move |_| on_cancel.call(()), "Cancel" }
                button {
                    class: button,
                    disabled: chosen.is_none(),
                    onclick: move |_| {
                        if let Some(action) = chosen {
                            on_confirm.call(action);
                        }
                    },
                    "{action.verb()}"
                }
            }
        }
    }
}

// -------------------------------------------------------------- values ---

fn values_dialog(values: Values, on_close: impl FnMut(()) + 'static) -> Element {
    let on_close = Callback::new(on_close);
    let Values {
        secret,
        name,
        entries,
        ..
    } = values;
    let kind = if secret { "Secret" } else { "ConfigMap" };
    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_close.call(()) }
        div { class: "modal values-modal",
            div { class: "modal-title", "Values of {kind} \"{name}\"" }
            div { class: "values-list",
                match entries {
                    None => rsx! { div { class: "dim", "Loading…" } },
                    Some(Err(e)) => rsx! { div { class: "pf-error", "{e}" } },
                    Some(Ok(entries)) if entries.is_empty() => rsx! {
                        div { class: "dim", "This {kind} is empty." }
                    },
                    Some(Ok(entries)) => rsx! {
                        for entry in entries {
                            ValueRow { key: "{entry.key}", entry, secret }
                        }
                    },
                }
            }
            div { class: "modal-buttons",
                button { class: "btn", onclick: move |_| on_close.call(()), "Close" }
            }
        }
    }
}

#[component]
fn ValueRow(entry: ValueEntry, secret: bool) -> Element {
    let mut shown = use_signal(move || !secret);
    let mut copied = use_signal(|| None::<Result<(), String>>);
    let ValueEntry { key, text, bytes } = entry;
    rsx! {
        div { class: "value-row",
            div { class: "value-head",
                span { class: "mono", "{key}" }
                span { class: "dim", "{bytes} bytes" }
                div { class: "toolbar-spacer" }
                if let Some(text) = text.clone() {
                    if secret {
                        button {
                            class: "btn",
                            onclick: move |_| shown.toggle(),
                            if shown() { "Hide" } else { "Show" }
                        }
                    }
                    button {
                        class: "btn",
                        onclick: move |_| copied.set(Some(copy(text.clone(), secret))),
                        if matches!(&*copied.read(), Some(Ok(()))) { "Copied" } else { "Copy" }
                    }
                }
            }
            match text {
                None => rsx! { div { class: "dim", "Binary data" } },
                Some(text) if shown() => rsx! { pre { class: "value-text", "{text}" } },
                Some(_) => rsx! { div { class: "dim", "••••••••" } },
            }
            if let Some(Err(e)) = &*copied.read() {
                div { class: "pf-error", "{e}" }
            }
        }
    }
}
