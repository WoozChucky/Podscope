//! The dialogs about a Pod that lie above the whole window, because they open
//! from the pages and from the dock.

use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::radio::Radio;
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::*;
use podscope_core::copy_files::{self as words, CopyForm, CopyFormRequest, CopyMessage, Question};
use podscope_core::debug_container::{self as text, DebugForm, DebugFormRequest, DebugMessage};
use podscope_core::dock::DockRequest;
use podscope_core::k8s::ClusterConn;
use podscope_core::main_window::WindowMessage as W;
use podscope_core::object_menu::PodDialog;

use crate::dialogs::{self, Modal};
use crate::form_fields::{below, gives, plain, tick_box, DropDown, TextField};
use crate::frame::Frame;
use crate::part::Part;
use crate::theme::colors;
use crate::widgets::{button, column, row, unless, warning, Secondary};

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
        PodDialog::CopyFiles { namespace, pod } => {
            let form = CopyForm::new(conn, &namespace, &pod);
            let ask = move |_: &mut Part<CopyForm>, request, cx: &mut Context<_>| match request {
                CopyFormRequest::Close => Frame::close_dialog(&frame, cx),
            };
            let form = cx.new(|cx| Part::new(form, ask, cx));
            cx.new(|cx| CopyDialog::new(form, window, cx)).into()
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

/// Asks what to copy, and what to do about what is there already.
pub struct CopyDialog {
    form: Entity<Part<CopyForm>>,
    container: DropDown,
    there: TextField,
    here: TextField,
    _form: Subscription,
}

impl CopyDialog {
    fn new(form: Entity<Part<CopyForm>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = |message, window: &mut Window, cx: &mut Context<Self>| {
            TextField::new("", String::new(), gives(&form, message), window, cx)
        };
        let mut dialog = Self {
            there: field(CopyMessage::There, window, cx),
            here: field(CopyMessage::Here, window, cx),
            container: DropDown::new(gives(&form, CopyMessage::Container), window, cx),
            _form: cx.observe_in(&form, window, |this, _, window, cx| this.follow(window, cx)),
            form,
        };
        dialog.follow(window, cx);
        dialog
    }

    #[cfg(test)]
    pub fn form(&self) -> Entity<Part<CopyForm>> {
        self.form.clone()
    }

    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.form.read(cx).model();
        let (there, here) = (form.paths().there.clone(), form.paths().here.clone());
        let (containers, container) = (plain(form.containers.clone()), form.container.clone());
        self.there.follow(&there, window, cx);
        self.here.follow(&here, window, cx);
        self.container.follow(containers, &container, window, cx);
        cx.notify();
    }

    fn sends(&self, message: fn() -> CopyMessage) -> impl Fn(&mut App) + 'static {
        let form = self.form.clone();
        move |cx| form.update(cx, |form, cx| form.send(message(), cx))
    }

    /// Opens the chooser of the system for a file or a folder.
    fn choose(&self, label: &'static str, files: bool, disabled: bool) -> impl IntoElement {
        let form = self.form.downgrade();
        button(
            if files {
                "choose-file"
            } else {
                "choose-folder"
            },
            label,
        )
        .secondary_if(!disabled)
        .on_click(move |_, _, cx| {
            let picked = cx.prompt_for_paths(PathPromptOptions {
                files,
                directories: !files,
                multiple: false,
                prompt: None,
            });
            let form = form.clone();
            cx.spawn(async move |cx| {
                let Ok(Ok(Some(paths))) = picked.await else {
                    return;
                };
                let Some(path) = paths.first() else {
                    return;
                };
                let here = CopyMessage::Here(path.display().to_string());
                // The dialog can be closed by then.
                let _ = form.update(cx, |form, cx| form.send(here, cx));
            })
            .detach();
        })
    }

    fn body(&self, form: &CopyForm, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let nothing = match form.is_loaded {
            true => "",
            false => text::LOADING,
        };
        let disabled = form.busy || !form.is_loaded;
        let container = self
            .container
            .draw("container", words::CONTAINER, nothing, disabled);
        let ways = [(false, words::FROM_POD), (true, words::TO_POD)].map(|(to_pod, label)| {
            let give = gives(&self.form, CopyMessage::ToPod);
            Radio::new(label)
                .label(label)
                .small()
                .checked(form.to_pod == to_pod)
                .disabled(form.busy)
                .on_click(move |_, _, cx| give(to_pod, cx))
        });
        let ways = row()
            .id("way")
            .role(Role::RadioGroup)
            .aria_label(words::COPY)
            .gap(px(20.0))
            .children(ways);
        let (there, here) = match form.to_pod {
            true => (words::FOLDER_THERE, words::SOURCE_HERE),
            false => (words::PATH_THERE, words::FOLDER_HERE),
        };
        let choosers = match form.to_pod {
            true => vec![
                self.choose(words::CHOOSE_FILE, true, form.busy),
                self.choose(words::CHOOSE_FOLDER, false, form.busy),
            ],
            false => vec![self.choose(words::CHOOSE, false, form.busy)],
        };
        let field = div().flex_1().min_w_0();
        let field = field.child(self.here.draw("path-here", here, form.busy));
        let field_here = row().gap(px(6.0)).child(field).children(choosers);
        let field_there = self.there.draw("path-there", there, form.busy);
        // From where to where, as one reads it.
        let mut paths = vec![below(there, field_there, cx), below(here, field_here, cx)];
        if form.to_pod {
            paths.reverse();
        }
        let error = form.error.clone().map(|text| dialogs::error(text, cx));
        let small = div().text_size(px(11.5)).text_color(rgba(p.text_dimmed));
        column()
            .mt(px(12.0))
            .gap(px(10.0))
            .child(below(words::CONTAINER, container, cx))
            .child(ways)
            .children(paths)
            .child(small.child(words::GOES_ON))
            .children(error)
    }

    fn question(&self, question: &Question) -> impl IntoElement {
        // Paths can be long and have no spaces.
        let lines = question
            .text
            .lines()
            .map(|line| div().child(line.to_string()));
        column()
            .id("copy-question")
            .test_support()
            .role(Role::Alert)
            .aria_label(question.text.clone())
            .mt(px(12.0))
            .gap(px(8.0))
            .children(lines)
    }
}

impl Render for CopyDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form = self.form.read(cx).model();
        let question = form.question();
        let modal = Modal {
            id: "copy-dialog",
            title: form.title().into(),
            width: 560.0,
            // Escape goes one step back.
            cancel: Rc::new(self.sends(match question {
                Some(_) => || CopyMessage::Back,
                None => || CopyMessage::Close,
            })),
            focus: None,
        };
        let (body, buttons) = match question {
            Some(question) => {
                let (back, agree) = (modal.cancel.clone(), self.sends(|| CopyMessage::Agree));
                let back = button("back", words::BACK)
                    .secondary()
                    .on_click(move |_, _, cx| back(cx));
                let agree = button("agree", question.agree)
                    .danger()
                    .on_click(move |_, _, cx| agree(cx));
                let buttons = vec![
                    back.into_any_element(),
                    unless(agree, form.blocked()).into_any_element(),
                ];
                (self.question(question).into_any_element(), buttons)
            }
            None => {
                let copy = self.sends(|| CopyMessage::Copy);
                let copy = button("copy", words::COPY)
                    .primary()
                    .disabled(!form.can_copy())
                    .on_click(move |_, _, cx| copy(cx));
                let cancel = dialogs::cancel_button(&modal.cancel);
                let buttons = vec![cancel, unless(copy, form.blocked()).into_any_element()];
                (self.body(form, cx).into_any_element(), buttons)
            }
        };
        modal.draw(body, buttons, window, cx)
    }
}
