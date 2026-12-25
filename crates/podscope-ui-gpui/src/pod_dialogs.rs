//! The dialogs about a Pod that lie above the whole window, because they open
//! from the pages and from the dock.

use std::rc::Rc;

use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::Disableable;
use gpui_kit::*;
use podscope_core::debug_container::{self as text, DebugForm, DebugFormRequest, DebugMessage};
use podscope_core::dock::DockRequest;
use podscope_core::k8s::ClusterConn;
use podscope_core::main_window::WindowMessage as W;
use podscope_core::object_menu::PodDialog;

use crate::dialogs::{self, Modal};
use crate::form_fields::{below, gives, tick_box, DropDown, TextField};
use crate::frame::Frame;
use crate::part::Part;
use crate::theme::colors;
use crate::widgets::{button, column, unless, warning};

pub fn open(
    conn: ClusterConn,
    dialog: PodDialog,
    frame: WeakEntity<Frame>,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    match dialog {
        PodDialog::Debug {
            namespace,
            pod,
            container,
        } => {
            let form = DebugForm::new(conn, &namespace, &pod, container);
            let ask = move |_: &mut Part<DebugForm>, request, cx: &mut Context<_>| match request {
                DebugFormRequest::OpenTerminal(container) => {
                    let request = DockRequest::Debug(container);
                    Frame::later(&frame, cx, |frame, cx| frame.send(W::OpenDock(request), cx));
                }
                DebugFormRequest::Close => Frame::close_dialog(&frame, cx),
            };
            let form = cx.new(|cx| Part::new(form, ask, cx));
            cx.new(|cx| DebugDialog::new(form, window, cx)).into()
        }
    }
}

/// Asks what is needed to add a debug container.
pub struct DebugDialog {
    form: Entity<Part<DebugForm>>,
    image: TextField,
    target: DropDown,
    _form: Subscription,
}

impl DebugDialog {
    fn new(form: Entity<Part<DebugForm>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let image = form.read(cx).model().image.clone();
        let mut dialog = Self {
            image: TextField::new("", image, gives(&form, DebugMessage::Image), window, cx),
            target: DropDown::new(gives(&form, DebugMessage::Target), window, cx),
            _form: cx.observe_in(&form, window, |this, _, window, cx| this.follow(window, cx)),
            form,
        };
        dialog.follow(window, cx);
        dialog
    }

    #[cfg(test)]
    pub fn form(&self) -> Entity<Part<DebugForm>> {
        self.form.clone()
    }

    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.form.read(cx).model();
        let (image, target, targets) = (form.image.clone(), form.target.clone(), form.targets());
        self.image.follow(&image, window, cx);
        self.target.follow(targets, &target, window, cx);
        cx.notify();
    }

    fn body(&self, form: &DebugForm, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let image = self.image.draw("image", text::IMAGE, form.busy);
        let nothing = match form.is_loaded {
            true => text::LOOK_INTO_NOTHING,
            false => text::LOADING,
        };
        let disabled = form.busy || !form.is_loaded;
        let target = self
            .target
            .draw("look-into", text::LOOK_INTO, nothing, disabled);
        let without_root = tick_box(
            "without-root",
            text::WITHOUT_ROOT,
            form.without_root,
            form.busy,
            gives(&self.form, DebugMessage::WithoutRoot),
        );
        let small = div().text_size(px(11.5)).text_color(rgba(p.text_dimmed));
        let error = form.error.clone().map(|text| dialogs::error(text, cx));
        let hint = form.is_root_refused.then(|| {
            let hint = warning("try-without-root", text::TRY_WITHOUT_ROOT, cx);
            hint.test_support().mt(px(8.0))
        });
        column()
            .mt(px(12.0))
            .gap(px(10.0))
            .child(below(text::IMAGE, image, cx))
            .child(below(text::LOOK_INTO, target, cx))
            .child(
                column()
                    .gap(px(2.0))
                    .child(without_root)
                    .child(small.child(text::WITHOUT_ROOT_HINT)),
            )
            .child(div().text_color(rgba(p.text_secondary)).child(text::STAYS))
            .children(error)
            .children(hint)
    }
}

impl Render for DebugDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form = self.form.read(cx).model();
        let give = gives(&self.form, |message: DebugMessage| message);
        let give = Rc::new(give);
        let (cancel, add) = (give.clone(), give);
        let modal = Modal {
            id: "debug-dialog",
            title: form.title().into(),
            width: 460.0,
            cancel: Rc::new(move |cx| cancel(DebugMessage::Close, cx)),
            focus: None,
        };
        let label = if form.busy { text::ADDING } else { text::ADD };
        let add = button("add", label)
            .primary()
            .disabled(!form.can_add())
            .on_click(move |_, _, cx| add(DebugMessage::Add, cx));
        let buttons = vec![
            dialogs::cancel_button(&modal.cancel),
            unless(add, form.blocked()).into_any_element(),
        ];
        let body = self.body(form, cx).into_any_element();
        modal.draw(body, buttons, window, cx)
    }
}
