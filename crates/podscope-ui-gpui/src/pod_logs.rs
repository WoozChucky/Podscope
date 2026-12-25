//! The logs of a Pod or a workload in a tab of the dock, drawn from [`podscope_core::log_view`].
//! Only the lines in view are laid out.

use std::ops::Range;
use std::path::Path;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::dock::DockTab;
use podscope_core::k8s::ClusterConn;
use podscope_core::log_view::{
    LogMessage as M, LogRequest, LogView, ALL_CONTAINERS, ALL_PODS, CONTAINER_HINT, POD_HINT,
};
use podscope_core::logs::{self, Piece};
use podscope_core::notice;
use podscope_core::selection::Place;
use podscope_core::theme::{palette, pod_color};
use podscope_settings::Theme;

use crate::dock::follow_mouse;
use crate::part::Part;
use crate::theme::{colors, current};
use crate::widgets::{button, column, dot, hint, row, selectable, Secondary};

/// Where the keys for the lines work.
pub const CONTEXT: &str = "Logs";

const LINE_HEIGHT: Pixels = px(19.0);
const FONT_SIZE: Pixels = px(11.5);

pub struct PodLogs {
    logs: Entity<Part<LogView>>,
    search: Entity<InputState>,
    lines: UniformListScrollHandle,
    focus: FocusHandle,
    /// The mouse is marking text.
    is_marking: bool,
    /// The lines that were scrolled to the end of.
    followed: Option<u64>,
    _subscriptions: [Subscription; 2],
}

impl PodLogs {
    pub fn new(
        conn: ClusterConn,
        tab: DockTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (client, namespace, name) = (conn.client, &tab.namespace, &tab.target);
        let model = match tab.pods {
            Some(pods) => LogView::of_workload(client, namespace, &tab.kind_label, name, pods),
            None => LogView::new(client, namespace, name, tab.container),
        };
        let lines = UniformListScrollHandle::new();
        let scrolled = lines.clone();
        let logs = cx.new(|cx| {
            let on_request = move |_: &mut _, request, cx: &mut Context<_>| match request {
                LogRequest::ShowLine(line) => show_line(&scrolled, line),
                LogRequest::Save { name, text } => save(name, text, cx),
            };
            Part::new(model, on_request, cx)
        });
        let search = cx.new(|cx| {
            let input = InputState::new(window, cx).placeholder("Search in logs");
            input.clean_on_escape()
        });
        let _subscriptions = [
            cx.observe(&logs, |this, _, cx| this.logs_changed(cx)),
            cx.subscribe(&search, |this, search, event, cx| match event {
                InputEvent::Change => {
                    let text = search.read(cx).value().to_string();
                    this.send(M::Search(text), cx);
                }
                InputEvent::PressEnter { shift: true, .. } => this.send(M::PreviousMatch, cx),
                InputEvent::PressEnter { .. } => this.send(M::NextMatch, cx),
                InputEvent::Focus | InputEvent::Blur => {}
            }),
        ];
        Self {
            logs,
            search,
            lines,
            focus: cx.focus_handle(),
            is_marking: false,
            followed: None,
            _subscriptions,
        }
    }

    #[cfg(test)]
    pub fn part(&self) -> Entity<Part<LogView>> {
        self.logs.clone()
    }

    pub fn send(&self, message: M, cx: &mut Context<Self>) {
        self.logs.update(cx, |logs, cx| logs.send(message, cx));
    }

    /// Keeps the newest line in view while it is followed.
    fn logs_changed(&mut self, cx: &mut Context<Self>) {
        let logs = self.logs.read(cx).model();
        let followed = logs.follow.then(|| logs.version());
        if followed != self.followed {
            self.followed = followed;
            if followed.is_some() {
                self.lines.scroll_to_bottom();
            }
        }
        cx.notify();
    }

    fn sends<E: ?Sized + 'static>(
        &self,
        message: impl Fn(&E) -> M + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let logs = self.logs.clone();
        move |event, _, cx| logs.update(cx, |logs, cx| logs.send(message(event), cx))
    }

    fn copy(&self, cx: &mut Context<Self>) {
        if let Some(text) = self.logs.read(cx).model().selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    // --------------------------------------------------------- the toolbar ---

    fn toolbar(&self, model: &LogView, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let check = |id: &'static str, label: &'static str, on: bool, message: fn(bool) -> M| {
            let check = Checkbox::new(id).small().label(label).checked(on);
            check.on_change(self.sends(move |on: &bool| message(*on)))
        };
        row()
            .id("logs-toolbar")
            .role(Role::Toolbar)
            .flex_none()
            .flex_wrap()
            .gap(px(10.0))
            .pb(px(8.0))
            .text_size(px(12.0))
            .text_color(rgba(p.text_secondary))
            .when(model.has_pods(), |this| this.child(self.pod_choice(model)))
            .when(!model.containers.is_empty(), |this| {
                this.child(self.container_choice(model))
            })
            .child(check("follow", "Follow", model.follow, M::Follow))
            .child(check(
                "timestamps",
                "Timestamps",
                model.timestamps,
                M::Timestamps,
            ))
            .child(check("previous", "Previous", model.previous, M::Previous))
            .child(div().flex_1())
            .child(self.search_box(model))
            .when(model.is_streaming, |this| {
                let status = row().gap(px(5.0)).text_color(rgba(p.ok));
                this.child(status.child(dot("ok", p)).child("streaming"))
            })
            .child(
                div()
                    .whitespace_nowrap()
                    .text_color(rgba(p.text_dimmed))
                    .child(model.count_text()),
            )
            .child(self.download_menu(model))
            .child(
                button("clear", "Clear")
                    .secondary()
                    .tooltip("Clear logs")
                    .on_click(self.sends(|_| M::Clear)),
            )
    }

    fn pod_choice(&self, model: &LogView) -> impl IntoElement {
        let shown = model.pod().map(logs::short_name);
        let logs = self.logs.clone();
        button("pod", shown.unwrap_or_else(|| ALL_PODS.into()))
            .secondary()
            .max_w(px(340.0))
            .dropdown_caret(true)
            .tooltip(model.pod().unwrap_or(POD_HINT).to_string())
            .dropdown_menu(move |menu, _, cx| {
                let model = logs.read(cx).model();
                let item = |label: String, name: Option<String>| {
                    let logs = logs.clone();
                    let is_shown = name.as_deref() == model.pod();
                    let item = PopupMenuItem::new(label).checked(is_shown);
                    item.on_click(move |_, _, cx| {
                        let name = name.clone();
                        logs.update(cx, |logs, cx| logs.send(M::PickPod(name), cx));
                    })
                };
                let menu = menu.scrollable(true).max_h(px(400.0));
                let menu = menu.item(item(ALL_PODS.into(), None));
                model.pods().into_iter().fold(menu, |menu, pod| {
                    let label = match pod.is_gone {
                        true => format!("{} (gone)", pod.name),
                        false => pod.name.clone(),
                    };
                    menu.item(item(label, Some(pod.name)))
                })
            })
    }

    fn container_choice(&self, model: &LogView) -> impl IntoElement {
        let shown = model.container.as_deref().unwrap_or(ALL_CONTAINERS);
        let logs = self.logs.clone();
        button("container", shown.to_string())
            .secondary()
            .max_w(px(280.0))
            .dropdown_caret(true)
            .tooltip(CONTAINER_HINT)
            .dropdown_menu(move |menu, _, cx| {
                let model = logs.read(cx).model();
                let names = model.containers.iter().cloned().map(Some);
                std::iter::once(None).chain(names).fold(menu, |menu, name| {
                    let label = name.clone().unwrap_or_else(|| ALL_CONTAINERS.into());
                    let logs = logs.clone();
                    let item = PopupMenuItem::new(label).checked(name == model.container);
                    menu.item(item.on_click(move |_, _, cx| {
                        let name = name.clone();
                        logs.update(cx, |logs, cx| logs.send(M::PickContainer(name), cx));
                    }))
                })
            })
    }

    fn search_box(&self, model: &LogView) -> impl IntoElement {
        let go = |id: &'static str, label: &'static str, tip: &'static str, message: fn() -> M| {
            let button = Button::new(id).xsmall().outline().label(label).tooltip(tip);
            let button = button.accessibility_label(tip);
            let button = button.disabled(!model.has_matches());
            button.on_click(self.sends(move |_| message()))
        };
        let toggle = |id, label, tip: &'static str, on: bool, message: fn() -> M| {
            let button = Button::new(id).xsmall().label(label).tooltip(tip);
            let button = button.accessibility_label(tip).toggled(on);
            let button = if on {
                button.primary()
            } else {
                button.outline()
            };
            button.on_click(self.sends(move |_| message()))
        };
        row()
            .gap(px(4.0))
            .child(
                div().w(px(170.0)).child(
                    Input::new(&self.search)
                        .small()
                        .id("log-search")
                        .aria_label("Search in logs"),
                ),
            )
            .when(model.is_searching(), |this| {
                this.child(div().whitespace_nowrap().child(model.match_text()))
                    .child(go(
                        "previous-match",
                        "‹",
                        "Previous match (Shift+Enter)",
                        || M::PreviousMatch,
                    ))
                    .child(go("next-match", "›", "Next match (Enter)", || {
                        M::NextMatch
                    }))
            })
            .child(toggle(
                "match-case",
                "Aa",
                "Match case",
                model.case_sensitive,
                || M::ToggleCase,
            ))
            .child(toggle(
                "regex",
                ".*",
                "Regular expression",
                model.is_regex,
                || M::ToggleRegex,
            ))
            .child(toggle(
                "filter-lines",
                "Filter",
                model.filter_hint(),
                model.is_filter,
                || M::ToggleFilter,
            ))
    }

    fn download_menu(&self, model: &LogView) -> impl IntoElement {
        let label = match model.is_downloading {
            true => "Downloading…",
            false => "Download",
        };
        let logs = self.logs.clone();
        button("download", label)
            .secondary_if(model.can_download())
            .dropdown_caret(!model.is_downloading)
            .tooltip(model.download_hint())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let item = |label: &'static str, message: fn() -> M| {
                    let logs = logs.clone();
                    PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        logs.update(cx, |logs, cx| logs.send(message(), cx));
                    })
                };
                menu.item(item("Visible Logs", || M::DownloadShown))
                    .item(item("All Logs", || M::DownloadAll))
            })
    }

    fn error(&self, text: &str, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        row()
            .id("logs-error")
            .role(Role::Alert)
            .aria_label(text.to_string())
            .flex_none()
            .gap(px(8.0))
            .px(px(8.0))
            .py(px(6.0))
            .mb(px(8.0))
            .bg(rgba(p.bg_err_tint))
            .border_1()
            .border_color(rgba(p.error))
            .rounded(cx.theme().radius)
            .text_size(px(12.0))
            .text_color(rgba(p.error_text))
            .child(selectable("logs-error-text", text.to_string()))
            .child(
                button("retry", "Retry")
                    .secondary()
                    .on_click(self.sends(|_| M::Retry)),
            )
    }

    fn pods_hint(&self, text: String, cx: &Context<Self>) -> impl IntoElement {
        let text_color = rgba(colors(cx).text_dimmed);
        div()
            .id("logs-hint")
            .test_support()
            .role(Role::Status)
            .aria_label(text.clone())
            .flex_none()
            .pb(px(8.0))
            .text_size(px(12.0))
            .text_color(text_color)
            .child(text)
    }

    // ----------------------------------------------------------- the lines ---

    fn visible_lines(
        &self,
        range: Range<usize>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let p = colors(cx);
        let model = self.logs.read(cx).model();
        let font = mono(cx);
        // Room for some letters that are wider than they should be.
        let width = letter_width(&font, FONT_SIZE, window) * (model.longest() + 4) as f32;
        let lines = range.map(|shown| {
            let line = Line::new(model.pieces(shown), &font, current(cx), window);
            let marked = model.selected(shown, line.length());
            let marked = marked.map(|marked| line.x(marked.start)..line.x(marked.end));
            let active = line.active.clone();
            let active = active.map(|found| line.shaped_x(found.start)..line.shaped_x(found.end));
            let text = line.shaped.text.clone();
            let cut_name = model.cut_name(shown).map(|name| {
                let width = line.x(logs::short_name(name).len());
                let place = div()
                    .id(("log-pod", shown))
                    .test_support()
                    .absolute()
                    .left_0()
                    .top_0();
                let place = place.h(LINE_HEIGHT).w(width);
                place.tooltip(hint(name.to_string()))
            });
            let paint = move |bounds: Bounds<Pixels>, _, window: &mut Window, cx: &mut App| {
                let origin = bounds.origin;
                let shaped = &line.shaped;
                let _ =
                    shaped.paint_background(origin, LINE_HEIGHT, TextAlign::Left, None, window, cx);
                let across = |x: Range<Pixels>| Bounds {
                    origin: point(origin.x + x.start, origin.y),
                    size: size(x.end - x.start, LINE_HEIGHT),
                };
                if let Some(marked) = marked {
                    window.paint_quad(fill(across(marked), rgba(p.yaml_selection)));
                }
                if let Some(active) = active {
                    let color = rgba(p.logs_fg);
                    window.paint_quad(outline(across(active), color, BorderStyle::Solid));
                }
                let _ = shaped.paint(origin, LINE_HEIGHT, TextAlign::Left, None, window, cx);
            };
            div()
                .id(("log-line", shown))
                .test_support()
                .role(Role::ListItem)
                .aria_label(text)
                .relative()
                .h(LINE_HEIGHT)
                .min_w_full()
                .w(width)
                .hover(|style| style.bg(rgba(p.logs_hover)))
                .child(canvas(|_, _, _| (), paint).size_full())
                .children(cut_name)
                .into_any_element()
        });
        lines.collect()
    }

    /// The line and the byte in it that are nearest to the mouse.
    fn place(&self, position: Point<Pixels>, window: &Window, cx: &App) -> Option<Place> {
        let model = self.logs.read(cx).model();
        let last = model.len().checked_sub(1)?;
        let handle = self.lines.0.borrow().base_handle.clone();
        let inside = position - handle.bounds().origin - handle.offset();
        let shown = (inside.y / LINE_HEIGHT).max(0.0) as usize;
        let shown = shown.min(last);
        let line = Line::new(model.pieces(shown), &mono(cx), current(cx), window);
        Some(Place {
            line: shown,
            column: line.column_at(inside.x),
        })
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if let Some(place) = self.place(event.position, window, cx) {
            self.is_marking = true;
            self.send(M::SelectFrom(place, event.click_count), cx);
        }
    }

    fn mark_to(&self, position: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let handle = self.lines.0.borrow().base_handle.clone();
        let view = handle.bounds();
        // Beyond an edge the lines move, as far as the mouse is from it.
        let beyond = |at: Pixels, start: Pixels, end: Pixels| {
            (start - at).max(px(0.0)) - (at - end).max(px(0.0))
        };
        let by = point(
            beyond(position.x, view.left(), view.right()),
            beyond(position.y, view.top(), view.bottom()),
        );
        if by != Point::default() {
            let most = handle.max_offset();
            let offset = handle.offset() + by;
            handle.set_offset(point(
                offset.x.clamp(-most.x, px(0.0)),
                offset.y.clamp(-most.y, px(0.0)),
            ));
        }
        let nearest = point(
            position.x.clamp(view.left(), view.right()),
            position.y.clamp(view.top(), view.bottom() - px(1.0)),
        );
        if let Some(place) = self.place(nearest, window, cx) {
            self.send(M::SelectTo(place), cx);
        }
    }

    fn follow_marking(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let (moved, done) = (cx.entity(), cx.entity());
        self.is_marking.then(|| {
            follow_mouse(
                CursorStyle::IBeam,
                move |position, window, cx| {
                    moved.update(cx, |this, cx| this.mark_to(position, window, cx));
                },
                move |_, cx| {
                    done.update(cx, |this, cx| {
                        this.is_marking = false;
                        cx.notify();
                    });
                },
            )
        })
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        if stroke.modifiers != Modifiers::secondary_key(cx) {
            return;
        }
        match stroke.key.as_str() {
            "a" => self.send(M::SelectAll, cx),
            "c" => self.copy(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn lines(&self, count: usize, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let list = uniform_list(
            "lines",
            count,
            cx.processor(|this, range, window, cx| this.visible_lines(range, window, cx)),
        );
        let list = list
            .track_scroll(&self.lines)
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .size_full();
        let view = cx.entity();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .bg(rgba(p.logs_bg))
            .child(
                div()
                    .id("log-lines")
                    .test_support()
                    .role(Role::Log)
                    .aria_label("Logs")
                    .track_focus(&self.focus)
                    .key_context(CONTEXT)
                    .on_key_down(cx.listener(Self::key_down))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .size_full()
                    .cursor_text()
                    .child(list)
                    .context_menu(move |menu, _, cx| {
                        let logs = view.read(cx).logs.read(cx).model();
                        let has_marked = logs.selected_text().is_some();
                        let (copy, all) = (view.clone(), view.clone());
                        menu.item(
                            PopupMenuItem::new("Copy").disabled(!has_marked).on_click(
                                move |_, _, cx| copy.update(cx, |this, cx| this.copy(cx)),
                            ),
                        )
                        .item(PopupMenuItem::new("Select all").on_click(move |_, _, cx| {
                            all.update(cx, |this, cx| this.send(M::SelectAll, cx))
                        }))
                    }),
            )
            .child(Scrollbar::vertical(&self.lines))
            .child(Scrollbar::horizontal(&self.lines))
            .children(self.follow_marking(cx))
    }
}

impl Render for PodLogs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.logs.read(cx).model();
        column()
            .size_full()
            .child(self.toolbar(model, cx))
            .children(model.error.as_ref().map(|text| self.error(text, cx)))
            .children(model.hint().map(|text| self.pods_hint(text, cx)))
            .child(self.lines(model.len(), cx))
    }
}

/// Scrolls so that a match is towards the top, as in the web interface.
fn show_line(lines: &UniformListScrollHandle, line: usize) {
    let mut lines = lines.0.borrow_mut();
    // The match counts more than the end of the lines.
    lines.deferred_scroll_to_item = None;
    let handle = &lines.base_handle;
    let height = handle.bounds().size.height.to_f64();
    let top = logs::match_scroll_top(line, LINE_HEIGHT.to_f64(), height);
    handle.set_offset(point(handle.offset().x, px(-top as f32)));
}

/// Lets the user choose a file for the text. Choosing none is no error.
fn save(name: String, text: String, cx: &mut App) {
    let chosen = cx.prompt_for_new_path(Path::new(""), Some(&name));
    let saved = cx.background_executor().spawn(async move {
        if let Ok(Ok(Some(path))) = chosen.await {
            if let Err(text) = logs::save(&path, &text) {
                notice::show(false, text);
            }
        }
    });
    saved.detach();
}

/// The font of logs and shells. Its letters stay apart, so that each keeps its
/// column.
pub fn mono(cx: &App) -> Font {
    Font {
        features: FontFeatures::disable_ligatures(),
        ..font(cx.theme().mono_font_family.clone())
    }
}

pub fn letter_width(font: &Font, size: Pixels, window: &Window) -> Pixels {
    let text = window.text_system();
    text.layout_width(text.resolve_font(font), size, 'm')
}

/// A line that is ready to be drawn.
struct Line {
    shaped: ShapedLine,
    /// Where the bytes after each tab are: in the text, and as it is drawn.
    tabs: Vec<(usize, usize)>,
    /// The active match, in the text as it is drawn.
    active: Option<Range<usize>>,
}

impl Line {
    fn new(pieces: Vec<Piece>, font: &Font, theme: Theme, window: &Window) -> Self {
        let (mut text, mut runs) = (String::new(), Vec::new());
        let (mut tabs, mut active) = (Vec::new(), None::<Range<usize>>);
        let (mut byte, mut column) = (0, 0);
        for piece in pieces {
            let start = text.len();
            for c in piece.text.chars() {
                byte += c.len_utf8();
                if c == '\t' {
                    let spaces = logs::TAB - column % logs::TAB;
                    text.extend(std::iter::repeat_n(' ', spaces));
                    column += spaces;
                    tabs.push((byte, text.len()));
                    continue;
                }
                // The others that cannot be drawn take up as many bytes.
                text.push(match c {
                    c if !c.is_control() => c,
                    c if c.len_utf8() == 1 => ' ',
                    _ => '\u{a0}',
                });
                column += 1;
            }
            if piece.active {
                let from = active.map_or(start, |active| active.start);
                active = Some(from..text.len());
            }
            if text.len() > start {
                runs.push(run(&piece, text.len() - start, font, theme));
            }
        }
        let system = window.text_system();
        Self {
            shaped: system.shape_line(text.into(), FONT_SIZE, &runs, None),
            tabs,
            active,
        }
    }

    /// The bytes of the text.
    fn length(&self) -> usize {
        self.byte_of(self.shaped.text.len())
    }

    fn byte_of(&self, drawn: usize) -> usize {
        let after = self.tabs.partition_point(|(_, at)| *at <= drawn);
        let (byte, at) = after.checked_sub(1).map_or((0, 0), |tab| self.tabs[tab]);
        let byte = byte + (drawn - at);
        // Inside of a tab there is nothing to point at.
        let next = self.tabs.get(after).map(|(byte, _)| byte - 1);
        next.map_or(byte, |next| byte.min(next))
    }

    fn drawn_of(&self, byte: usize) -> usize {
        let after = self.tabs.partition_point(|(at, _)| *at <= byte);
        let (at, drawn) = after.checked_sub(1).map_or((0, 0), |tab| self.tabs[tab]);
        drawn + (byte - at)
    }

    fn column_at(&self, x: Pixels) -> usize {
        self.byte_of(self.shaped.closest_index_for_x(x))
    }

    /// Where a byte of the text is.
    fn x(&self, byte: usize) -> Pixels {
        self.shaped_x(self.drawn_of(byte))
    }

    fn shaped_x(&self, drawn: usize) -> Pixels {
        self.shaped.x_for_index(drawn)
    }
}

/// How a piece of a line looks.
fn run(piece: &Piece, len: usize, font: &Font, theme: Theme) -> TextRun {
    let p = palette(theme);
    let of = |[r, g, b]: [u8; 3]| rgba(u32::from_be_bytes([r, g, b, 0xff]));
    let style = piece.style.unwrap_or_default();
    let normal = rgba(match (piece.ts, piece.hl, piece.role) {
        (true, ..) => p.text_primary,
        (false, true, _) => p.on_accent,
        (false, false, logs::Role::Text) => p.logs_fg,
        (false, false, logs::Role::Pod(number)) => pod_color(theme, number),
        (false, false, logs::Role::Note) => p.text_dimmed,
    });
    let mut color: Hsla = style.fg.map_or(normal, of).into();
    if style.dim {
        color = color.opacity(0.5);
    }
    let background = match piece.hl {
        true => Some(rgba(p.logs_match)),
        false => style.bg.map(of),
    };
    let mut font = font.clone();
    if style.bold {
        font.weight = FontWeight::BOLD;
    }
    if style.italic {
        font.style = FontStyle::Italic;
    }
    TextRun {
        len,
        font,
        color,
        background_color: background.map(Hsla::from),
        underline: style.underline.then(|| UnderlineStyle {
            thickness: px(1.0),
            ..UnderlineStyle::default()
        }),
        strikethrough: style.strike.then(|| StrikethroughStyle {
            thickness: px(1.0),
            ..StrikethroughStyle::default()
        }),
    }
}
