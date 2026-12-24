//! The Metrics tab in the details of a pod or node, drawn from
//! [`podscope_core::object_metrics`].

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::ActiveTheme;
use gpui_kit::*;
use podscope_core::charts::Note;
use podscope_core::k8s::ClusterConn;
use podscope_core::object_metrics::{
    LineColor, NodeUsage, NodeUsageNow, NodeUsageView, ObjectHistory, PodUsage, PodUsageView,
    UsageTrend,
};
use podscope_core::rows::RowView;

use crate::charts::{history_chart, metric_label, wide_spark};
use crate::object_details::dimmed;
use crate::object_menu::Owner;
use crate::part::Part;
use crate::side_panel::caption;
use crate::theme::colors;
use crate::widgets::{column, loading, row, selectable};

/// The current usage. What it is made of differs between the two kinds.
enum Usage {
    Pod(Entity<Part<PodUsage>>),
    Node(Entity<Part<NodeUsage>>),
}

/// Reads the numbers while it exists, which is while its tab is open.
pub struct ObjectMetrics {
    /// Its open object is the one to show.
    owner: Owner,
    usage: Usage,
    history: Entity<Part<ObjectHistory>>,
    _subscriptions: [Subscription; 2],
}

impl ObjectMetrics {
    pub fn new(
        conn: &ClusterConn,
        owner: Owner,
        kind: &str,
        object: &RowView,
        cx: &mut Context<Self>,
    ) -> Self {
        let client = || conn.client.clone();
        let is_node = kind == "Node";
        let history = match is_node {
            true => ObjectHistory::of_node(client(), &object.object),
            false => ObjectHistory::of_pod(client(), object),
        };
        let history = cx.new(|cx| Part::new(history, |_, (), _| {}, cx));
        let (usage, seen) = if is_node {
            let usage = NodeUsage::new(client(), &object.object);
            let usage = cx.new(|cx| Part::new(usage, |_, (), _| {}, cx));
            let seen = cx.observe(&usage, |_, _, cx| cx.notify());
            (Usage::Node(usage), seen)
        } else {
            let usage = PodUsage::new(client(), object);
            let usage = cx.new(|cx| Part::new(usage, |_, (), _| {}, cx));
            let seen = cx.observe(&usage, |_, _, cx| cx.notify());
            (Usage::Pod(usage), seen)
        };
        Self {
            _subscriptions: [seen, cx.observe(&history, |_, _, cx| cx.notify())],
            owner,
            usage,
            history,
        }
    }

    #[cfg(test)]
    pub fn history(&self) -> Entity<Part<ObjectHistory>> {
        self.history.clone()
    }

    #[cfg(test)]
    pub fn pod_usage(&self) -> Entity<Part<PodUsage>> {
        match &self.usage {
            Usage::Pod(usage) => usage.clone(),
            Usage::Node(_) => panic!("this is a node"),
        }
    }

    #[cfg(test)]
    pub fn node_usage(&self) -> Entity<Part<NodeUsage>> {
        match &self.usage {
            Usage::Node(usage) => usage.clone(),
            Usage::Pod(_) => panic!("this is a pod"),
        }
    }

    fn pod(&self, usage: &PodUsage, pod: &RowView, cx: &App) -> Div {
        let content = match usage.view(pod) {
            PodUsageView::Missing(note) => missing("usage-note", note, cx),
            PodUsageView::Loading(text) => loading(text, cx).into_any_element(),
            PodUsageView::Empty(text) => dimmed(text, cx).into_any_element(),
            PodUsageView::Known([cpu, memory]) => column()
                .gap(px(18.0))
                .child(trend(cpu, LineColor::Accent, cx))
                .child(trend(memory, LineColor::Green, cx))
                .into_any_element(),
        };
        column()
            .gap(px(12.0))
            .child(small(PodUsage::HINT, cx))
            .child(content)
    }

    fn node(&self, usage: &NodeUsage, node: &RowView, cx: &App) -> Div {
        let p = colors(cx);
        let NodeUsageView { note, usage } = usage.view(&node.object);
        let content = match usage {
            NodeUsageNow::Loading(text) => loading(text, cx).into_any_element(),
            NodeUsageNow::Empty(text) => dimmed(text, cx).into_any_element(),
            NodeUsageNow::Nothing => div().into_any_element(),
            NodeUsageNow::Known { amounts, details } => {
                let dim = |text: String| div().text_color(rgba(p.text_dimmed)).child(text);
                let amounts = amounts.into_iter().map(|amount| {
                    let value = div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgba(p.text_accent));
                    let reference = amount.reference.as_deref().unwrap_or_default();
                    let text = format!("{}: {} {reference}", amount.label, amount.value);
                    column()
                        .id(amount.label)
                        .test_support()
                        .role(Role::Group)
                        .aria_label(text.trim_end().to_string())
                        .gap(px(4.0))
                        .text_size(px(13.0))
                        .child(dim(amount.label.to_string()))
                        .child(value.child(selectable(amount.label, amount.value)))
                        .children(amount.reference.map(dim))
                });
                let details = details.into_iter().map(|detail| small(detail, cx));
                column()
                    .gap(px(10.0))
                    .child(row().flex_wrap().gap(px(28.0)).children(amounts))
                    .children(details)
                    .into_any_element()
            }
        };
        column()
            .gap(px(12.0))
            .child(caption(NodeUsage::TITLE, cx))
            .child(small(NodeUsage::HINT, cx))
            .children(note.map(|note| missing("usage-note", note, cx)))
            .child(content)
    }

    fn hour(&self, cx: &App) -> Div {
        let history = self.history.read(cx).model();
        let note = history.note();
        let place = column()
            .gap(px(12.0))
            .child(caption(history.title(), cx))
            .child(small(history.hint(), cx))
            .children(history.loading_text().map(|text| loading(text, cx)))
            .children(note.map(|note| missing("history-note", note, cx)));
        let Some(hour) = history.hour() else {
            return place;
        };
        let notes = hour.notes.into_iter().map(|note| small(note, cx));
        let charts = hour
            .charts
            .into_iter()
            .map(|chart| history_chart(chart, cx));
        place
            .children(notes)
            .children(charts)
            .child(small(hour.explanation, cx))
    }
}

/// A small remark about the numbers.
fn small(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(11.0))
        .text_color(rgba(colors(cx).text_dimmed))
        .child(text.into())
}

/// Says why numbers are missing. Quietly, if the cluster just has no such
/// source.
fn missing(id: &'static str, note: Note, cx: &App) -> AnyElement {
    let p = colors(cx);
    let role = match note.is_error {
        true => Role::Alert,
        false => Role::Status,
    };
    let place = div()
        .id(id)
        .test_support()
        .role(role)
        .aria_label(note.text.clone());
    let text = selectable(id, note.text);
    if !note.is_error {
        let place = place.text_size(px(11.0));
        let place = place.text_color(rgba(p.text_dimmed));
        return place.child(text).into_any_element();
    }
    place
        .px(px(12.0))
        .py(px(10.0))
        .border_1()
        .border_color(rgba(p.error))
        .rounded(cx.theme().radius)
        .text_size(px(12.0))
        .text_color(rgba(p.error))
        .child(text)
        .into_any_element()
}

/// The use of a resource now and while the tab was open.
fn trend(trend: UsageTrend, color: LineColor, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let head = row()
        .id(trend.label)
        .test_support()
        .role(Role::Group)
        .aria_label(format!(
            "{}: {}, {}",
            trend.label, trend.value, trend.reference
        ))
        .gap(px(10.0))
        .text_size(px(13.0))
        .child(metric_label(trend.label, cx))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgba(p.text_accent))
                .child(trend.value),
        )
        .child(div().flex_1())
        .child(small(trend.reference, cx));
    column()
        .gap(px(6.0))
        .child(head)
        .child(wide_spark(&trend.samples, color, cx))
}

impl Render for ObjectMetrics {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.owner.panel(cx).selected.as_ref();
        let Some(object) = selected else {
            return div();
        };
        let usage = match &self.usage {
            Usage::Pod(usage) => self.pod(usage.read(cx).model(), object, cx),
            Usage::Node(usage) => self.node(usage.read(cx).model(), object, cx),
        };
        column().gap(px(20.0)).child(usage).child(self.hour(cx))
    }
}
