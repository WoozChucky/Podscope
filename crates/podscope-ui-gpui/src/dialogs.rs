//! The dialogs of the table and of its panel.

use std::rc::Rc;

use gpui_kit::base::Dialog;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Editor, Input, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::actions::{also_deleted, with_replicas, Action};
use podscope_core::clipboard::copy;
use podscope_core::object_menu::{kind_of, ValueEntry};
use podscope_core::object_panel::{PanelMessage, Values};
use podscope_core::port_forward_view::forward_request;
use podscope_core::resource_table::{ResourceTable, TableMessage as M};
use podscope_core::rows::RowView;
use podscope_kube::portforward::ForwardRequest;

use crate::object_menu::Table;
use crate::theme::colors;
use crate::widgets::{button, column, row, selectable};
use crate::yaml;

/// Sends a message to the table when something is clicked.
fn sends(table: &Table, message: impl Fn(&App) -> Option<M> + 'static) -> impl Fn(&mut App) {
    let table = table.clone();
    move |cx| {
        if let Some(message) = message(cx) {
            table.update(cx, |table, cx| table.send(message, cx));
        }
    }
}

/// Whether the table has a dialog open.
pub fn is_open(table: &ResourceTable) -> bool {
    let panel = &table.panel;
    panel.confirming.is_some()
        || panel.editing.is_some()
        || panel.forwarding.is_some()
        || panel.values.is_some()
        || table.creating.is_some()
        || table.asking_to_delete
}

/// The dialogs that are open.
pub fn draw(table: &Table, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
    let model = table.read(cx).model();
    let panel = &model.panel;
    let confirming = panel.confirming.clone();
    let editing = panel.editing.clone();
    let forwarding = panel.forwarding.clone();
    let values = panel.values.clone();
    let creating = model.creating.clone();
    let deleting = model.asking_to_delete.then(|| delete_list(model));

    let mut open = Vec::new();
    if let Some((row, action)) = confirming {
        open.push(confirm(table, &row, action, window, cx));
    }
    if let Some(editing) = editing {
        let form = YamlForm {
            id: "edit-yaml",
            title: editing.title(),
            initial: editing.initial,
            error: editing.error,
            busy: editing.busy,
            apply_label: "Apply",
            apply: |yaml| M::Panel(PanelMessage::ApplyEdit(yaml)),
            cancel: || M::Panel(PanelMessage::CancelEdit),
        };
        open.push(form.draw(table, window, cx));
    }
    if let Some(forward) = forwarding {
        open.push(port_forward(table, forward, window, cx));
    }
    if let Some(values) = values {
        open.push(values_list(table, values, window, cx));
    }
    if let Some(creating) = creating {
        let form = YamlForm {
            id: "create-yaml",
            title: "Create resource from YAML".into(),
            initial: String::new(),
            apply_label: creating.apply_label(),
            error: creating.error,
            busy: creating.busy,
            apply: M::Create,
            cancel: || M::CancelCreate,
        };
        open.push(form.draw(table, window, cx));
    }
    if let Some((title, list)) = deleting {
        open.push(delete(table, title, list, window, cx));
    }
    open
}

/// The frame of a dialog. Escape and a click beside it do the same as `cancel`.
pub struct Modal {
    pub id: &'static str,
    pub title: SharedString,
    pub width: f32,
    pub cancel: Rc<dyn Fn(&mut App)>,
    /// What has the focus when the dialog opens, if not the dialog itself.
    pub focus: Option<FocusHandle>,
}

impl Modal {
    pub fn draw(
        self,
        body: impl IntoElement,
        buttons: Vec<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let first = self.focus;
        let focus = window.use_keyed_state(self.id, cx, |window, cx| {
            let own = cx.focus_handle();
            first.as_ref().unwrap_or(&own).focus(window, cx);
            own
        });
        let focus = focus.read(cx).clone();
        let p = colors(cx);
        let cancel = self.cancel;
        let surface = column()
            .id(self.id)
            .occlude()
            .w(px(self.width))
            .max_w(window.viewport_size().width - px(40.0))
            .px(px(18.0))
            .py(px(16.0))
            .bg(rgba(p.bg_primary))
            .border_1()
            .border_color(rgba(p.border_faint))
            .rounded(cx.theme().radius)
            .shadow_lg()
            .text_size(px(12.5))
            .text_color(rgba(p.text_primary))
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(p.text_accent))
                    .child(self.title.clone()),
            )
            .child(body)
            .child(
                row()
                    .justify_end()
                    .gap(px(8.0))
                    .mt(px(16.0))
                    .children(buttons),
            );
        Dialog::new(cx)
            .focus_handle(focus)
            .accessibility_label(self.title)
            // Enter is for the fields and buttons.
            .on_ok(|_, _, _| false)
            .on_open_change(move |_, _, _, cx| cancel(cx))
            .backdrop(div().absolute().inset_0().bg(rgba(0x00000088)))
            .popup(surface)
            .into_any_element()
    }
}

pub fn cancel_button(cancel: &Rc<dyn Fn(&mut App)>) -> AnyElement {
    let cancel = cancel.clone();
    button("cancel", "Cancel")
        .secondary()
        .on_click(move |_, _, cx| cancel(cx))
        .into_any_element()
}

pub fn text(text: impl Into<SharedString>, cx: &App) -> Div {
    let p = colors(cx);
    let text: SharedString = text.into();
    div()
        .mt(px(8.0))
        .text_color(rgba(p.text_secondary))
        .child(text)
}

pub fn error(text: String, cx: &App) -> Stateful<Div> {
    let p = colors(cx);
    div()
        .id("dialog-error-scroll")
        .max_h(px(140.0))
        .overflow_y_scroll()
        .mt(px(10.0))
        .px(px(10.0))
        .py(px(7.0))
        .rounded(cx.theme().radius)
        .bg(rgba(p.bg_err_tint))
        .text_color(rgba(p.error_text))
        .child(selectable("dialog-error", text))
}

/// A field that keeps what is typed for as long as its dialog is open.
fn field(
    label: &'static str,
    placeholder: &'static str,
    initial: String,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InputState> {
    window.use_keyed_state(label, cx, |window, cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .default_value(initial)
    })
}

fn labelled(label: &'static str, input: &Entity<InputState>, cx: &App) -> Div {
    let p = colors(cx);
    row()
        .gap(px(10.0))
        .child(
            div()
                .w(px(110.0))
                .text_size(px(12.0))
                .text_color(rgba(p.text_secondary))
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .child(Input::new(input).small().aria_label(label)),
        )
}

/// Says what an action does and asks whether to go on. For scaling it also
/// asks for the number.
fn confirm(
    table: &Table,
    row: &RowView,
    action: Action,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let initial = match action {
        Action::Scale(n) => n.to_string(),
        _ => String::new(),
    };
    let replicas = field("Replicas", "", initial, window, cx);
    let is_scale = matches!(action, Action::Scale(_));
    let chosen = with_replicas(action, &replicas.read(cx).value());
    let cancel: Rc<dyn Fn(&mut App)> = Rc::new(sends(table, |_| {
        Some(M::Panel(PanelMessage::CancelConfirm))
    }));
    let go = sends(table, move |_| {
        Some(M::Panel(PanelMessage::Confirm(chosen?)))
    });
    let go_button = button("confirm", action.verb())
        .disabled(chosen.is_none())
        .on_click(move |_, _, cx| go(cx));
    let go_button = match action.is_destructive() {
        true => go_button.danger().outline(),
        false => go_button.primary(),
    };
    let buttons = vec![cancel_button(&cancel), go_button.into_any_element()];
    let body = text(action.confirm_text(&row.object), cx).when(is_scale, |this| {
        this.child(labelled("Replicas", &replicas, cx).mt(px(12.0)))
    });
    let modal = Modal {
        id: "confirm-dialog",
        title: format!("{} \"{}\"", action.label(&kind_of(row)), row.name).into(),
        width: 420.0,
        cancel,
        focus: is_scale.then(|| replicas.focus_handle(cx)),
    };
    modal.draw(body, buttons, window, cx)
}

/// The number of checked objects as a title, and what deletes with each.
fn delete_list(model: &ResourceTable) -> (String, Vec<(String, String, Option<String>)>) {
    let rows = model.checked_rows();
    let title = format!("Delete {} {} resource(s)?", rows.len(), model.kind());
    let rows = rows.into_iter().map(|row| {
        let more = also_deleted(&row.object).map(|more| more.to_string());
        (row.namespace.clone(), row.name.clone(), more)
    });
    (title, rows.collect())
}

fn delete(
    table: &Table,
    title: String,
    list: Vec<(String, String, Option<String>)>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let p = colors(cx);
    let cancel: Rc<dyn Fn(&mut App)> = Rc::new(sends(table, |_| Some(M::CancelDelete)));
    let go = sends(table, |_| Some(M::DeleteChecked));
    let lines = list.into_iter().map(|(namespace, name, more)| {
        let place = (!namespace.is_empty()).then(|| {
            let place = div().text_color(rgba(p.text_dimmed));
            place.child(format!("{namespace} /"))
        });
        div()
            .child(row().flex_wrap().gap(px(4.0)).children(place).child(name))
            .children(more.map(|more| div().text_color(rgba(p.warning)).child(more)))
    });
    let body = text("This permanently deletes the resources below. Resources managed by a controller may be recreated. This cannot be undone.", cx).child(
        div()
            .id("delete-list")
            .role(Role::List)
            .tab_index(0)
            .overflow_y_scroll()
            .max_h(window.viewport_size().height * 0.4)
            .mt(px(10.0))
            .px(px(10.0))
            .py(px(6.0))
            .border_1()
            .border_color(rgba(p.border))
            .rounded(cx.theme().radius)
            .text_color(rgba(p.text_primary))
            .children(lines),
    );
    let buttons = vec![
        cancel_button(&cancel),
        button("delete", "Delete selected")
            .danger()
            .outline()
            .on_click(move |_, _, cx| go(cx))
            .into_any_element(),
    ];
    let modal = Modal {
        id: "delete-dialog",
        title: title.into(),
        width: 420.0,
        cancel,
        focus: None,
    };
    modal.draw(body, buttons, window, cx)
}

struct YamlForm {
    id: &'static str,
    title: String,
    initial: String,
    error: Option<String>,
    busy: bool,
    apply_label: &'static str,
    apply: fn(String) -> M,
    cancel: fn() -> M,
}

impl YamlForm {
    fn draw(self, table: &Table, window: &mut Window, cx: &mut App) -> AnyElement {
        let p = colors(cx);
        let initial = self.initial;
        let editor =
            window.use_keyed_state((ElementId::from(self.id), "text"), cx, |window, cx| {
                yaml::editor(initial, false, window, cx)
            });
        let editor = editor.read(cx).clone();
        let make_cancel = self.cancel;
        let cancel: Rc<dyn Fn(&mut App)> = Rc::new(sends(table, move |_| Some(make_cancel())));
        let (make, typed) = (self.apply, editor.clone());
        let go = sends(table, move |cx| {
            Some(make(typed.read(cx).value().to_string()))
        });
        let label = if self.busy {
            "Applying…"
        } else {
            self.apply_label
        };
        let buttons = vec![
            cancel_button(&cancel),
            button("apply", label)
                .primary()
                .disabled(self.busy)
                .on_click(move |_, _, cx| go(cx))
                .into_any_element(),
        ];
        let body = div()
            .mt(px(12.0))
            .child(
                Editor::new(&editor)
                    .aria_label("YAML")
                    .h(px(440.0))
                    .bg(rgba(p.bg_code)),
            )
            .children(self.error.map(|text| error(text, cx)));
        let modal = Modal {
            id: self.id,
            title: self.title.into(),
            width: 760.0,
            cancel,
            focus: Some(editor.focus_handle(cx)),
        };
        modal.draw(body, buttons, window, cx)
    }
}

fn port_forward(
    table: &Table,
    forward: ForwardRequest,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let namespace = field(
        "Namespace",
        "e.g. kube-system",
        forward.namespace,
        window,
        cx,
    );
    let pod = field("Pod", "Pod name", forward.pod, window, cx);
    let local = field(
        "Local port",
        "e.g. 8080",
        forward.local_port.to_string(),
        window,
        cx,
    );
    let remote = field(
        "Pod port",
        "Port on the pod",
        forward.pod_port.to_string(),
        window,
        cx,
    );
    let problem = window.use_keyed_state("problem", cx, |_, _| None::<&'static str>);
    let cancel: Rc<dyn Fn(&mut App)> = Rc::new(sends(table, |_| {
        Some(M::Panel(PanelMessage::CancelForward))
    }));
    let body = column()
        .pt(px(12.0))
        .gap(px(10.0))
        .child(labelled("Namespace", &namespace, cx))
        .child(labelled("Pod", &pod, cx))
        .child(labelled("Local port", &local, cx))
        .child(labelled("Pod port", &remote, cx))
        .children(problem.read(cx).map(|text| error(text.into(), cx)));
    let focus = Some(namespace.focus_handle(cx));
    let table = table.clone();
    let go = move |cx: &mut App| {
        let typed = [&namespace, &pod, &local, &remote].map(|field| field.read(cx).value());
        let [namespace, pod, local, remote] = &typed;
        match forward_request(namespace, pod, local, remote) {
            Ok(request) => {
                let message = M::Panel(PanelMessage::StartForward(request));
                table.update(cx, |table, cx| table.send(message, cx));
            }
            Err(text) => problem.update(cx, |problem, cx| {
                *problem = Some(text);
                cx.notify();
            }),
        }
    };
    let buttons = vec![
        cancel_button(&cancel),
        button("forward", "Forward")
            .primary()
            .on_click(move |_, _, cx| go(cx))
            .into_any_element(),
    ];
    let modal = Modal {
        id: "forward-dialog",
        title: "Port forward".into(),
        width: 420.0,
        cancel,
        focus,
    };
    modal.draw(body, buttons, window, cx)
}

fn values_list(table: &Table, values: Values, window: &mut Window, cx: &mut App) -> AnyElement {
    let p = colors(cx);
    let secret = values.secret;
    let kind = if secret { "Secret" } else { "ConfigMap" };
    let cancel: Rc<dyn Fn(&mut App)> =
        Rc::new(sends(table, |_| Some(M::Panel(PanelMessage::CloseValues))));
    let dim = |text: String| div().text_color(rgba(p.text_dimmed)).child(text);
    let list = column()
        .id("values")
        .overflow_y_scroll()
        .gap(px(14.0))
        .my(px(12.0))
        .max_h(window.viewport_size().height * 0.6);
    let list = match values.entries {
        None => list.child(dim("Loading…".into())),
        Some(Err(text)) => list.child(error(text, cx)),
        Some(Ok(entries)) if entries.is_empty() => {
            list.child(dim(format!("This {kind} is empty.")))
        }
        Some(Ok(entries)) => {
            list.children(entries.into_iter().map(|entry| Value { entry, secret }))
        }
    };
    let close = cancel.clone();
    let close = button("close", "Close")
        .secondary()
        .on_click(move |_, _, cx| close(cx))
        .into_any_element();
    let modal = Modal {
        id: "values-dialog",
        title: format!("Values of {kind} \"{}\"", values.name).into(),
        width: 640.0,
        cancel,
        focus: None,
    };
    modal.draw(list, vec![close], window, cx)
}

#[derive(IntoElement)]
struct Value {
    entry: ValueEntry,
    secret: bool,
}

/// What the user did with a value.
#[derive(Default)]
struct ValueState {
    shown: bool,
    copied: Option<Result<(), String>>,
}

impl RenderOnce for Value {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = colors(cx);
        let secret = self.secret;
        let ValueEntry { key, text, bytes } = self.entry;
        let id = ElementId::from(SharedString::from(key.clone()));
        let state = window.use_keyed_state(id.clone(), cx, |_, _| ValueState {
            shown: !secret,
            copied: None,
        });
        let ValueState { shown, copied } = state.read(cx);
        let (shown, copied) = (*shown, copied.clone());
        let mono = cx.theme().mono_font_family.clone();
        let dim = |text: String| div().text_color(rgba(p.text_dimmed)).child(text);
        let change = move |cx: &mut App, change: &dyn Fn(&mut ValueState)| {
            state.update(cx, |state, cx| {
                change(state);
                cx.notify();
            });
        };
        let toggle = text.is_some().then(|| {
            let change = change.clone();
            let label = if shown { "Hide" } else { "Show" };
            let button = button("toggle", label).secondary();
            button.on_click(move |_, _, cx| change(cx, &|state| state.shown = !state.shown))
        });
        let copy_button = text.clone().map(|text| {
            let label = match copied {
                Some(Ok(())) => "Copied",
                _ => "Copy",
            };
            button("copy", label).secondary().on_click(move |_, _, cx| {
                change(cx, &|state| state.copied = Some(copy(text.clone(), secret)))
            })
        });
        let head = row()
            .gap(px(8.0))
            .mb(px(4.0))
            .child(
                div()
                    .font_family(mono.clone())
                    .text_size(px(12.0))
                    .child(key),
            )
            .child(dim(format!("{bytes} bytes")))
            .child(div().flex_1())
            .children(toggle.filter(|_| secret))
            .children(copy_button);
        let value = match text {
            None => dim("Binary data".into()).into_any_element(),
            Some(_) if !shown => dim("••••••••".into()).into_any_element(),
            Some(text) => div()
                .id("text")
                .overflow_y_scroll()
                .max_h(px(220.0))
                .px(px(10.0))
                .py(px(8.0))
                .bg(rgba(p.bg_secondary))
                .border_1()
                .border_color(rgba(p.border))
                .rounded(cx.theme().radius)
                .font_family(mono)
                .text_size(px(12.0))
                .child(selectable("value", text))
                .into_any_element(),
        };
        column()
            .id(id)
            .flex_none()
            .child(head)
            .child(value)
            .children(copied.and_then(Result::err).map(|text| error(text, cx)))
    }
}
