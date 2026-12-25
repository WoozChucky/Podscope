//! The dialogs of the table and of its panel.

use std::rc::Rc;

use gpui_kit::base::{Dialog, TestSupportExt};
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Editor, Input, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::actions::{also_deleted, with_replicas, Action};
use podscope_core::clipboard::copy;
use podscope_core::example;
use podscope_core::object_menu::{kind_of, ValueEntry};
use podscope_core::object_panel::{ObjectPanel, PanelMessage, Values};
use podscope_core::port_forward_view::forward_request;
use podscope_core::resource_table::{ResourceTable, TableMessage as M};
use podscope_core::review_dialog::REVIEW;
use podscope_core::rows::RowView;
use podscope_kube::portforward::ForwardRequest;

use crate::object_menu::{Owner, Table};
use crate::review::{self, Access};
use crate::theme::colors;
use crate::widgets::{button, column, row, selectable};
use crate::yaml;

type Cancel = Rc<dyn Fn(&mut App)>;
type Apply = Rc<dyn Fn(String, &mut App)>;

/// What had the focus before a dialog took it, to give it back.
#[derive(Default)]
pub struct FocusBefore(Option<Option<FocusHandle>>);

impl FocusBefore {
    /// Call this when a dialog may have opened or closed.
    pub fn follow(&mut self, has_dialog: bool, window: &mut Window, cx: &mut App) {
        if has_dialog && self.0.is_none() {
            self.0 = Some(window.focused(cx));
        } else if !has_dialog {
            if let Some(focus) = self.0.take().flatten() {
                focus.focus(window, cx);
            }
        }
    }
}

/// Whether the table has a dialog open.
pub fn is_open(table: &ResourceTable) -> bool {
    is_panel_open(&table.panel) || table.creating.is_some() || table.asking_to_delete
}

/// Whether one of the dialogs for an object is open.
pub fn is_panel_open(panel: &ObjectPanel) -> bool {
    panel.confirming.is_some()
        || panel.editing.is_some()
        || panel.forwarding.is_some()
        || panel.values.is_some()
}

/// The dialogs that are open.
pub fn draw(table: &Table, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
    let mut open = draw_panel(&Owner::Resources(table.clone()), window, cx);
    let model = table.read(cx).model();
    let creating = model.creating.clone();
    let example = creating.as_ref().and_then(|_| model.example());
    let deleting = model.asking_to_delete.then(|| delete_list(model));
    let sends = |message: fn() -> M| -> Cancel {
        let table = table.clone();
        Rc::new(move |cx| table.update(cx, |table, cx| table.send(message(), cx)))
    };
    if let Some(creating) = creating {
        let (read, sent, table) = (table.clone(), table.clone(), table.clone());
        let review = Access {
            read: Rc::new(move |cx| read.read(cx).model().review.as_ref()),
            send: Rc::new(move |message, cx| {
                sent.update(cx, |table, cx| table.send(M::InReview(message), cx));
            }),
        };
        let form = YamlForm {
            review,
            number: 0,
            busy_label: "Creating…",
            id: "create-yaml",
            title: "Create resource from YAML".into(),
            initial: String::new(),
            example,
            apply_label: creating.apply_label(),
            error: creating.error,
            busy: creating.busy,
            apply: Rc::new(move |yaml, cx| {
                table.update(cx, |table, cx| table.send(M::Create(yaml), cx));
            }),
            cancel: sends(|| M::CancelCreate),
        };
        open.push(form.draw(window, cx));
    }
    if let Some((title, list)) = deleting {
        let (go, cancel) = (sends(|| M::DeleteChecked), sends(|| M::CancelDelete));
        open.push(delete(go, cancel, title, list, window, cx));
    }
    open
}

/// The dialogs for an object that are open.
pub fn draw_panel(owner: &Owner, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
    let panel = owner.panel(cx);
    let confirming = panel.confirming.clone();
    let editing = panel.editing.clone();
    let forwarding = panel.forwarding.clone();
    let values = panel.values.clone();
    let sends = |message: fn() -> PanelMessage| -> Cancel {
        let owner = owner.clone();
        Rc::new(move |cx| owner.send(message(), cx))
    };

    let mut open = Vec::new();
    if let Some((row, action)) = confirming {
        let cancel = sends(|| PanelMessage::CancelConfirm);
        open.push(confirm(owner, cancel, &row, action, window, cx));
    }
    if let Some(editing) = editing {
        let (read, sent, owner) = (owner.clone(), owner.clone(), owner.clone());
        let review = Access {
            read: Rc::new(move |cx| read.panel(cx).review.as_ref()),
            send: Rc::new(move |message, cx| sent.send(PanelMessage::InReview(message), cx)),
        };
        let form = YamlForm {
            review,
            number: editing.number,
            busy_label: "Loading…",
            id: "edit-yaml",
            title: editing.title(),
            initial: editing.initial,
            error: editing.error,
            busy: editing.busy,
            example: None,
            apply_label: REVIEW,
            apply: Rc::new(move |yaml, cx| owner.send(PanelMessage::ApplyEdit(yaml), cx)),
            cancel: sends(|| PanelMessage::CancelEdit),
        };
        open.push(form.draw(window, cx));
    }
    if let Some(forward) = forwarding {
        let initial = ForwardFields {
            namespace: forward.namespace,
            pod: forward.pod,
            local_port: forward.local_port.to_string(),
            pod_port: forward.pod_port.to_string(),
        };
        let owner = owner.clone();
        let go = move |request, cx: &mut App| owner.send(PanelMessage::StartForward(request), cx);
        let cancel = sends(|| PanelMessage::CancelForward);
        open.push(port_forward(initial, go, cancel, window, cx));
    }
    if let Some(values) = values {
        let close = sends(|| PanelMessage::CloseValues);
        open.push(values_list(close, values, window, cx));
    }
    open
}

/// The frame of a dialog. Escape and a click beside it do the same as `cancel`.
pub struct Modal {
    pub id: &'static str,
    pub title: SharedString,
    pub width: f32,
    pub cancel: Cancel,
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
        self.draw_in_layer((0, true), body, buttons, window, cx)
    }

    /// Like [`Modal::draw`], when a dialog opens another one above it. `layer`
    /// is the number of dialogs below this one, and whether it is the last.
    pub fn draw_in_layer(
        self,
        layer: (usize, bool),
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
            .test_support()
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
            .layer(layer.0, layer.1)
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

pub fn cancel_button(cancel: &Cancel) -> AnyElement {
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

pub fn error(text: String, cx: &App) -> impl IntoElement + use<> {
    let p = colors(cx);
    div()
        .id("dialog-error-scroll")
        .test_support()
        .role(Role::Alert)
        .aria_label(text.clone())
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
    owner: &Owner,
    cancel: Cancel,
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
    let owner = owner.clone();
    let go = move |cx: &mut App| {
        if let Some(action) = chosen {
            owner.send(PanelMessage::Confirm(action), cx);
        }
    };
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
    go: Cancel,
    cancel: Cancel,
    title: String,
    list: Vec<(String, String, Option<String>)>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let p = colors(cx);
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
    /// The editor starts again with `initial` if this is another one.
    number: u32,
    /// Takes the place of the editor while it is shown.
    review: Access,
    title: String,
    initial: String,
    /// What can be put in as long as there is no text.
    example: Option<String>,
    error: Option<String>,
    busy: bool,
    apply_label: &'static str,
    /// What is going on if it is not a review.
    busy_label: &'static str,
    apply: Apply,
    cancel: Cancel,
}

impl YamlForm {
    fn draw(self, window: &mut Window, cx: &mut App) -> AnyElement {
        let p = colors(cx);
        let initial = self.initial;
        let key = SharedString::from(format!("{}-{}", self.id, self.number));
        // Below a review too, which keeps the text and the cursor in it.
        let editor = window.use_keyed_state(key, cx, |window, cx| {
            let editor = yaml::editor(initial, false, window, cx);
            editor.focus_handle(cx).focus(window, cx);
            editor
        });
        let editor = editor.read(cx).clone();
        if let Some(review) = review::draw(&self.review, &editor, window, cx) {
            return review;
        }
        let review = (self.review.read)(cx);
        let busy_label = review.map_or(self.busy_label, |review| review.busy_label());
        let cancel = self.cancel;
        let (apply, typed) = (self.apply, editor.clone());
        let go = move |cx: &mut App| {
            let yaml = typed.read(cx).value().to_string();
            apply(yaml, cx);
        };
        let label = if self.busy {
            busy_label
        } else {
            self.apply_label
        };
        let is_empty = editor.read(cx).value().is_empty();
        let example = self.example.filter(|_| is_empty).map(|text| {
            let editor = editor.clone();
            row()
                .mt(px(8.0))
                .gap(px(8.0))
                .text_size(px(12.0))
                .text_color(rgba(p.text_dimmed))
                .child(example::HINT)
                .child(
                    button("example", example::INSERT).on_click(move |_, window, cx| {
                        editor.update(cx, |editor, cx| editor.set_value(text.clone(), window, cx));
                    }),
                )
        });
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
            .children(example)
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

/// What the fields of the port forward form start with.
#[derive(Default)]
pub struct ForwardFields {
    pub namespace: String,
    pub pod: String,
    pub local_port: String,
    pub pod_port: String,
}

/// The form for a port forward. `start` only gets what is complete.
pub fn port_forward(
    initial: ForwardFields,
    start: impl Fn(ForwardRequest, &mut App) + 'static,
    cancel: Cancel,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let namespace = field(
        "Namespace",
        "e.g. kube-system",
        initial.namespace,
        window,
        cx,
    );
    let pod = field("Pod", "Pod name", initial.pod, window, cx);
    let local = field("Local port", "e.g. 8080", initial.local_port, window, cx);
    let remote = field("Pod port", "Port on the pod", initial.pod_port, window, cx);
    let problem = window.use_keyed_state("problem", cx, |_, _| None::<&'static str>);
    let body = column()
        .pt(px(12.0))
        .gap(px(10.0))
        .child(labelled("Namespace", &namespace, cx))
        .child(labelled("Pod", &pod, cx))
        .child(labelled("Local port", &local, cx))
        .child(labelled("Pod port", &remote, cx))
        .children(problem.read(cx).map(|text| error(text.into(), cx)));
    let focus = Some(namespace.focus_handle(cx));
    let go = move |cx: &mut App| {
        let typed = [&namespace, &pod, &local, &remote].map(|field| field.read(cx).value());
        let [namespace, pod, local, remote] = &typed;
        match forward_request(namespace, pod, local, remote) {
            Ok(request) => start(request, cx),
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

fn values_list(cancel: Cancel, values: Values, window: &mut Window, cx: &mut App) -> AnyElement {
    let p = colors(cx);
    let secret = values.secret;
    let kind = if secret { "Secret" } else { "ConfigMap" };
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
