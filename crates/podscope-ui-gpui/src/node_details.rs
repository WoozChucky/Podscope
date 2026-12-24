//! What the summary of a node has besides that of other objects: what the Node
//! object says, and the pods on it.

use gpui_kit::base::TestSupportExt;
use gpui_kit::*;
use podscope_core::k8s::ClusterConn;
use podscope_core::node_view::{
    node_facts, NodeCondition, NodePod, NodePods, PODS_HINT, POD_COLUMNS,
};
use podscope_core::object_menu::Jump;
use podscope_core::object_panel::PanelMessage;
use podscope_core::theme::Palette;
use podscope_kube::summary::Field;
use serde_json::Value;

use crate::object_details::{problem, section, tone_class};
use crate::object_menu::Owner;
use crate::theme::colors;
use crate::widgets::{column, dot, focus_line, hint, loading, row, selectable};

fn dim(text: impl Into<SharedString>, p: &Palette) -> Div {
    let text: SharedString = text.into();
    div().text_color(rgba(p.text_dimmed)).child(text)
}

fn small_hint(text: impl Into<SharedString>, p: &Palette) -> Div {
    dim(text, p).mb(px(10.0)).text_size(px(11.0))
}

/// A row of one of the small tables.
fn line(cells: impl IntoIterator<Item = String>, p: &Palette) -> Div {
    let cells = cells.into_iter();
    row()
        .items_start()
        .gap(px(12.0))
        .py(px(5.0))
        .border_b_1()
        .border_color(rgba(p.border_faint))
        .text_size(px(12.0))
        .children(cells.map(|text| div().flex_1().min_w_0().child(text)))
}

fn head(names: &[&str], p: &Palette) -> Div {
    let names = names.iter().map(|name| name.to_string());
    line(names, p).text_color(rgba(p.text_secondary))
}

/// What the Node object says. `fields` draws labels with their values.
pub fn sections(
    object: &Value,
    fields: impl Fn(&'static str, Vec<Field>) -> AnyElement,
    cx: &App,
) -> Vec<AnyElement> {
    let p = colors(cx);
    let node = node_facts(object);
    let field = |label: String, value: String| Field {
        label,
        value,
        link: None,
        exact: String::new(),
    };
    let nothing = |text: &'static str| dim(text, p).text_size(px(13.0)).into_any_element();

    let scheduling = field("Scheduling".into(), node.scheduling.into());
    let info = node.info.into_iter();
    let info = info.map(|(label, value)| field(label.into(), value));
    let info = fields("node-info", [scheduling].into_iter().chain(info).collect());

    let addresses = node.addresses.into_iter();
    let addresses: Vec<_> = addresses
        .map(|(kind, address)| field(kind, address))
        .collect();
    let addresses = match addresses.is_empty() {
        true => nothing("No addresses reported"),
        false => fields("node-addresses", addresses),
    };

    let resources = match node.resources.is_empty() {
        true => nothing("No resources reported"),
        false => {
            let lines = node
                .resources
                .into_iter()
                .map(|resource| line([resource.name, resource.capacity, resource.allocatable], p));
            column()
                .child(head(&["Resource", "Capacity", "Allocatable"], p))
                .children(lines)
                .into_any_element()
        }
    };

    let conditions = match node.conditions.is_empty() {
        true => nothing("No conditions reported"),
        false => {
            let conditions = node.conditions.into_iter().enumerate();
            let conditions = conditions.map(|(place, reported)| condition(place, reported, p));
            column().children(conditions).into_any_element()
        }
    };

    let taints = match node.taints.is_empty() {
        true => nothing("No taints"),
        false => {
            let taints = node.taints.into_iter().enumerate();
            let taints = taints.map(|(place, taint)| {
                let line = div().py(px(4.0)).text_size(px(12.0));
                line.child(selectable(("taint", place), taint))
            });
            column().children(taints).into_any_element()
        }
    };

    let allocatable = "Allocatable is the amount available for workloads.";
    [
        section("Node information", cx).child(info),
        section("Addresses", cx).child(addresses),
        section("Capacity and allocatable", cx)
            .child(small_hint(allocatable, p))
            .child(resources),
        section("Conditions", cx).child(conditions),
        section("Taints", cx).child(taints),
    ]
    .map(IntoElement::into_any_element)
    .into()
}

fn condition(place: usize, condition: NodeCondition, p: &Palette) -> impl IntoElement {
    let head = row()
        .gap(px(7.0))
        .child(dot(tone_class(condition.tone), p))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgba(p.text_accent))
                .child(condition.kind),
        )
        .child(dim(condition.state, p));
    let since = condition.last_transition;
    let since = since.map(|time| dim(format!("Last transition: {time}"), p));
    column()
        .id(("condition", place))
        .test_support()
        .py(px(8.0))
        .border_b_1()
        .border_color(rgba(p.border_faint))
        .text_size(px(12.0))
        .child(head)
        .children(condition.reason.map(|reason| dim(reason, p)))
        .children(condition.message.map(|text| selectable("message", text)))
        .children(since)
}

/// The pods on the node. Each leads to its details on the page of the Pods.
pub fn pods(node: &NodePods, conn: &ClusterConn, owner: &Owner, cx: &App) -> AnyElement {
    let p = colors(cx);
    let pods = node.pods();
    let status = match (node.error_text(), node.loading_text()) {
        (Some(text), _) => Some(
            problem("pods-error", text, cx)
                .mb(px(10.0))
                .into_any_element(),
        ),
        (None, Some(text)) => Some(loading(text, cx).into_any_element()),
        (None, None) => None,
    };
    let empty = node.empty_text();
    let empty = empty.map(|text| dim(text, p).text_size(px(13.0)));
    let lines = pods.into_iter().map(|pod| pod_line(pod, conn, owner, p));
    let table = empty.is_none() && lines.len() > 0;
    let table = table.then(|| {
        let table = column().min_w(px(600.0)).child(head(&POD_COLUMNS, p));
        div()
            .id("node-pods")
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .child(table.children(lines))
    });
    section("Pods", cx)
        .child(small_hint(PODS_HINT, p))
        .children(status)
        .children(node.usage_text().map(|text| small_hint(text, p)))
        .children(empty)
        .children(table)
        .into_any_element()
}

fn pod_line(pod: NodePod, conn: &ClusterConn, owner: &Owner, p: &Palette) -> AnyElement {
    let (name, namespace) = (pod.name.clone(), pod.namespace.clone());
    let id = SharedString::from(format!("node-pod-{namespace}/{name}"));
    let jump = Jump::to_object("", "Pod", &namespace, &name, &conn.discovery);
    let cells = [
        pod.name,
        pod.namespace,
        pod.ready,
        pod.cpu,
        pod.memory,
        pod.status,
    ];
    let line = line(cells, p).id(id).test_support();
    let Some(jump) = jump else {
        return line.into_any_element();
    };
    let owner = owner.clone();
    let tip = format!("Open Pod {name}");
    line.role(Role::Link)
        .aria_label(tip.clone())
        .tab_index(0)
        .cursor_pointer()
        .hover(|style| style.bg(rgba(p.hover)))
        .focus_visible(|style| style.shadow(focus_line(p)))
        .tooltip(hint(tip))
        .on_click(move |_, _, cx| owner.send(PanelMessage::Jump(jump.clone()), cx))
        .into_any_element()
}
