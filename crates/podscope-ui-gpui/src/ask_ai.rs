//! The Ask AI panel at the right of the window. It is hidden and not closed, so
//! an answer goes on being written.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::ask_ai::{Around, AskAi, AskMessage as M, Outside};
use podscope_core::chat::{self, Msg};
use podscope_core::main_window::WindowMessage as W;
use podscope_core::object_menu::ToolIcon;
use podscope_core::workspace::AskResource;
use podscope_settings::{load_panel_width, save_panel_width, PanelKind, PromptShortcut};

use crate::ask_ai_dialogs as dialogs;
use crate::dialogs::FocusBefore;
use crate::dock::follow_mouse;
use crate::frame::Main;
use crate::markdown::{copy_button, markdown};
use crate::part::Part;
use crate::theme::colors;
use crate::widgets::{button, column, focus_line, hint, icon, row, selectable};

pub type Chat = Entity<Part<AskAi>>;

/// Says something to the chat when something is clicked.
pub fn tells(
    chat: &Chat,
    message: impl Fn() -> M + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let chat = chat.clone();
    move |_, _, cx| {
        cx.stop_propagation();
        chat.update(cx, |chat, cx| chat.send(message(), cx));
    }
}

#[cfg(not(test))]
fn outside(_: &App) -> Arc<dyn Outside> {
    Arc::new(podscope_core::ask_ai::Real::default())
}

/// The tests have no provider, and nothing of whoever runs them.
#[cfg(test)]
fn outside(cx: &App) -> Arc<dyn Outside> {
    use podscope_core::test_support::FakeOutside;
    let fake = cx.try_global::<FakeAi>().map(|fake| fake.0.clone());
    fake.unwrap_or_else(|| FakeOutside::new([]))
}

#[cfg(test)]
pub struct FakeAi(pub Arc<podscope_core::test_support::FakeOutside>);

/// The sidebar and a page that can still be used, next to the panel.
const LEAST_BESIDE: Pixels = px(760.0);

#[cfg(test)]
impl Global for FakeAi {}

pub struct AskPanel {
    main: Main,
    chat: Chat,
    /// What the chat knows of the window.
    around: Around,
    input: Entity<TextareaState>,
    scroll: ScrollHandle,
    /// The end of the conversation when it was last scrolled to.
    newest: (u64, bool, usize, usize),
    /// The messages up to there. The results of tools can be long, so they are
    /// not copied each time the panel is drawn.
    messages: Rc<[Msg]>,
    width: u16,
    /// Where the mouse was when it took the edge, and the width then.
    drag: Option<(Pixels, Pixels)>,
    before_dialog: FocusBefore,
    _subscriptions: [Subscription; 3],
}

impl AskPanel {
    pub fn new(main: Main, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let around = main.read(cx).model().around_ask();
        let model = AskAi::new(outside(cx), around.clone());
        let chat = cx.new(|cx| Part::new(model, |_, (), _| {}, cx));
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 7)
                .submit_on_enter(true)
                .placeholder(chat::INPUT_PLACEHOLDER)
        });
        let _subscriptions = [
            cx.observe(&main, Self::main_changed),
            cx.observe_in(&chat, window, |this, _, window, cx| {
                this.chat_changed(window, cx);
            }),
            cx.subscribe(&input, Self::typed),
        ];
        let mut panel = Self {
            newest: chat.read(cx).model().newest(),
            messages: chat.read(cx).model().messages().into(),
            main,
            chat,
            around,
            input,
            scroll: ScrollHandle::new(),
            width: load_panel_width(PanelKind::Ai),
            drag: None,
            before_dialog: FocusBefore::default(),
            _subscriptions,
        };
        panel.chat_changed(window, cx);
        panel
    }

    #[cfg(test)]
    pub fn chat(&self) -> Chat {
        self.chat.clone()
    }

    #[cfg(test)]
    pub fn input(&self) -> Entity<TextareaState> {
        self.input.clone()
    }

    fn main_changed(&mut self, main: Main, cx: &mut Context<Self>) {
        let around = main.read(cx).model().around_ask();
        if around != self.around {
            self.around = around.clone();
            self.send(M::Around(Box::new(around)), cx);
        }
    }

    fn chat_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.chat.read(cx).model();
        let newest = model.newest();
        let draft = SharedString::from(model.draft().to_string());
        let is_asking = model.is_open() && model.search_question().is_some();
        let has_dialog = is_asking || model.naming.is_some() || model.form.is_some();
        // Typing does not scroll away from what the user reads.
        if newest != self.newest {
            let (session, _, count, _) = newest;
            if (session, count) != (self.newest.0, self.newest.2) {
                self.messages = model.messages().into();
            }
            self.newest = newest;
            self.scroll.scroll_to_bottom();
        }
        if self.input.read(cx).value() != draft {
            self.input
                .update(cx, |input, cx| input.set_value(draft, window, cx));
        }
        self.before_dialog.follow(has_dialog, window, cx);
        cx.notify();
    }

    fn typed(&mut self, input: Entity<TextareaState>, event: &InputEvent, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change => {
                let text = input.read(cx).value().to_string();
                self.send(M::Draft(text), cx);
            }
            // With Shift it has added a line.
            InputEvent::PressEnter { shift: true, .. } => {}
            InputEvent::PressEnter { shift: false, .. } => self.send(M::Send, cx),
            InputEvent::Focus | InputEvent::Blur => {}
        }
    }

    fn send(&self, message: M, cx: &mut App) {
        self.chat.update(cx, |chat, cx| chat.send(message, cx));
    }

    fn tells(
        &self,
        message: impl Fn() -> M + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        tells(&self.chat, message)
    }

    // ----------------------------------------------------------- width ---

    fn resize(&mut self, width: f32, cx: &mut Context<Self>) {
        let (min, max) = PanelKind::Ai.bounds();
        self.width = width.round().clamp(min.into(), max.into()) as u16;
        cx.notify();
    }

    fn resize_handle(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let (min, max) = PanelKind::Ai.bounds();
        div()
            .id("resize-ask-ai")
            .test_support()
            .role(Role::Splitter)
            .aria_label(chat::RESIZE_LABEL)
            .aria_orientation(accesskit::Orientation::Vertical)
            .aria_min_numeric_value(min.into())
            .aria_max_numeric_value(max.into())
            .aria_numeric_value(self.width.into())
            .tooltip(hint(format!(
                "{}: drag or use the arrow keys",
                chat::RESIZE_LABEL
            )))
            .absolute()
            .left(px(-4.0))
            .top_0()
            .bottom_0()
            .w(px(8.0))
            .cursor_col_resize()
            .tab_index(0)
            .hover(|style| style.bg(rgba(p.active_bg)))
            .focus_visible(|style| style.bg(rgba(p.accent)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    // The panel is narrower than what was saved in a small window.
                    let shown = px(this.width.into()).min(window.viewport_size().width * 0.6);
                    this.drag = Some((event.position.x, shown));
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let by = match event.keystroke.key.as_str() {
                    "left" => 16.0,
                    "right" => -16.0,
                    _ => return,
                };
                cx.stop_propagation();
                this.resize(f32::from(this.width) + by, cx);
                save_panel_width(PanelKind::Ai, this.width);
            }))
    }

    fn follow_drag(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let (start_x, start_width) = self.drag?;
        let (moved, done) = (cx.weak_entity(), cx.weak_entity());
        let moved = move |position: Point<Pixels>, _: &mut Window, cx: &mut App| {
            let width = start_width + start_x - position.x;
            // The window can be gone by then.
            let _ = moved.update(cx, |this, cx| this.resize(width.into(), cx));
        };
        let done = move |_: &mut Window, cx: &mut App| {
            let _ = done.update(cx, |this, cx| {
                this.drag = None;
                save_panel_width(PanelKind::Ai, this.width);
                cx.notify();
            });
        };
        Some(follow_mouse(CursorStyle::ResizeColumn, moved, done))
    }

    // ---------------------------------------------------------- header ---

    fn modes(&self, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let active = self.chat.read(cx).model().mode();
        let modes = chat::MODES.into_iter().map(|mode| {
            let (label, tip) = chat::mode_label(mode);
            let is_active = mode == active;
            row()
                .id(label)
                .test_support()
                .role(Role::RadioButton)
                .aria_label(label)
                .aria_selected(is_active)
                .tooltip(hint(tip))
                .tab_index(0)
                .px(px(10.0))
                .py(px(3.0))
                .text_size(px(11.5))
                .text_color(rgba(p.text_secondary))
                .cursor_pointer()
                .when(is_active, |this| {
                    this.bg(rgba(p.selected)).text_color(rgba(p.text_accent))
                })
                .hover(|style| style.bg(rgba(p.hover)).text_color(rgba(p.text_accent)))
                .focus_visible(|style| style.shadow(focus_line(p)))
                .on_click(self.tells(move || M::Mode(mode)))
                .child(label)
        });
        row()
            .id("ask-ai-mode")
            .role(Role::RadioGroup)
            .aria_label(chat::MODE_LABEL)
            .flex_none()
            .border_1()
            .border_color(rgba(p.border))
            .rounded(cx.theme().radius)
            .overflow_hidden()
            .children(modes)
    }

    fn header(&self, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let model = self.chat.read(cx).model();
        let tool = |id: &'static str, label: &'static str, tip: &'static str| {
            Button::new(id)
                .ghost()
                .small()
                .label(label)
                .accessibility_label(tip)
                .tooltip(tip)
        };
        let main = self.main.clone();
        row()
            .flex_none()
            .gap(px(4.0))
            .px(px(10.0))
            .py(px(6.0))
            .border_b_1()
            .border_color(rgba(p.border))
            .bg(rgba(p.bg_secondary))
            .child(assistant(17.0, cx))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .mr(px(4.0))
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(p.text_accent))
                    .child(chat::TITLE),
            )
            .child(self.modes(cx))
            .child(div().flex_1())
            .child(
                tool("ask-ai-seen", "ⓘ", chat::SEEN_TITLE)
                    .aria_expanded(model.shows_seen)
                    .on_click(self.tells(|| M::ToggleSeen)),
            )
            .child(
                tool("ask-ai-settings", "⚙", chat::SETTINGS_TIP)
                    .on_click(self.tells(|| M::OpenSettings)),
            )
            .child(
                tool("ask-ai-new", "✚", chat::NEW_CHAT_TIP)
                    .disabled(model.is_busy())
                    .on_click(self.tells(|| M::NewChat)),
            )
            .child(
                tool("ask-ai-close", "✕", chat::CLOSE_TIP)
                    .on_click(crate::widgets::sends(&main, || W::CloseAsk)),
            )
    }

    fn seen(&self, cx: &App) -> Option<impl IntoElement> {
        let p = colors(cx);
        let model = self.chat.read(cx).model();
        let rows = model.seen().into_iter().map(|(name, value)| {
            div()
                .flex()
                .gap(px(8.0))
                .my(px(3.0))
                .child(
                    div()
                        .flex_none()
                        .w(px(84.0))
                        .text_color(rgba(p.text_dimmed))
                        .child(name),
                )
                .child(div().flex_1().min_w_0().child(value))
        });
        model.shows_seen.then(|| {
            column()
                .id("ask-ai-seen-list")
                .test_support()
                .role(Role::Group)
                .aria_label(chat::SEEN_TITLE)
                .flex_none()
                .px(px(12.0))
                .py(px(10.0))
                .border_b_1()
                .border_color(rgba(p.border))
                .bg(rgba(p.bg_secondary))
                .text_size(px(12.0))
                .text_color(rgba(p.text_secondary))
                .child(
                    div()
                        .mb(px(6.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgba(p.text_accent))
                        .child(chat::SEEN_TITLE),
                )
                .children(rows)
                .child(
                    div()
                        .mt(px(8.0))
                        .text_color(rgba(p.text_dimmed))
                        .child(chat::TOOLS_NOTE),
                )
        })
    }

    // ---------------------------------------------------- conversation ---

    fn welcome(&self, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let is_configured = self.chat.read(cx).model().is_configured();
        let configure = (!is_configured).then(|| {
            button("ask-ai-configure", chat::CONFIGURE)
                .primary()
                .on_click(self.tells(|| M::OpenSettings))
        });
        column()
            .m_auto()
            .max_w(px(320.0))
            .items_center()
            .gap(px(14.0))
            .text_center()
            .text_size(px(13.0))
            .line_height(relative(1.55))
            .text_color(rgba(p.text_secondary))
            .child(assistant(44.0, cx))
            .child(chat::welcome_text(is_configured))
            .children(configure)
    }

    /// The messages, and what is being written.
    fn conversation(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chat = self.chat.clone();
        let p = colors(cx);
        let model = chat.read(cx).model();
        let session = model.newest().0;
        let messages = self.messages.clone();
        let writes = model.is_busy().then(|| model.streamed().to_string());
        let is_empty = model.is_empty();
        let shown = messages.iter().enumerate().map(|(place, message)| {
            // A new conversation starts with everything closed.
            let id = SharedString::from(format!("message-{session}-{place}"));
            draw_message(id, message, window, cx)
        });
        let shown: Vec<_> = shown.collect();
        let writes = writes.map(|text| match text.is_empty() {
            true => div()
                .id("ask-ai-thinking")
                .test_support()
                .role(Role::Status)
                .aria_label(chat::THINKING)
                .flex_none()
                .italic()
                .text_size(px(13.0))
                .text_color(rgba(p.text_dimmed))
                .child(chat::THINKING)
                .into_any_element(),
            false => div()
                .flex_none()
                .w_full()
                .child(markdown("writes", &text, window, cx))
                .into_any_element(),
        });
        column()
            .id("ask-ai-conversation")
            .test_support()
            .role(Role::Log)
            .aria_label(chat::CONVERSATION_LABEL)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .gap(px(10.0))
            .p(px(12.0))
            .when(is_empty, |this| this.child(self.welcome(cx)))
            .children(shown)
            .children(writes)
    }

    // ----------------------------------------------------------- input ---

    fn attached(&self, resource: &AskResource, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let namespace = resource.namespace.clone();
        let namespace = namespace.map(|name| div().text_color(rgba(p.text_dimmed)).child(name));
        let detach = Button::new("ask-ai-detach")
            .ghost()
            .xsmall()
            .label("✕")
            .accessibility_label(chat::DETACH_TIP)
            .tooltip(chat::DETACH_TIP)
            .on_click(self.tells(|| M::DetachResource));
        row()
            .self_start()
            .max_w_full()
            .gap(px(6.0))
            .pl(px(8.0))
            .pr(px(2.0))
            .py(px(1.0))
            .bg(rgba(p.bg_primary))
            .border_1()
            .border_color(rgba(p.border))
            .rounded(cx.theme().radius)
            .text_size(px(11.5))
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(rgba(p.accent))
                    .child(resource.kind.to_uppercase()),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(rgba(p.text_accent))
                    .child(resource.name.clone()),
            )
            .children(namespace)
            .child(detach)
    }

    fn prompt(&self, place: usize, prompt: &PromptShortcut, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let (inserted, removed) = (prompt.prompt.clone(), prompt.clone());
        let line = |text: &str| div().w_full().truncate().child(text.replace('\n', " "));
        let select = column()
            .id("insert")
            .test_support()
            .role(Role::Button)
            .aria_label(prompt.label.clone())
            .tooltip(hint(prompt.prompt.clone()))
            .tab_index(0)
            .flex_1()
            .min_w_0()
            .px(px(6.0))
            .py(px(4.0))
            .cursor_pointer()
            .focus_visible(|style| style.shadow(focus_line(p)))
            .on_click(self.tells(move || M::InsertPrompt(inserted.clone())))
            .child(
                line(&prompt.label)
                    .text_size(px(11.5))
                    .text_color(rgba(p.text_accent)),
            )
            .child(
                line(&prompt.prompt)
                    .text_size(px(10.5))
                    .text_color(rgba(p.text_dimmed)),
            );
        let remove = Button::new("remove")
            .ghost()
            .xsmall()
            .label("✕")
            .accessibility_label(chat::REMOVE_PROMPT_TIP)
            .tooltip(chat::REMOVE_PROMPT_TIP)
            .on_click(self.tells(move || M::RemovePrompt(removed.clone())));
        row()
            .id(("saved-prompt", place))
            .test_support()
            .gap(px(4.0))
            .px(px(5.0))
            .py(px(3.0))
            .hover(|style| style.bg(rgba(p.hover)))
            .child(select)
            .child(remove)
    }

    /// The saved prompts, above the buttons for them.
    fn prompt_menu(&self, cx: &App) -> Option<impl IntoElement> {
        let p = colors(cx);
        let model = self.chat.read(cx).model();
        let prompts = model.prompts().iter().enumerate();
        let prompts = prompts.map(|(place, prompt)| self.prompt(place, prompt, cx));
        model.shows_prompts.then(|| {
            column()
                .id("saved-prompts")
                .test_support()
                .role(Role::Group)
                .aria_label(chat::PROMPTS_TITLE)
                .occlude()
                .absolute()
                .left_0()
                .bottom(relative(1.0))
                .mb(px(7.0))
                .w(px(360.0))
                .max_w_full()
                .max_h(px(320.0))
                .overflow_y_scroll()
                .py(px(4.0))
                .bg(rgba(p.bg_primary))
                .border_1()
                .border_color(rgba(p.border_faint))
                .rounded(cx.theme().radius)
                .shadow_lg()
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(7.0))
                        .border_b_1()
                        .border_color(rgba(p.border))
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgba(p.text_dimmed))
                        .child(chat::PROMPTS_TITLE.to_uppercase()),
                )
                .children(prompts)
        })
    }

    fn prompt_tools(&self, cx: &App) -> impl IntoElement {
        let model = self.chat.read(cx).model();
        let label = match model.prompts().len() {
            0 => chat::PROMPTS.to_string(),
            count => format!("{} {count}", chat::PROMPTS),
        };
        row()
            .relative()
            .w_full()
            .gap(px(6.0))
            .child(
                Button::new("ask-ai-prompts")
                    .outline()
                    .xsmall()
                    .label(label)
                    .tooltip(chat::PROMPTS_TIP)
                    .aria_expanded(model.shows_prompts)
                    .disabled(model.prompts().is_empty())
                    .on_click(self.tells(|| M::TogglePrompts)),
            )
            .child(
                Button::new("ask-ai-save-draft")
                    .outline()
                    .xsmall()
                    .label(chat::SAVE_DRAFT)
                    .tooltip(chat::SAVE_DRAFT_TIP)
                    .disabled(!model.can_name_draft())
                    .on_click(self.tells(|| M::NameDraft)),
            )
            .children(self.prompt_menu(cx))
    }

    fn question(&self, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let model = self.chat.read(cx).model();
        let (is_busy, is_connected) = (model.is_busy(), model.is_connected());
        let notice = (!is_connected).then(|| {
            div()
                .text_size(px(11.5))
                .text_color(rgba(p.warning))
                .child(chat::DISCONNECTED_NOTE)
        });
        let send = Button::new("ask-ai-send")
            .primary()
            .size(px(34.0))
            .p_0()
            .label(if is_busy { "■" } else { "➤" })
            .accessibility_label(chat::send_label(is_busy))
            .tooltip(chat::send_label(is_busy))
            .disabled(!model.can_send_or_stop())
            .on_click(self.tells(move || if is_busy { M::Stop } else { M::Send }));
        column()
            .flex_none()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(8.0))
            .border_t_1()
            .border_color(rgba(p.border))
            .bg(rgba(p.bg_secondary))
            .children(notice)
            .children(model.resource().map(|resource| self.attached(resource, cx)))
            .child(self.prompt_tools(cx))
            .child(
                row()
                    .items_end()
                    .gap(px(8.0))
                    .child(
                        div().flex_1().min_w_0().child(
                            Textarea::new(&self.input)
                                .aria_label(chat::INPUT_LABEL)
                                .disabled(!is_connected)
                                .bg(rgba(p.bg_main))
                                .text_size(px(13.0)),
                        ),
                    )
                    .child(send),
            )
            .child(
                div()
                    .text_center()
                    .text_size(px(10.5))
                    .text_color(rgba(p.text_dimmed))
                    .child(chat::DISCLAIMER),
            )
    }
}

fn assistant(size: f32, cx: &App) -> impl IntoElement {
    icon(ToolIcon::Assistant.strokes())
        .size(px(size))
        .text_color(rgba(colors(cx).accent))
}

/// A line that opens and closes what is below it.
pub fn disclosure(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    color: u32,
    body: Option<impl FnOnce(&mut Window, &mut App) -> AnyElement>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let (id, title) = (id.into(), title.into());
    let p = colors(cx);
    let open = window.use_keyed_state((id.clone(), "open"), cx, |_, _| false);
    let is_open = *open.read(cx);
    let line = row()
        .id(id)
        .test_support()
        .role(Role::Button)
        .aria_label(title.clone())
        .aria_expanded(is_open)
        .tab_index(0)
        .gap(px(6.0))
        .text_size(px(12.0))
        .text_color(rgba(color))
        .cursor_pointer()
        .focus_visible(|style| style.shadow(focus_line(p)))
        .on_click(move |_, _, cx| {
            open.update(cx, |open, cx| {
                *open = !*open;
                cx.notify();
            });
        })
        .child(if is_open { "▾" } else { "▸" })
        .child(title);
    let body = body.filter(|_| is_open).map(|body| body(window, cx));
    column().w_full().child(line).children(body)
}

/// What a tool was given or what it returned.
fn tool_text(
    id: SharedString,
    text: &str,
) -> impl FnOnce(&mut Window, &mut App) -> AnyElement + use<'_> {
    move |_, cx| {
        let p = colors(cx);
        div()
            .id((ElementId::from(id.clone()), "scroll"))
            .mt(px(4.0))
            .px(px(8.0))
            .py(px(6.0))
            .max_h(px(220.0))
            .overflow_y_scroll()
            .bg(rgba(p.bg_code))
            .text_color(rgba(p.text_code))
            .rounded(cx.theme().radius)
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(px(11.5))
            .child(selectable((ElementId::from(id), "text"), text.to_string()))
            .into_any_element()
    }
}

/// A message with a button to copy it, which the mouse brings out.
fn with_copy(id: SharedString, text: &str, body: Div, window: &mut Window, cx: &mut App) -> Div {
    let p = colors(cx);
    let own = ElementId::from(id.clone());
    let copy = copy_button((own, "copy-message"), chat::COPY_TIP, text, window, cx);
    body.relative().group(id.clone()).child(
        div()
            .absolute()
            .right_0()
            .bottom(px(-6.0))
            .opacity(0.0)
            .group_hover(id, |style| style.opacity(1.0))
            .bg(rgba(p.bg_primary))
            .border_1()
            .border_color(rgba(p.border))
            .rounded(cx.theme().radius)
            .text_size(px(10.5))
            .child(copy),
    )
}

fn draw_message(id: SharedString, message: &Msg, window: &mut Window, cx: &mut App) -> AnyElement {
    let p = colors(cx);
    let inner = ElementId::from((ElementId::from(id.clone()), "text"));
    let named = |role: Role, label: &str| {
        let message = div().id(id.clone()).test_support().role(role);
        message.aria_label(label.to_string()).flex_none()
    };
    match message {
        Msg::User { text } => {
            let body = column()
                .child(
                    div()
                        .mb(px(3.0))
                        .text_right()
                        .text_size(px(10.5))
                        .text_color(rgba(p.text_dimmed))
                        .child(chat::USER.to_uppercase()),
                )
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(cx.theme().radius)
                        .bg(rgba(p.selected))
                        .text_size(px(13.0))
                        .line_height(relative(1.5))
                        .child(selectable(inner, text.clone())),
                );
            named(Role::Article, text)
                .self_end()
                .max_w(relative(0.88))
                .child(with_copy(id.clone(), text, body, window, cx))
                .into_any_element()
        }
        Msg::Assistant { text } => {
            let body = markdown(inner, text, window, cx);
            named(Role::Article, text)
                .w_full()
                .child(with_copy(id.clone(), text, body, window, cx))
                .into_any_element()
        }
        Msg::ToolCall { name, args } => {
            let body = chat::has_arguments(args).then(|| tool_text(id.clone(), args));
            disclosure(id, chat::call_title(name), p.text_dimmed, body, window, cx)
                .flex_none()
                .into_any_element()
        }
        Msg::ToolResult { name, ok, detail } => {
            let color = if *ok { p.ok } else { p.error_text };
            let body = Some(tool_text(id.clone(), detail));
            disclosure(id, chat::result_title(name, *ok), color, body, window, cx)
                .flex_none()
                .into_any_element()
        }
        Msg::Error { text } => named(Role::Alert, text)
            .w_full()
            .px(px(10.0))
            .py(px(7.0))
            .rounded(cx.theme().radius)
            .bg(rgba(p.bg_err_tint))
            .text_color(rgba(p.error_text))
            .text_size(px(12.5))
            .child(selectable(inner, text.clone()))
            .into_any_element(),
    }
}

impl AskPanel {
    /// How much of the window the page leaves to the panel. In a narrow window
    /// the panel lies above the page instead.
    pub fn beside(&self, window: &Window, cx: &App) -> Option<Pixels> {
        let all = window.viewport_size().width;
        let is_open = self.chat.read(cx).model().is_open();
        let width = px(self.width.into()).min(all * 0.6);
        (is_open && all - width >= LEAST_BESIDE).then_some(width)
    }
}

impl Render for AskPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let is_open = self.chat.read(cx).model().is_open();
        let is_above = self.beside(window, cx).is_none();
        let drawer = is_open.then(|| {
            column()
                .id("ask-ai-panel")
                .test_support()
                .role(Role::Complementary)
                .aria_label(chat::TITLE)
                .occlude()
                .absolute()
                .top_0()
                .right_0()
                .bottom_0()
                .w(px(self.width.into()))
                .max_w(relative(0.6))
                .bg(rgba(p.bg_primary))
                .border_l_1()
                .border_color(rgba(p.border))
                .when(is_above, |this| this.shadow_lg())
                .child(self.header(cx))
                .children(self.seen(cx))
                .child(self.conversation(window, cx))
                .child(self.question(cx))
                .child(self.resize_handle(cx))
                .children(self.follow_drag(cx))
        });
        let dialogs = dialogs::draw(&self.chat, window, cx);
        // Lets the mouse through to the page beside the panel.
        div()
            .absolute()
            .inset_0()
            .children(drawer)
            .children(dialogs)
    }
}
