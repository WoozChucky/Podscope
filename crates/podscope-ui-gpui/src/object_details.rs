//! The details of one object, in a panel at the side of its table: what can be
//! done with it, a summary for its kind, the YAML and its events.

use std::time::Duration;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::{ActiveTheme, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::k8s::ClusterConn;
use podscope_core::node_view::NodePods;
use podscope_core::object_details::{tab_for, tabs, yaml_of, EventRow, ObjectEvents, SummaryPage};
use podscope_core::object_menu::{DetailTab, Jump};
use podscope_core::object_panel::PanelMessage;
use podscope_core::rows::RowView;
use podscope_kube::summary::{Card, Condition, Content, Field, State, Tone};
use podscope_settings::{load_panel_width, save_panel_width, PanelKind};

use crate::node_details;
use crate::object_menu::{Owner, Target};
use crate::object_metrics::ObjectMetrics;
use crate::part::Part;
use crate::theme::colors;
use crate::widgets::{class_color, column, dot, hint, loading, row, selectable};
use crate::yaml;

pub struct ObjectDetails {
    conn: ClusterConn,
    owner: Owner,
    yaml: Entity<EditorState>,
    /// The events, while their tab is open.
    events: Option<Entity<Part<ObjectEvents>>>,
    /// Only while their tab is open.
    metrics: Option<Entity<ObjectMetrics>>,
    /// The pods of a node, while its summary is open.
    node_pods: Option<Entity<Part<NodePods>>>,
    show_annotations: bool,
    width: u16,
    /// Where the mouse and the edge were when it was taken.
    drag: Option<(Pixels, Pixels)>,
    _owner: Subscription,
    _ages: Task<()>,
}

impl ObjectDetails {
    pub fn new(
        conn: ClusterConn,
        owner: Owner,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let selected = owner.panel(cx).selected.as_ref();
        let text = selected.map(|row| yaml_of(&row.object));
        let _owner = owner.observe(window, cx, |this: &mut Self, window, cx| {
            let selected = this.owner.panel(cx).selected.as_ref();
            let text = selected.map(|row| yaml_of(&row.object));
            this.yaml.update(cx, |yaml, cx| {
                if let Some(text) = text.filter(|text| *text != yaml.value()) {
                    yaml.replace_all(text, window, cx);
                }
            });
            cx.notify();
        });
        Self {
            conn,
            owner,
            yaml: yaml::editor(text.unwrap_or_default(), true, window, cx),
            events: None,
            metrics: None,
            node_pods: None,
            show_annotations: false,
            width: load_panel_width(PanelKind::Details),
            drag: None,
            _owner,
            // Ages go on while nothing else changes.
            _ages: cx.spawn(async move |this, cx| loop {
                cx.background_executor()
                    .timer(Duration::from_secs(15))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }),
        }
    }

    fn send(&self, message: PanelMessage, cx: &mut Context<Self>) {
        self.owner.send(message, cx);
    }

    fn resize(&mut self, width: f32, cx: &mut Context<Self>) {
        let (min, max) = PanelKind::Details.bounds();
        self.width = width.round().clamp(min.into(), max.into()) as u16;
        cx.notify();
    }

    fn header(&self, row: &RowView, target: &Target, kind: &str, cx: &Context<Self>) -> Div {
        let p = colors(cx);
        let namespace = (!row.namespace.is_empty()).then(|| {
            let namespace = div().text_size(px(12.0)).text_color(rgba(p.text_dimmed));
            namespace.child(row.namespace.clone())
        });
        let title = div()
            .flex_1()
            .min_w_0()
            .child(caption(kind, cx))
            .child(
                div()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgba(p.text_accent))
                    .child(selectable("name", row.name.clone())),
            )
            .children(namespace);
        let close = Button::new("close")
            .outline()
            .with_size(px(26.0))
            .label("✕")
            .accessibility_label("Close")
            .tooltip("Close")
            .on_click(cx.listener(|this, _, _, cx| this.send(PanelMessage::CloseDetails, cx)));
        column()
            .flex_none()
            .gap(px(10.0))
            .px(px(14.0))
            .py(px(12.0))
            .bg(rgba(p.bg_primary))
            .border_b_1()
            .border_color(rgba(p.border))
            .child(
                self::row()
                    .items_start()
                    .gap(px(10.0))
                    .child(title)
                    .child(close),
            )
            .child(target.tool_bar(cx))
    }

    fn tab_bar(
        &self,
        group: &str,
        kind: &str,
        open: DetailTab,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = colors(cx);
        let tabs = tabs(group, kind).into_iter().map(|(tab, label)| {
            let active = tab == open;
            let line = if active { rgba(p.accent) } else { rgba(0) };
            div()
                .id(label)
                .test_support()
                .role(Role::Tab)
                .aria_label(label)
                .aria_selected(active)
                .tab_index(0)
                .px(px(12.0))
                .py(px(8.0))
                .border_b_2()
                .border_color(line)
                .cursor_pointer()
                .when(active, |this| this.text_color(rgba(p.text_accent)))
                .hover(|style| style.text_color(rgba(p.text_accent)))
                .focus_visible(|style| style.bg(rgba(p.hover)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send(PanelMessage::SelectTab(tab), cx);
                }))
                .child(label)
        });
        row()
            .id("tabs")
            .role(Role::TabList)
            .flex_none()
            .gap(px(2.0))
            .px(px(10.0))
            .bg(rgba(p.bg_primary))
            .border_b_1()
            .border_color(rgba(p.border))
            .text_size(px(12.0))
            .text_color(rgba(p.text_secondary))
            .children(tabs)
    }

    /// `more` is what only this kind of object has.
    fn summary(
        &self,
        summary: SummaryPage,
        more: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let p = colors(cx);
        let SummaryPage {
            state,
            facts,
            sections,
            about,
            labels,
            annotations,
        } = summary;
        let mut parts = Vec::new();
        if let Some(state) = state {
            parts.push(state_band(state, cx).into_any_element());
        }
        if !facts.is_empty() {
            let facts = self.fields("overview", facts, cx);
            parts.push(section("Overview", cx).child(facts).into_any_element());
        }
        for part in sections {
            let id = SharedString::from(part.title.to_string());
            let content = match part.content {
                Content::Fields(fields) => self.fields(id, fields, cx).into_any_element(),
                Content::Cards(cards) => {
                    let cards = cards.into_iter().map(|card| self.card(card, cx));
                    column().gap(px(8.0)).children(cards).into_any_element()
                }
                Content::Conditions(conditions) => {
                    let conditions = conditions.into_iter().map(|c| condition(c, cx));
                    column().children(conditions).into_any_element()
                }
                Content::Table(columns, rows) => {
                    let line = || {
                        let line = row().items_start().gap(px(12.0)).py(px(5.0)).border_b_1();
                        line.border_color(rgba(p.border_faint))
                    };
                    let cell = || div().flex_1().min_w_0();
                    let names = columns
                        .into_iter()
                        .map(|name| cell().child(name.to_string()));
                    let head = line().text_color(rgba(p.text_secondary)).children(names);
                    let rows = rows.into_iter().enumerate().map(|(place, fields)| {
                        let fields = fields.into_iter().enumerate().map(|(column, field)| {
                            let value = self.value(column, field, cx);
                            cell().text_color(rgba(p.text_accent)).child(value)
                        });
                        line().id(place).children(fields)
                    });
                    let table = column().id(id).text_size(px(12.5)).child(head);
                    table.children(rows).into_any_element()
                }
                Content::Tags(tags) => self.tags(id, tags, cx).into_any_element(),
            };
            let title = part.title.to_string();
            parts.push(section(&title, cx).child(content).into_any_element());
        }
        parts.extend(more);
        if !labels.is_empty() {
            let labels = self.tags("labels", labels, cx);
            parts.push(section("Labels", cx).child(labels).into_any_element());
        }
        let about = self.fields("about", about, cx);
        parts.push(section("About", cx).child(about).into_any_element());
        if !annotations.is_empty() {
            parts.push(self.annotations(annotations, cx).into_any_element());
        }
        parts
    }

    fn fields(
        &self,
        id: impl Into<ElementId>,
        fields: Vec<Field>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = colors(cx);
        let fields = fields.into_iter().enumerate().map(|(place, field)| {
            let label = div().w(relative(0.3)).min_w(px(104.0)).flex_none();
            let value = div().flex_1().min_w_0().text_color(rgba(p.text_accent));
            row()
                .items_start()
                .gap(px(14.0))
                .child(
                    label
                        .text_color(rgba(p.text_secondary))
                        .child(field.label.to_string()),
                )
                .child(value.child(self.value(place, field, cx)))
        });
        column()
            .id(id)
            .gap(px(5.0))
            .text_size(px(13.0))
            .children(fields)
    }

    /// A value, which leads to the object it names if there is a page for it.
    fn value(&self, place: usize, field: Field, cx: &Context<Self>) -> AnyElement {
        let p = colors(cx);
        let jump = field.link.as_ref().and_then(|to| {
            Jump::to_object(
                &to.group,
                &to.kind,
                &to.namespace,
                &to.name,
                &self.conn.discovery,
            )
        });
        let Some(jump) = jump else {
            let value = div().id(place).child(selectable("value", field.value));
            return match field.exact.is_empty() {
                true => value.into_any_element(),
                false => value.tooltip(hint(field.exact)).into_any_element(),
            };
        };
        let tip = match field.exact.is_empty() {
            true => format!("Open {} {}", field.label, field.value),
            false => field.exact,
        };
        div()
            .id(place)
            .role(Role::Link)
            .aria_label(tip.clone())
            .tab_index(0)
            .text_color(rgba(p.accent))
            .cursor_pointer()
            .hover(|style| style.underline())
            .focus_visible(|style| style.underline())
            .tooltip(hint(tip))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.send(PanelMessage::Jump(jump.clone()), cx);
            }))
            .child(field.value)
            .into_any_element()
    }

    fn card(&self, card: Card, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let border = match card.state.as_ref().map(|state| state.tone) {
            Some(Tone::Error) => p.error,
            _ => p.border,
        };
        let badge = card.state.as_ref().map(|state| {
            let color = match state.tone {
                Tone::Neutral => rgba(p.text_secondary),
                Tone::Error => rgba(p.error_text),
                tone => class_color(tone_class(tone), p).unwrap_or(rgba(p.border)),
            };
            div()
                .flex_none()
                .px(px(8.0))
                .py(px(1.0))
                .border_1()
                .border_color(color)
                .rounded(px(10.0))
                .text_size(px(11.5))
                .text_color(color)
                .child(state.text.clone())
        });
        let reason = card.state.map(|state| state.reason);
        let reason = reason.filter(|reason| !reason.is_empty()).map(|reason| {
            let line = div().mb(px(8.0)).text_size(px(12.5));
            line.text_color(rgba(p.error_text))
                .child(selectable("reason", reason))
        });
        div()
            .id(SharedString::from(card.title.to_string()))
            .px(px(12.0))
            .py(px(10.0))
            .bg(rgba(p.bg_primary))
            .border_1()
            .border_color(rgba(border))
            .rounded(cx.theme().radius)
            .child(
                row()
                    .gap(px(10.0))
                    .mb(px(7.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba(p.text_accent))
                            .child(card.title.to_string()),
                    )
                    .children(badge),
            )
            .children(reason)
            .child(self.fields("fields", card.fields, cx))
    }

    fn tags(
        &self,
        id: impl Into<ElementId>,
        tags: Vec<String>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = colors(cx);
        let mono = cx.theme().mono_font_family.clone();
        let tags = tags.into_iter().map(|tag| {
            let copied = tag.clone();
            let tip = format!("Copy {tag}");
            div()
                .id(SharedString::from(tag.clone()))
                .role(Role::Button)
                .aria_label(tip.clone())
                .tab_index(0)
                .max_w_full()
                .px(px(8.0))
                .py(px(2.0))
                .bg(rgba(p.bg_primary))
                .border_1()
                .border_color(rgba(p.border))
                .rounded(px(10.0))
                .cursor_pointer()
                .hover(|style| style.bg(rgba(p.hover)).text_color(rgba(p.text_accent)))
                .focus_visible(|style| style.border_color(rgba(p.accent)))
                .tooltip(hint(tip))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send(PanelMessage::CopyTag(copied.clone()), cx);
                }))
                .child(tag)
        });
        row()
            .id(id)
            .flex_wrap()
            .gap(px(5.0))
            .font_family(mono)
            .text_size(px(11.5))
            .children(tags)
    }

    fn annotations(
        &self,
        annotations: Vec<(String, String)>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = colors(cx);
        let open = self.show_annotations;
        let title = format!("Annotations ({})", annotations.len());
        let mark = if open { "▾" } else { "▸" };
        let lines = annotations.into_iter().map(|(key, value)| {
            let line = div().id(SharedString::from(key.clone())).py(px(5.0));
            line.child(div().text_color(rgba(p.text_secondary)).child(key))
                .child(
                    div()
                        .text_color(rgba(p.text_accent))
                        .child(selectable("value", value)),
                )
        });
        column()
            .mb(px(18.0))
            .child(
                caption(&format!("{mark} {title}"), cx)
                    .id("annotations")
                    .role(Role::Button)
                    .aria_label(title)
                    .aria_expanded(open)
                    .tab_index(0)
                    .cursor_pointer()
                    .focus_visible(|style| style.text_color(rgba(p.text_accent)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_annotations = !this.show_annotations;
                        cx.notify();
                    })),
            )
            .when(open, |this| {
                let mono = cx.theme().mono_font_family.clone();
                let list = div().font_family(mono).text_size(px(11.5));
                this.child(list.children(lines))
            })
    }

    /// What the Node object says, and the pods on the node.
    fn node(&mut self, row: &RowView, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let pods = self.node_pods.get_or_insert_with(|| {
            let pods = NodePods::new(self.conn.client.clone(), row.name.clone());
            let pods = cx.new(|cx| Part::new(pods, |_, (), _| {}, cx));
            cx.observe(&pods, |_, _, cx| cx.notify()).detach();
            pods
        });
        let pods = pods.clone();
        let fields = |id, fields| self.fields(id, fields, cx).into_any_element();
        let mut sections = node_details::sections(&row.object, fields, cx);
        let pods = pods.read(cx).model();
        sections.push(node_details::pods(pods, &self.conn, &self.owner, cx));
        sections
    }

    fn events(&mut self, row: &RowView, kind: &str, cx: &mut Context<Self>) -> AnyElement {
        let events = self.events.get_or_insert_with(|| {
            let events = ObjectEvents::new(self.conn.client.clone(), kind, row);
            let events = cx.new(|cx| Part::new(events, |_, (), _| {}, cx));
            cx.observe(&events, |_, _, cx| cx.notify()).detach();
            events
        });
        event_list(events.read(cx).model(), cx)
    }

    fn metrics(&mut self, row: &RowView, kind: &str, cx: &mut Context<Self>) -> AnyElement {
        let (conn, owner) = (&self.conn, &self.owner);
        let metrics = self.metrics.get_or_insert_with(|| {
            cx.new(|cx| ObjectMetrics::new(conn, owner.clone(), kind, row, cx))
        });
        metrics.clone().into_any_element()
    }

    #[cfg(test)]
    pub fn open_metrics(&self) -> Option<Entity<ObjectMetrics>> {
        self.metrics.clone()
    }

    fn resize_handle(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let (min, max) = PanelKind::Details.bounds();
        div()
            .id("resize-details")
            .role(Role::Splitter)
            .aria_label("Resize resource details")
            .aria_orientation(accesskit::Orientation::Vertical)
            .aria_min_numeric_value(min.into())
            .aria_max_numeric_value(max.into())
            .aria_numeric_value(self.width.into())
            .tooltip(hint("Resize resource details: drag or use the arrow keys"))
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
                    let shown = px(this.width.into()).min(window.viewport_size().width * 0.7);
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
                save_panel_width(PanelKind::Details, this.width);
            }))
    }

    /// Covers the window while the panel is resized.
    fn drag_overlay(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let (start_x, start_width) = self.drag?;
        let finish = |this: &mut Self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>| {
            this.drag = None;
            save_panel_width(PanelKind::Details, this.width);
            cx.notify();
        };
        let overlay = div()
            .absolute()
            .inset_0()
            .occlude()
            .cursor_col_resize()
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                this.resize((start_width + start_x - event.position.x).into(), cx);
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(finish))
            .on_mouse_up_out(MouseButton::Left, cx.listener(finish));
        Some(overlay)
    }
}

/// A small title in capitals.
pub fn caption(text: &str, cx: &App) -> Div {
    div()
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgba(colors(cx).text_dimmed))
        .child(text.to_uppercase())
}

pub fn section(title: &str, cx: &App) -> Div {
    let title = caption(title, cx).mb(px(8.0));
    column().flex_none().mb(px(18.0)).child(title)
}

pub fn dimmed(text: impl Into<SharedString>, cx: &App) -> Div {
    let text: SharedString = text.into();
    div()
        .px(px(4.0))
        .py(px(18.0))
        .text_size(px(13.0))
        .text_color(rgba(colors(cx).text_dimmed))
        .child(text)
}

/// Why something in the panel is missing.
pub fn problem(id: &'static str, text: String, cx: &App) -> Div {
    let p = colors(cx);
    div()
        .px(px(12.0))
        .py(px(10.0))
        .border_1()
        .border_color(rgba(p.error))
        .rounded(cx.theme().radius)
        .text_size(px(12.0))
        .text_color(rgba(p.error))
        .child(selectable(id, text))
}

pub fn tone_class(tone: Tone) -> &'static str {
    match tone {
        Tone::Ok => "ok",
        Tone::Warning => "warning",
        Tone::Error => "error",
        Tone::Neutral => "unknown",
    }
}

fn state_band(state: State, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let State { tone, text, reason } = state;
    let class = tone_class(tone);
    let tint = match tone {
        Tone::Warning => p.bg_warn_tint,
        Tone::Error => p.bg_err_tint,
        _ => p.bg_primary,
    };
    let reason = (!reason.is_empty()).then(|| {
        div()
            .mt(px(2.0))
            .text_size(px(12.5))
            .child(selectable("state-reason", reason))
    });
    row()
        .flex_none()
        .items_start()
        .gap(px(10.0))
        .mb(px(16.0))
        .px(px(12.0))
        .py(px(9.0))
        .bg(rgba(tint))
        .border_l_3()
        .when_some(class_color(class, p), |this, color| {
            this.border_color(color)
        })
        .rounded(cx.theme().radius)
        .child(dot(class, p).mt(px(5.0)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgba(p.text_accent))
                        .child(text),
                )
                .children(reason),
        )
}

fn condition(condition: Condition, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let Condition {
        name,
        tone,
        status,
        reason,
        message,
        since,
    } = condition;
    let show_message = !message.is_empty() && tone != Tone::Ok;
    let dim = |text: String| div().text_color(rgba(p.text_dimmed)).child(text);
    let head = row()
        .flex_wrap()
        .gap(px(9.0))
        .child(div().text_color(rgba(p.text_accent)).child(name.clone()))
        .child(dim(status))
        .children((!reason.is_empty()).then(|| dim(reason)))
        .child(div().flex_1())
        .child(dim(since));
    let body = div().flex_1().min_w_0().child(head);
    row()
        .id(SharedString::from(name))
        .items_start()
        .gap(px(9.0))
        .py(px(5.0))
        .text_size(px(12.5))
        .child(dot(tone_class(tone), p).mt(px(5.0)))
        .map(|this| match show_message {
            true => this.child(body.child(selectable("message", message))),
            false if message.is_empty() => this.child(body),
            false => this.child(body).tooltip(hint(message)),
        })
}

/// The events about an object, or why there are none.
pub fn event_list(events: &ObjectEvents, cx: &App) -> AnyElement {
    let p = colors(cx);
    if let Some(text) = &events.error {
        return problem("events-error", text.clone(), cx).into_any_element();
    }
    if let Some(text) = events.loading_text() {
        return loading(text, cx).into_any_element();
    }
    if let Some(text) = events.empty_text() {
        return dimmed(text, cx).into_any_element();
    }
    let head = event_line(cx)
        .text_size(px(11.0))
        .text_color(rgba(p.text_dimmed))
        .child(div().w(px(12.0)))
        .child(div().flex_1().child("EVENT"))
        .child(div().w(px(50.0)).text_right().child("COUNT"))
        .child(div().w(px(50.0)).text_right().child("AGE"));
    let lines = events.rows().iter().enumerate();
    let lines = lines.map(|(place, event)| event_row(place, event, cx));
    column()
        .text_size(px(12.0))
        .child(head)
        .children(lines)
        .into_any_element()
}

fn event_line(cx: &App) -> Div {
    let line = row().items_start().gap(px(12.0)).p(px(6.0)).border_b_1();
    line.border_color(rgba(colors(cx).border))
}

fn event_row(place: usize, event: &EventRow, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let class = if event.warning { "error" } else { "unknown" };
    let reason = (!event.reason.is_empty()).then(|| {
        let reason = div().font_weight(FontWeight::SEMIBOLD);
        reason
            .text_color(rgba(p.text_accent))
            .child(event.reason.clone())
    });
    let side = |text: String| {
        let side = div().w(px(50.0)).flex_none().text_right();
        side.text_color(rgba(p.text_dimmed)).child(text)
    };
    event_line(cx)
        .id(place)
        .text_color(rgba(p.text_secondary))
        .child(div().w(px(12.0)).pt(px(4.0)).child(dot(class, p)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .children(reason)
                .child(selectable("message", event.message.clone())),
        )
        .child(side(event.count.to_string()))
        .child(side(event.age.clone()))
}

impl Render for ObjectDetails {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let panel = self.owner.panel(cx);
        // The table closes the panel by itself when the object is gone.
        let Some(row) = panel.selected.clone() else {
            return div();
        };
        let (group, kind) = self.owner.kind(&row, cx);
        let tab = tab_for(&group, &kind, panel.tab);
        let status = panel.status.clone().map(|(ok, text)| {
            let (color, tint) = match ok {
                true => (p.ok, p.bg_ok_tint),
                false => (p.error_text, p.bg_err_tint),
            };
            div()
                .flex_none()
                .px(px(14.0))
                .py(px(6.0))
                .text_size(px(12.0))
                .text_color(rgba(color))
                .bg(rgba(tint))
                .border_b_1()
                .border_color(rgba(p.border))
                .child(selectable("details-status", text))
        });
        let target = Target::new(&self.owner, row.clone(), cx);
        // What a tab reads is read again when it is opened again.
        if tab != DetailTab::Events {
            self.events = None;
        }
        if tab != DetailTab::Summary {
            self.node_pods = None;
        }
        if tab != DetailTab::Metrics {
            self.metrics = None;
        }
        let body = match tab {
            DetailTab::Summary => {
                let facts = self.owner.facts(&row, cx);
                let summary = SummaryPage::new(&group, &kind, &row.object, facts);
                let is_node = (group.as_str(), kind.as_str()) == ("", "Node");
                let more = match is_node {
                    true => self.node(&row, cx),
                    false => Vec::new(),
                };
                let parts = self.summary(summary, more, cx);
                column().children(parts).into_any_element()
            }
            DetailTab::Yaml => Editor::new(&self.yaml)
                .readonly(true)
                .aria_label("YAML")
                .h(relative(1.0))
                .bg(rgba(p.bg_code))
                .into_any_element(),
            DetailTab::Events => self.events(&row, &kind, cx),
            DetailTab::Metrics => self.metrics(&row, &kind, cx),
        };
        let panel = column()
            .id("details")
            .role(Role::Complementary)
            .aria_label(row.name.clone())
            .occlude()
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .w(px(self.width.into()))
            .max_w(relative(0.7))
            .bg(rgba(p.bg_main))
            .border_l_1()
            .border_color(rgba(p.border))
            .shadow_lg()
            .child(self.header(&row, &target, &kind, cx))
            .children(status)
            .child(self.tab_bar(&group, &kind, tab, cx))
            .child(
                div()
                    // Each tab scrolls on its own.
                    .id(("details-body", tab as usize))
                    .role(Role::TabPanel)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(14.0))
                    .pt(px(12.0))
                    .pb(px(20.0))
                    .child(body),
            )
            .child(self.resize_handle(cx));
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("details-backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(rgba(0x00000055))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.send(PanelMessage::CloseDetails, cx);
                    })),
            )
            .child(panel)
            .children(self.drag_overlay(cx))
    }
}
