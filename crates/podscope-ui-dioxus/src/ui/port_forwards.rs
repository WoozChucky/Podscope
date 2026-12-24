//! Port forwards page: lists the active local→pod tunnels and lets the user
//! add new ones. Also hosts [`PortForwardModal`], the shared form used by this
//! page and by the pod drawer's "Port Forward" action.

use dioxus::prelude::*;
use podscope_core::port_forward_view::{
    forward_request, local_address, ForwardCommand, ForwardsMessage as M, ForwardsRequest,
    PortForwards, ADD_HINT, COLUMNS, NOTHING_FORWARDED, NOTHING_FORWARDED_HINT, STOP_HINT,
};

use crate::app::Page;
use crate::k8s::ClusterConn;
use crate::part::{use_part, Part};
use crate::portforward::{ForwardInfo, ForwardRequest};
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx, MenuItem, MenuState};
use crate::ui::object_menu;

/// Modal form collecting namespace / pod / local port / pod port. Only calls
/// `on_apply` with a valid request; the caller decides what to do with it (start
/// the forward and report the outcome via its own status banner).
///
/// Like the other modals, it is mounted fresh each time it opens, so the
/// `init_*` props are always in sync with what the caller pre-fills.
#[component]
pub fn PortForwardModal(
    init_namespace: String,
    init_pod: String,
    init_local_port: String,
    init_pod_port: String,
    on_apply: EventHandler<ForwardRequest>,
    on_cancel: EventHandler<MouseEvent>,
) -> Element {
    let mut ns = use_signal(|| init_namespace);
    let mut pod = use_signal(|| init_pod);
    let mut local = use_signal(|| init_local_port);
    let mut remote = use_signal(|| init_pod_port);
    let mut error = use_signal(|| None::<String>);

    let on_ns_input = move |ev: FormEvent| ns.set(ev.value());
    let on_pod_input = move |ev: FormEvent| pod.set(ev.value());
    let on_local_input = move |ev: FormEvent| local.set(ev.value());
    let on_remote_input = move |ev: FormEvent| remote.set(ev.value());

    // Signals are Copy, so this closure reads the latest values at click time.
    let on_apply_click = move |_| {
        // Checked first, so that no field is borrowed while the caller runs.
        let request = forward_request(&ns.read(), &pod.read(), &local.read(), &remote.read());
        match request {
            Ok(request) => on_apply.call(request),
            Err(problem) => error.set(Some(problem.to_string())),
        }
    };

    let ns_value = ns.read().clone();
    let pod_value = pod.read().clone();
    let local_value = local.read().clone();
    let remote_value = remote.read().clone();
    let error_value = error.read().clone();

    rsx! {
        div { class: "modal-backdrop", onclick: on_cancel }
        div { class: "modal",
            div { class: "modal-title", "Port forward" }
            div { class: "pf-form",
                div { class: "pf-field",
                    span { class: "pf-label", "Namespace" }
                    input {
                        class: "pf-input",
                        r#type: "text",
                        placeholder: "e.g. kube-system",
                        value: "{ns_value}",
                        oninput: on_ns_input,
                    }
                }
                div { class: "pf-field",
                    span { class: "pf-label", "Pod" }
                    input {
                        class: "pf-input",
                        r#type: "text",
                        placeholder: "Pod name",
                        value: "{pod_value}",
                        oninput: on_pod_input,
                    }
                }
                div { class: "pf-field",
                    span { class: "pf-label", "Local port" }
                    input {
                        class: "pf-input",
                        r#type: "text",
                        placeholder: "e.g. 8080",
                        value: "{local_value}",
                        oninput: on_local_input,
                    }
                }
                div { class: "pf-field",
                    span { class: "pf-label", "Pod port" }
                    input {
                        class: "pf-input",
                        r#type: "text",
                        placeholder: "Port on the pod",
                        value: "{remote_value}",
                        oninput: on_remote_input,
                    }
                }
            }
            if let Some(err) = error_value {
                div { class: "pf-error", "{err}" }
            }
            div { class: "modal-buttons",
                button {
                    class: "btn",
                    onclick: on_cancel,
                    "Cancel"
                }
                button {
                    class: "btn primary",
                    onclick: on_apply_click,
                    "Forward"
                }
            }
        }
    }
}

/// "Port Forwards" navigator page: active tunnels + add form.
#[component]
pub fn PortForwardsPage(conn: ClusterConn, ns_filter: Vec<String>) -> Element {
    let page = use_part(
        || PortForwards::new(conn, ns_filter.clone()),
        |page, request| {
            let done = match request {
                ForwardsRequest::Copy(text) => object_menu::copy(text, false),
                ForwardsRequest::OpenUrl(url) => object_menu::open_in_browser(&url),
            };
            if let Err(e) = done {
                page.send(M::Status(Some((false, e))));
            }
        },
    );
    use_effect(use_reactive((&ns_filter,), move |(namespaces,)| {
        page.send(M::Namespaces(namespaces));
    }));
    let menu = use_menu_ctx();
    let state = page.read();

    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { {Page::PortForwards.title()} }
                span { class: "toolbar-meta", {state.count_text()} }
                div { class: "toolbar-spacer" }
                button {
                    class: "btn primary",
                    title: ADD_HINT,
                    onclick: move |_| page.send(M::OpenForm),
                    "+ Add"
                }
            }
            if let Some((ok, msg)) = &state.status {
                div {
                    class: if *ok { "page-status ok" } else { "page-status err" },
                    "{msg}"
                }
            }
            div { class: "page-body",
                if state.forwards().is_empty() {
                    div { class: "page-placeholder",
                        div { class: "placeholder-icon", "⇆" }
                        div { {NOTHING_FORWARDED} }
                        div { class: "dim", {NOTHING_FORWARDED_HINT} }
                    }
                } else {
                    table { class: "res-table",
                        thead {
                            tr {
                                for column in COLUMNS {
                                    th { {column} }
                                }
                                th { "" }
                            }
                        }
                        tbody {
                            for forward in state.forwards() {
                                {forward_row(forward, page, menu)}
                            }
                        }
                    }
                }
            }
            if state.adding {
                PortForwardModal {
                    init_namespace: state.first_namespace(),
                    init_pod: String::new(),
                    init_local_port: String::new(),
                    init_pod_port: String::new(),
                    on_apply: move |request| page.send(M::Start(request)),
                    on_cancel: move |_| page.send(M::CloseForm),
                }
            }
        }
    }
}

fn forward_row(forward: &ForwardInfo, page: Part<PortForwards>, menu: MenuState) -> Element {
    let run = {
        let forward = forward.clone();
        move |command| page.send(M::Run(forward.clone(), command))
    };
    let stop = run.clone();
    rsx! {
        tr {
            key: "{forward.id}",
            oncontextmenu: move |ev: MouseEvent| {
                let item = |command: Option<ForwardCommand>| match command {
                    Some(command) => {
                        let run = run.clone();
                        MenuItem::action(command.label(), Callback::new(move |()| run(command)))
                    }
                    None => MenuItem::separator(),
                };
                ctx_menu_event(ev, menu, ForwardCommand::MENU.into_iter().map(item).collect());
            },
            td { "{forward.cluster}" }
            td { span { class: "dim", "{forward.namespace}" } }
            td { "{forward.pod}" }
            td { span { class: "mono", {local_address(forward)} } }
            td { "{forward.pod_port}" }
            td {
                button {
                    class: "btn danger",
                    title: STOP_HINT,
                    onclick: move |_| stop(ForwardCommand::Stop),
                    {ForwardCommand::Stop.label()}
                }
            }
        }
    }
}
