//! The details of one object, in a panel at the side of its table: what can be
//! done with it, a summary for its kind, the YAML and its events.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::k8s::ClusterConn;
use podscope_core::node_view::NodePods;
use podscope_core::object_details::{tab_for, tabs, yaml_of, EventRow, ObjectEvents, SummaryPage};
use podscope_core::object_menu::{DetailTab, Jump};
use podscope_core::object_panel::PanelMessage;
use podscope_core::rows::RowView;
use podscope_kube::summary::{Card, Condition, Content, Field, State, Tone};

use crate::node_details;
use crate::object_menu::{Owner, Target};
use crate::object_metrics::ObjectMetrics;
use crate::part::Part;
use crate::side_panel::{self, caption, Close, SidePanel};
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
    side: Entity<SidePanel>,
    /// The object that it is known of what the user may do with it.
    asked: Option<(String, String)>,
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
            side: SidePanel::new(cx),
            asked: None,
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

    fn tab_bar(
        &self,
        group: &str,
        kind: &str,
        open: DetailTab,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let tabs = tabs(group, kind).into_iter().map(move |(tab, label)| {
            let select = cx.listener(move |this, _, _, cx| {
                this.send(PanelMessage::SelectTab(tab), cx);
            });
            side_panel::tab(label, tab == open, cx).on_click(select)
        });
        side_panel::tab_bar(tabs.collect(), cx)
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
            let State { tone, text, reason } = state;
            let band = state_band("state", tone_class(tone), text, reason, cx);
            parts.push(band.into_any_element());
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
                    let cell = || div().flex_1().min_w_0();
                    let names = columns
                        .into_iter()
                        .map(|name| cell().child(name.to_string()));
                    let head = table_line(cx)
                        .text_color(rgba(p.text_secondary))
                        .children(names);
                    let rows = rows.into_iter().enumerate().map(|(place, fields)| {
                        let fields = fields.into_iter().enumerate().map(|(column, field)| {
                            let value = self.value(column, field, cx);
                            cell().text_color(rgba(p.text_accent)).child(value)
                        });
                        table_line(cx).id(place).children(fields)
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
        let fields = fields.into_iter().enumerate();
        let fields = fields.map(|(place, field)| {
            let label = field.label.clone();
            (label, self.value(place, field, cx))
        });
        field_list(id, fields, cx)
    }

    /// A value, which leads to the object it names if there is a page for it.
    fn value(&self, place: usize, field: Field, cx: &Context<Self>) -> AnyElement {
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
            return plain_value(place, field);
        };
        let tip = match field.exact.is_empty() {
            true => format!("Open {} {}", field.label, field.value),
            false => field.exact,
        };
        link(place, field.value, tip, cx)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.send(PanelMessage::Jump(jump.clone()), cx);
            }))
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
            badge(state.text.clone(), color)
        });
        let reason = card.state.map(|state| state.reason);
        let reason = reason.filter(|reason| !reason.is_empty()).map(|reason| {
            let line = div().mb(px(8.0)).text_size(px(12.5));
            line.text_color(rgba(p.error_text))
                .child(selectable("reason", reason))
        });
        let id = SharedString::from(card.title.to_string());
        card_box(id, border, cx)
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
}

/// Labels with their values.
pub fn field_list(
    id: impl Into<ElementId>,
    fields: impl IntoIterator<Item = (String, AnyElement)>,
    cx: &App,
) -> Stateful<Div> {
    let p = colors(cx);
    let fields = fields.into_iter().map(|(label, value)| {
        let name = div().w(relative(0.3)).min_w(px(104.0)).flex_none();
        let content = div().flex_1().min_w_0().text_color(rgba(p.text_accent));
        row()
            .items_start()
            .gap(px(14.0))
            .child(name.text_color(rgba(p.text_secondary)).child(label))
            .child(content.child(value))
    });
    column()
        .id(id)
        .gap(px(5.0))
        .text_size(px(13.0))
        .children(fields)
}

/// The value of a field that leads nowhere.
pub fn plain_value(place: usize, field: Field) -> AnyElement {
    let value = div().id(place).child(selectable("value", field.value));
    match field.exact.is_empty() {
        true => value.into_any_element(),
        false => value.tooltip(hint(field.exact)).into_any_element(),
    }
}

/// Text that leads somewhere, which still has to do so when it is clicked.
pub fn link<I: Into<ElementId>>(
    id: I,
    text: String,
    tip: String,
    cx: &App,
) -> impl StatefulInteractiveElement + IntoElement + use<I> {
    div()
        .id(id.into())
        .test_support()
        .role(Role::Link)
        .aria_label(tip.clone())
        .tab_index(0)
        .text_color(rgba(colors(cx).accent))
        .cursor_pointer()
        .hover(|style| style.underline())
        .focus_visible(|style| style.underline())
        .tooltip(hint(tip))
        .child(text)
}

/// A line of a small table.
pub fn table_line(cx: &App) -> Div {
    let line = row().items_start().gap(px(12.0)).py(px(5.0)).border_b_1();
    line.border_color(rgba(colors(cx).border_faint))
}

/// A short remark with a border in its own color.
pub fn badge(text: String, color: Rgba) -> Div {
    div()
        .flex_none()
        .px(px(8.0))
        .py(px(1.0))
        .border_1()
        .border_color(color)
        .rounded(px(10.0))
        .text_size(px(11.5))
        .text_color(color)
        .child(text)
}

/// The box around something with fields of its own.
pub fn card_box(id: impl Into<ElementId>, border: u32, cx: &App) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(12.0))
        .py(px(10.0))
        .bg(rgba(colors(cx).bg_primary))
        .border_1()
        .border_color(rgba(border))
        .rounded(cx.theme().radius)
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

/// How something is doing, in the color of `class`.
pub fn state_band(
    id: &'static str,
    class: &str,
    text: String,
    reason: String,
    cx: &App,
) -> impl IntoElement {
    let p = colors(cx);
    let tint = match class {
        "warning" => p.bg_warn_tint,
        "error" => p.bg_err_tint,
        _ => p.bg_primary,
    };
    let reason = (!reason.is_empty()).then(|| {
        div()
            .mt(px(2.0))
            .text_size(px(12.5))
            .child(selectable("state-reason", reason))
    });
    row()
        .id(id)
        .test_support()
        .role(Role::Status)
        .aria_label(text.clone())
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
        let shown = Some((row.namespace.clone(), row.name.clone()));
        if self.asked != shown {
            self.asked = shown;
            let target = target.clone();
            cx.defer(move |cx| target.ask_access(cx));
        }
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
        let owner = self.owner.clone();
        let close: Close = Rc::new(move |cx| owner.send(PanelMessage::CloseDetails, cx));
        let (name, tools) = (row.name.clone(), target.tool_bar(cx));
        let namespace = row.namespace.clone();
        let header = side_panel::header(&kind, name.clone(), namespace, close.clone(), tools, cx);
        let mut content = vec![header.into_any_element()];
        content.extend(status.map(IntoElement::into_any_element));
        content.push(self.tab_bar(&group, &kind, tab, cx).into_any_element());
        content.push(side_panel::tab_body(tab as usize, body).into_any_element());
        side_panel::draw(&self.side, name, content, close, cx)
    }
}
