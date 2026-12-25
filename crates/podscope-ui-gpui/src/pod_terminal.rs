//! A shell in a container in a tab of the dock, drawn from
//! [`podscope_core::terminal_view`]. Its grid takes the room there is.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::dock::DockTab;
use podscope_core::k8s::ClusterConn;
use podscope_core::keyboard_types::{Code, Key, Modifiers as KeyModifiers};
use podscope_core::object_menu::PodDialog;
use podscope_core::selection::Place;
use podscope_core::terminal::{self, Color};
use podscope_core::terminal_session::{row_spans, SpanView};
use podscope_core::terminal_view::{
    TerminalMessage as M, TerminalView, DEBUG, DEBUG_HINT, HISTORY_TEXT, NO_SHELL_TEXT,
    RESTART_HINT,
};

use crate::dock::follow_mouse;
use crate::frame::Frame;
use crate::part::Part;
use crate::pod_logs::{letter_width, mono};
use crate::theme::colors;
use crate::widgets::{button, column, loading, row, Secondary};

/// Where all keys are for the shell.
pub const CONTEXT: &str = "Terminal";

/// New output is drawn at once, but not more often than a screen shows it.
const PAUSE: Duration = Duration::from_millis(16);
const ROW_HEIGHT: Pixels = px(20.0);
const FONT_SIZE: Pixels = px(12.0);
const PADDING: Point<Pixels> = point(px(10.0), px(8.0));

pub struct PodTerminal {
    terminal: Entity<Part<TerminalView>>,
    conn: ClusterConn,
    tab: DockTab,
    /// Opens the dialog for a debug container.
    frame: WeakEntity<Frame>,
    focus: FocusHandle,
    /// Whether its tab is in front.
    is_shown: bool,
    session: u64,
    /// Where the cells are in the window, and how wide each is.
    cells: Rc<Cell<(Bounds<Pixels>, Pixels)>>,
    /// The mouse is marking text.
    is_marking: bool,
    /// What the wheel was turned by that is not a whole row yet.
    turned: Pixels,
    /// What an input method has so far, before it is typed.
    composing: String,
    _terminal: Subscription,
}

impl PodTerminal {
    pub fn new(
        conn: ClusterConn,
        tab: DockTab,
        frame: WeakEntity<Frame>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let model = match tab.debug.clone() {
            Some(container) => TerminalView::in_debug_container(conn.clone(), container, PAUSE),
            None => {
                let container = tab.container.clone();
                TerminalView::new(conn.clone(), &tab.namespace, &tab.target, container, PAUSE)
            }
        };
        let terminal = cx.new(|cx| Part::new(model, |_, (), _| {}, cx));
        Self {
            _terminal: cx.observe_in(&terminal, window, |this, _, window, cx| {
                let session = this.terminal.read(cx).model().session();
                // Another shell takes the keyboard, as the first one did.
                if session != this.session {
                    this.session = session;
                    this.take_focus(window, cx);
                }
                cx.notify();
            }),
            terminal,
            conn,
            tab,
            frame,
            focus: cx.focus_handle(),
            is_shown: false,
            session: 0,
            cells: Rc::default(),
            is_marking: false,
            turned: px(0.0),
            composing: String::new(),
        }
    }

    #[cfg(test)]
    pub fn part(&self) -> Entity<Part<TerminalView>> {
        self.terminal.clone()
    }

    pub fn show(&mut self, is_shown: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.is_shown = is_shown;
        self.take_focus(window, cx);
    }

    fn take_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_shown {
            self.focus.focus(window, cx);
        }
    }

    fn model<'a>(&self, cx: &'a App) -> &'a TerminalView {
        self.terminal.read(cx).model()
    }

    fn send(&self, message: M, cx: &mut Context<Self>) {
        self.terminal
            .update(cx, |terminal, cx| terminal.send(message, cx));
    }

    fn copy(&self, cx: &mut Context<Self>) {
        if let Some(text) = self.model(cx).selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste_copied(&self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        if let Some(text) = text {
            self.send(M::Paste(text), cx);
        }
    }

    // -------------------------------------------------------- the keyboard ---

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let held = stroke.modifiers;
        let has_marked = self.model(cx).selected_text().is_some();
        match (stroke.key.as_str(), held.control, held.shift, held.alt) {
            ("c", true, true, false) => self.copy(cx),
            // Without marked text this stops what runs in the shell.
            ("c", true, false, false) if has_marked => {
                self.copy(cx);
                self.send(M::ClearSelection, cx);
            }
            ("v", true, true, false) | ("insert", false, true, false) => self.paste_copied(cx),
            // These two are for the window.
            ("f4" | "space", false, false, true) => return,
            _ => {
                let is_text = event.prefer_character_input || !(held.control || held.alt);
                let key = key_of(stroke);
                // Text comes in below, also from keys that take more than one.
                if held.platform || (is_text && matches!(key, Key::Character(_))) {
                    return;
                }
                let input = self
                    .model(cx)
                    .key(code_of(stroke), &key, modifiers_of(held));
                let Some(input) = input else {
                    return;
                };
                self.send(M::Input(input), cx);
            }
        }
        cx.stop_propagation();
    }

    // ----------------------------------------------------------- the mouse ---

    /// The cell at a place in the window. With `edge` it is the nearest edge
    /// between two cells.
    fn place(&self, position: Point<Pixels>, edge: bool, cx: &App) -> Place {
        let (cells, width) = self.cells.get();
        let view = self.model(cx).view();
        let inside = position - cells.origin;
        let line = (inside.y / ROW_HEIGHT).max(0.0) as usize;
        let line = line.min(view.rows.len().saturating_sub(1));
        let x = (inside.x / width.max(px(1.0))).max(0.0);
        let column = if edge { x.round() } else { x };
        let columns = view.rows.get(line).map_or(0, Vec::len);
        Place {
            line,
            column: (column as usize).min(columns),
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.is_marking = true;
        let place = self.place(event.position, event.click_count < 2, cx);
        self.send(M::SelectFrom(place, event.click_count), cx);
    }

    fn mark_to(&self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let (cells, _) = self.cells.get();
        // Beyond an edge the rows move.
        if position.y < cells.top() {
            self.send(M::Scroll(1), cx);
        } else if position.y > cells.bottom() {
            self.send(M::Scroll(-1), cx);
        }
        let place = self.place(position, true, cx);
        self.send(M::SelectTo(place), cx);
    }

    fn follow_marking(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let (moved, done) = (cx.entity(), cx.entity());
        self.is_marking.then(|| {
            follow_mouse(
                CursorStyle::IBeam,
                move |position, _, cx| moved.update(cx, |this, cx| this.mark_to(position, cx)),
                move |_, cx| {
                    done.update(cx, |this, cx| {
                        this.is_marking = false;
                        cx.notify();
                    });
                },
            )
        })
    }

    /// The shell has a history of its own, which no list scrolls.
    fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.turned += event.delta.pixel_delta(ROW_HEIGHT).y;
        let rows = (self.turned / ROW_HEIGHT).trunc();
        self.turned -= ROW_HEIGHT * rows;
        if rows != 0.0 {
            self.send(M::Scroll(rows as isize), cx);
        }
        cx.stop_propagation();
    }

    // --------------------------------------------------------- the drawing ---

    fn toolbar(&self, model: &TerminalView, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let terminal = self.terminal.clone();
        let restarted = self.terminal.clone();
        let choice = button("container", model.container.clone())
            .secondary()
            .max_w(px(280.0))
            .dropdown_caret(true)
            .tooltip("Container")
            .dropdown_menu(move |menu, _, cx| {
                let model = terminal.read(cx).model();
                let names = model.containers.iter().cloned();
                names.fold(menu, |menu, name| {
                    let terminal = terminal.clone();
                    let item = PopupMenuItem::new(name.clone()).checked(name == model.container);
                    menu.item(item.on_click(move |_, _, cx| {
                        let picked = M::PickContainer(name.clone());
                        terminal.update(cx, |terminal, cx| terminal.send(picked, cx));
                    }))
                })
            });
        row()
            .flex_none()
            .gap(px(8.0))
            .pb(px(6.0))
            .border_b_1()
            .border_color(rgba(p.border))
            .when(model.has_choice(), |this| this.child(choice))
            .child(
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(12.0))
                    .text_color(rgba(p.text_dimmed))
                    .child("/bin/sh"),
            )
            .child(div().flex_1())
            // Not below the grid, whose size it would change.
            .when(model.view().offset > 0, |this| {
                this.child(
                    div()
                        .id("terminal-history")
                        .test_support()
                        .role(Role::Status)
                        .aria_label(HISTORY_TEXT)
                        .text_size(px(11.0))
                        .text_color(rgba(p.text_dimmed))
                        .child(HISTORY_TEXT),
                )
            })
            .child(
                button("restart", "Restart")
                    .secondary_if(model.can_restart())
                    .tooltip(RESTART_HINT)
                    .on_click(move |_, _, cx| {
                        restarted.update(cx, |terminal, cx| terminal.send(M::Restart, cx));
                    }),
            )
    }

    fn grid(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let model = self.model(cx);
        let font = mono(cx);
        let width = letter_width(&font, FONT_SIZE, window);
        let view = model.view();
        let rows = view.rows.iter().enumerate().map(|(place, cells)| {
            let cursor = view.cursor.filter(|(row, _)| *row == place);
            let spans = row_spans(cells, cursor.map(|(_, column)| column));
            Row::new(spans, model.selected(place), &font, width, window)
        });
        let rows: Vec<_> = rows.collect();
        let composing = self.composing(&font, width, window, cx);
        let marked = rgba(p.yaml_selection);
        let (cells, terminal) = (self.cells.clone(), self.terminal.clone());
        let (focus, this) = (self.focus.clone(), cx.entity());

        let measure = move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
            cells.set((bounds, width));
            let columns = (bounds.size.width / width.max(px(1.0))) as usize;
            let size = M::Resize(
                columns.max(2),
                ((bounds.size.height / ROW_HEIGHT) as usize).max(2),
            );
            // The size of what is drawn now cannot change any more.
            window.defer(cx, move |_, cx| fit(&terminal, size, cx));
        };
        let paint = move |bounds: Bounds<Pixels>, (), window: &mut Window, cx: &mut App| {
            window.handle_input(&focus, ElementInputHandler::new(bounds, this), cx);
            for (place, row) in rows.iter().enumerate() {
                let origin = bounds.origin + point(px(0.0), ROW_HEIGHT * place as f32);
                row.paint(origin, width, marked, window, cx);
            }
            if let Some((place, text)) = composing {
                let _ = text.paint(
                    bounds.origin + place,
                    ROW_HEIGHT,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        };
        let (copied, pasted) = (cx.entity(), cx.entity());
        div()
            .id("terminal")
            .test_support()
            .role(Role::Terminal)
            .aria_label("Terminal")
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_scroll(cx.listener(Self::wheel))
            .size_full()
            .px(PADDING.x)
            .py(PADDING.y)
            .bg(rgba_of(terminal::Cell::default().bg))
            .cursor_text()
            .child(canvas(measure, paint).size_full())
            .context_menu(move |menu, _, cx| {
                let has_marked = copied.read(cx).model(cx).selected_text().is_some();
                let (copy, paste) = (copied.clone(), pasted.clone());
                menu.item(
                    PopupMenuItem::new("Copy")
                        .disabled(!has_marked)
                        .on_click(move |_, _, cx| copy.update(cx, |this, cx| this.copy(cx))),
                )
                .item(
                    PopupMenuItem::new("Paste").on_click(move |_, _, cx| {
                        paste.update(cx, |this, cx| this.paste_copied(cx))
                    }),
                )
            })
    }

    /// What an input method has so far, at the cursor.
    fn composing(
        &self,
        font: &Font,
        width: Pixels,
        window: &Window,
        cx: &App,
    ) -> Option<(Point<Pixels>, ShapedLine)> {
        let (row, column) = self.model(cx).view().cursor?;
        if self.composing.is_empty() {
            return None;
        }
        let usual = terminal::Cell::default();
        let run = TextRun {
            len: self.composing.len(),
            font: font.clone(),
            color: rgba_of(usual.fg).into(),
            background_color: Some(rgba_of(usual.bg).into()),
            underline: Some(line_below()),
            strikethrough: None,
        };
        let text = self.composing.clone().into();
        let text = window
            .text_system()
            .shape_line(text, FONT_SIZE, &[run], None);
        Some((point(width * column as f32, ROW_HEIGHT * row as f32), text))
    }

    /// Says that the container has no shell, and offers one that has.
    fn no_shell(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let container = self.model(cx).container.clone();
        let dialog = PodDialog::Debug {
            namespace: self.tab.namespace.clone(),
            pod: self.tab.target.clone(),
            container: Some(container).filter(|name| !name.is_empty()),
        };
        let (frame, conn) = (self.frame.clone(), self.conn.clone());
        row()
            .id("no-shell")
            .test_support()
            .role(Role::Status)
            .aria_label(NO_SHELL_TEXT)
            .flex_none()
            .gap(px(10.0))
            .px(PADDING.x)
            .py(px(6.0))
            .text_size(px(12.0))
            .text_color(rgba(p.notice))
            .child(NO_SHELL_TEXT)
            .child(
                button("debug", DEBUG)
                    .secondary()
                    .tooltip(DEBUG_HINT)
                    .on_click(move |_, _, cx| {
                        Frame::open_dialog(&frame, conn.clone(), dialog.clone(), cx);
                    }),
            )
    }
}

impl Render for PodTerminal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let model = self.model(cx);
        let ended = model.ended.clone().filter(|_| !model.has_no_shell);
        let ended = ended.map(|text| {
            div()
                .id("terminal-ended")
                .test_support()
                .role(Role::Status)
                .aria_label(text.clone())
                .flex_none()
                .px(PADDING.x)
                .py(px(6.0))
                .text_size(px(12.0))
                .text_color(rgba(p.notice))
                .child(text)
        });
        let no_shell = model.has_no_shell.then(|| self.no_shell(cx));
        // Over the grid, so that its size stays the same.
        let waiting = model.waiting_text().map(|text| {
            let over = div().absolute().top_0().left_0().right_0();
            over.child(loading(text, cx))
        });
        column()
            .size_full()
            .child(self.toolbar(model, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(self.grid(window, cx))
                    .children(waiting)
                    .children(self.follow_marking(cx)),
            )
            .children(ended)
            .children(no_shell)
    }
}

/// Text that is typed. What runs in the shell decides what becomes of it.
impl EntityInputHandler for PodTerminal {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let length = self.composing.encode_utf16().count();
        (length > 0).then_some(0..length)
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.composing.clear();
        cx.notify();
    }

    fn paste(&mut self, item: ClipboardItem, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            self.send(M::Paste(text), cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing.clear();
        self.send(M::Text(text.to_string()), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing = text.to_string();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        cells: Bounds<Pixels>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (row, column) = self.model(cx).view().cursor?;
        let (_, width) = self.cells.get();
        let place = point(width * column as f32, ROW_HEIGHT * row as f32);
        Some(Bounds::new(cells.origin + place, size(width, ROW_HEIGHT)))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// Tells the shell how much room there is, if that is something new.
fn fit(terminal: &Entity<Part<TerminalView>>, size: M, cx: &mut App) {
    let M::Resize(columns, rows) = size else {
        return;
    };
    if terminal.read(cx).model().size() != (columns, rows) {
        terminal.update(cx, |terminal, cx| terminal.send(size, cx));
    }
}

/// A row that is ready to be drawn.
struct Row {
    text: ShapedLine,
    /// The cells with a colour of their own behind them.
    behind: Vec<(Range<usize>, Rgba)>,
    marked: Option<Range<usize>>,
}

impl Row {
    fn new(
        spans: Vec<SpanView>,
        marked: Option<Range<usize>>,
        font: &Font,
        width: Pixels,
        window: &Window,
    ) -> Self {
        let usual = terminal::Cell::default().bg;
        let (mut text, mut runs, mut behind) = (String::new(), Vec::new(), Vec::new());
        let mut column = 0;
        for span in spans {
            let cells = column..column + span.text.chars().count();
            column = cells.end;
            if span.bg != usual {
                behind.push((cells, rgba_of(span.bg)));
            }
            let mut font = font.clone();
            if span.flags & 1 != 0 {
                font.weight = FontWeight::SEMIBOLD;
            }
            runs.push(TextRun {
                len: span.text.len(),
                font,
                color: rgba_of(span.fg).into(),
                background_color: None,
                underline: (span.flags & 2 != 0).then(line_below),
                strikethrough: None,
            });
            text.push_str(&span.text);
        }
        let system = window.text_system();
        Self {
            text: system.shape_line(text.into(), FONT_SIZE, &runs, Some(width)),
            behind,
            marked,
        }
    }

    fn paint(
        &self,
        origin: Point<Pixels>,
        width: Pixels,
        marked: Rgba,
        window: &mut Window,
        cx: &mut App,
    ) {
        let marked = self.marked.clone().map(|cells| (cells, marked));
        for (cells, color) in self.behind.iter().cloned().chain(marked) {
            let start = origin + point(width * cells.start as f32, px(0.0));
            let size = size(width * cells.len() as f32, ROW_HEIGHT);
            window.paint_quad(fill(Bounds::new(start, size), color));
        }
        let _ = self
            .text
            .paint(origin, ROW_HEIGHT, TextAlign::Left, None, window, cx);
    }
}

fn line_below() -> UnderlineStyle {
    UnderlineStyle {
        thickness: px(1.0),
        ..UnderlineStyle::default()
    }
}

fn rgba_of(color: Color) -> Rgba {
    rgba(u32::from_be_bytes([color.r, color.g, color.b, 0xff]))
}

/// The key in the words of the core.
fn key_of(stroke: &Keystroke) -> Key {
    match stroke.key.as_str() {
        "enter" => Key::Enter,
        "backspace" => Key::Backspace,
        "tab" => Key::Tab,
        "escape" => Key::Escape,
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "insert" => Key::Insert,
        "delete" => Key::Delete,
        "space" => Key::Character(" ".into()),
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        key if key.chars().count() > 1 => Key::Unidentified,
        key if stroke.modifiers.shift => Key::Character(key.to_uppercase()),
        key => Key::Character(key.to_string()),
    }
}

/// The keys of the shortcuts that work everywhere. The core does not look at
/// the others.
fn code_of(stroke: &Keystroke) -> Code {
    match stroke.key.as_str() {
        "`" => Code::Backquote,
        "p" => Code::KeyP,
        _ => Code::Unidentified,
    }
}

fn modifiers_of(held: Modifiers) -> KeyModifiers {
    let mut modifiers = KeyModifiers::empty();
    modifiers.set(KeyModifiers::CONTROL, held.control);
    modifiers.set(KeyModifiers::ALT, held.alt);
    modifiers.set(KeyModifiers::SHIFT, held.shift);
    modifiers.set(KeyModifiers::META, held.platform);
    modifiers
}
