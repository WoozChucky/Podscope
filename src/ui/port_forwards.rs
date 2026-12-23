//! Port forwards page: lists the active local→pod tunnels and lets the user
//! add new ones. Also hosts [`PortForwardModal`], the shared form used by this
//! page and by the pod drawer's "Port Forward" action.

use std::time::Duration;

use dioxus::prelude::*;

use crate::k8s::ClusterConn;
use crate::portforward::{self, ForwardRequest};
use crate::ui::context_menu::{ctx_menu_event, use_menu_ctx, MenuItem};
use crate::ui::object_menu;

/// Modal form collecting namespace / pod / local port / pod port. Validation
/// happens here; the caller decides what to do with a valid request (start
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
        let namespace = ns.read().trim().to_string();
        let pod = pod.read().trim().to_string();
        if namespace.is_empty() || pod.is_empty() {
            error.set(Some("Namespace and pod name are required.".into()));
            return;
        }
        let local_port = match local.read().trim().parse::<u16>() {
            Ok(p) if p > 0 => p,
            _ => {
                error.set(Some(
                    "Local port must be a number between 1 and 65535.".into(),
                ));
                return;
            }
        };
        let pod_port = match remote.read().trim().parse::<u16>() {
            Ok(p) if p > 0 => p,
            _ => {
                error.set(Some(
                    "Pod port must be a number between 1 and 65535.".into(),
                ));
                return;
            }
        };
        on_apply.call(ForwardRequest {
            namespace,
            pod,
            local_port,
            pod_port,
        });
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
    let mut forwards = use_signal(Vec::new);
    let mut show_add = use_signal(|| false);
    let menu = use_menu_ctx();
    let mut status = use_signal(|| None::<(bool, String)>);

    // Refresh the registry view every 2s; the snapshot is a cheap locked Vec
    // clone. The task is cancelled automatically on unmount.
    let _poll = use_future(move || async move {
        loop {
            forwards.set(portforward::list());
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });

    let open_add = move |_| {
        status.set(None);
        show_add.set(true);
    };

    // Apply starts the forward in a spawned task; the client is cloned inside
    // the closure body (handlers are FnMut, so non-Copy captures must not be
    // moved out).
    let on_apply = {
        let client = conn.client.clone();
        let cluster = conn.context.name.clone();
        move |req: ForwardRequest| {
            show_add.set(false);
            let client = client.clone();
            let cluster = cluster.clone();
            spawn(async move {
                match portforward::start(
                    &client,
                    &cluster,
                    &req.namespace,
                    &req.pod,
                    req.local_port,
                    req.pod_port,
                )
                .await
                {
                    Ok(info) => {
                        status.set(Some((
                            true,
                            format!(
                                "Forwarding 127.0.0.1:{} → {}/{}:{}",
                                info.local_port, info.namespace, info.pod, info.pod_port
                            ),
                        )));
                        forwards.set(portforward::list());
                    }
                    Err(e) => status.set(Some((false, format!("{e:#}")))),
                }
            });
        }
    };

    // A single selected namespace pre-fills the add form.
    let default_ns = ns_filter.first().cloned().unwrap_or_default();
    let forwards_value = forwards.read().clone();
    let show_add_value = show_add();
    let status_value = status.read().clone();

    rsx! {
        div { class: "page",
            div { class: "page-toolbar",
                h2 { "Port Forwards" }
                span { class: "toolbar-meta", "{forwards_value.len()} active" }
                div { class: "toolbar-spacer" }
                button {
                    class: "btn primary",
                    title: "Forward a local port to a pod",
                    onclick: open_add,
                    "+ Add"
                }
            }
            if let Some((ok, msg)) = status_value {
                div {
                    class: if ok { "page-status ok" } else { "page-status err" },
                    "{msg}"
                }
            }
            div { class: "page-body",
                if forwards_value.is_empty() {
                    div { class: "page-placeholder",
                        div { class: "placeholder-icon", "⇆" }
                        div { "No active port forwards" }
                        div { class: "dim", "Forward a local port to a pod to reach it from this machine." }
                    }
                } else {
                    table { class: "res-table",
                        thead {
                            tr {
                                th { "Cluster" }
                                th { "Namespace" }
                                th { "Pod" }
                                th { "Local address" }
                                th { "Pod port" }
                                th { "" }
                            }
                        }
                        tbody {
                            {forwards_value.iter().map(|f| {
                                let stop = {
                                    let id = f.id;
                                    move |_| {
                                        portforward::stop(id);
                                        forwards.set(portforward::list());
                                    }
                                };
                                let oncontextmenu = {
                                    let (id, address) = (f.id, format!("127.0.0.1:{}", f.local_port));
                                    move |ev: MouseEvent| {
                                        let open = format!("http://{address}/");
                                        let copy = address.clone();
                                        ctx_menu_event(ev, menu, vec![
                                            MenuItem::action("Open in Browser", Callback::new(move |()| {
                                                if let Err(e) = webbrowser::open(&open) {
                                                    status.set(Some((false, format!("Could not open {open}: {e}"))));
                                                }
                                            })),
                                            MenuItem::action("Copy Address", Callback::new(move |()| {
                                                if let Err(e) = object_menu::copy(copy.clone(), false) {
                                                    status.set(Some((false, e)));
                                                }
                                            })),
                                            MenuItem::separator(),
                                            MenuItem::action("Stop", Callback::new(move |()| {
                                                portforward::stop(id);
                                                forwards.set(portforward::list());
                                            })),
                                        ]);
                                    }
                                };
                                rsx! {
                                    tr {
                                        key: "{f.id}",
                                        oncontextmenu,
                                        td { "{f.cluster}" }
                                        td { span { class: "dim", "{f.namespace}" } }
                                        td { "{f.pod}" }
                                        td { span { class: "mono", "127.0.0.1:{f.local_port}" } }
                                        td { "{f.pod_port}" }
                                        td {
                                            button {
                                                class: "btn danger",
                                                title: "Stop this forward and close the local port",
                                                onclick: stop,
                                                "Stop"
                                            }
                                        }
                                    }
                                }
                            })}
                        }
                    }
                }
            }
            if show_add_value {
                PortForwardModal {
                    init_namespace: default_ns.clone(),
                    init_pod: String::new(),
                    init_local_port: String::new(),
                    init_pod_port: String::new(),
                    on_apply,
                    on_cancel: move |_| show_add.set(false),
                }
            }
        }
    }
}
