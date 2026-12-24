//! The right-click menu of the resource tables, and the dialogs it opens.
//!
//! [`entries`] decides what a menu has for one object, as plain data.
//! [`row_menu`] turns that into menu items, and [`ObjectDialogs`] confirms and
//! runs what changes the cluster.

use dioxus::prelude::*;

use crate::actions::Action;
use crate::app::{AskSeed, Page};
use crate::k8s::ClusterConn;
use crate::manifest;
use crate::portforward::{self, ForwardRequest};
use crate::related::{self, Members};
use crate::rows::RowView;
use crate::ui::context_menu::MenuItem;
use crate::ui::dock::DockRequest;
use crate::ui::notice::{outcome, run_to_end};
use crate::ui::port_forwards::PortForwardModal;
use crate::ui::yaml_editor::YamlEditorModal;
use podscope_core::object_menu::{
    entries, fetch_values, first_port, kind_of, local_port, service_forward, tool_groups,
    tool_hint, tool_icon, Command, Entry, ValueEntry,
};
pub use podscope_core::object_menu::{DetailTab, Jump, JumpTo, ObjectRequest, ToolIcon, What};

// --------------------------------------------------------------- jumps ---

/// A jump on its way to the page that was opened for it, with the key of the
/// pane it happens in.
#[derive(Clone, Copy)]
pub struct JumpSlot(pub Signal<Option<(String, Jump)>>);

impl JumpSlot {
    /// The jump to `page` in this pane, once. Subscribes the caller to jumps.
    pub fn take(mut self, pane: &str, page: &Page) -> Option<JumpTo> {
        let mine =
            matches!(&*self.0.read(), Some((key, jump)) if key == pane && jump.page == *page);
        if !mine {
            return None;
        }
        self.0.write().take().map(|(_, jump)| jump.to)
    }
}

/// Follow the jumps to the page of the caller. An object opens once it is in
/// `rows`. `current` tells whether those are what the cluster has now, not what
/// was kept from an earlier visit. `on_only` limits the list.
pub fn use_jump_arrival(
    pane_key: String,
    page: Page,
    rows: Signal<Vec<RowView>>,
    current: Signal<bool>,
    mut targets: MenuTargets,
    mut on_only: impl FnMut(String, Members) + 'static,
) {
    let mut wanted = use_signal(|| None::<(String, String, String, DetailTab)>);
    let jumps = use_context::<JumpSlot>();
    use_effect(move || match jumps.take(&pane_key, &page) {
        Some(JumpTo::Only(what, members)) => on_only(what, members),
        Some(JumpTo::Object {
            kind,
            namespace,
            name,
            tab,
        }) => wanted.set(Some((kind, namespace, name, tab))),
        None => {}
    });
    use_effect(move || {
        let Some((kind, namespace, name, tab)) = wanted() else {
            return;
        };
        let found = rows
            .read()
            .iter()
            .find(|row| {
                // A reference does not say whether its kind is cluster-scoped.
                let here = row.namespace.is_empty() || row.namespace == namespace;
                here && row.name == name && kind_of(row) == kind
            })
            .cloned();
        if found.is_some() {
            wanted.set(None);
            targets.tab.set(tab);
            targets.selected.set(found);
        } else if current() {
            wanted.set(None);
            let place = if namespace.is_empty() {
                String::new()
            } else {
                format!(" of namespace {namespace}")
            };
            let text = format!("{kind} {name}{place} is not in this list.");
            targets.status.set(Some((false, text)));
        }
    });
}

/// Sets the namespaces that the cluster tab in front shows.
#[derive(Clone, Copy, PartialEq)]
pub struct NamespacePicker(pub Callback<Vec<String>>);

// ---------------------------------------------------------------- menu ---

/// Where the commands of a menu go.
#[derive(Clone, Copy, PartialEq)]
pub struct MenuTargets {
    pub on_jump: EventHandler<Jump>,
    pub on_ask_ai: EventHandler<AskSeed>,
    pub on_open_dock: EventHandler<DockRequest>,
    pub request: Signal<Option<ObjectRequest>>,
    pub status: Signal<Option<(bool, String)>>,
    pub selected: Signal<Option<RowView>>,
    /// The tab that the details of the selected object show.
    pub tab: Signal<DetailTab>,
    pub namespaces: Option<NamespacePicker>,
    pub main_window: bool,
}

impl MenuTargets {
    /// Open the details of an object.
    pub fn open(mut self, row: &RowView) {
        self.status.set(None);
        self.tab.set(DetailTab::Summary);
        self.selected.set(Some(row.clone()));
    }

    fn run(mut self, conn: &ClusterConn, group: &str, kind: &str, row: &RowView, command: Command) {
        let mut status = self.status;
        let fail = |status: &mut Signal<_>, error: String| status.set(Some((false, error)));
        let (namespace, name) = (row.namespace.clone(), row.name.clone());
        status.set(None);
        match command {
            Command::Details => self.open(row),
            Command::Request(what) => {
                let row = row.clone();
                self.request.set(Some(ObjectRequest { row, what }));
            }
            Command::Logs(container) => self.on_open_dock.call(DockRequest::Logs {
                namespace,
                pod: name,
                container,
            }),
            Command::Terminal(container) => self.on_open_dock.call(DockRequest::Terminal {
                namespace,
                pod: name,
                container,
            }),
            Command::LogsOfOnePod => {
                let client = conn.client.clone();
                let (group, kind) = (group.to_string(), kind.to_string());
                let object = row.object.clone();
                spawn(async move {
                    match related::one_pod_of(&client, &group, &kind, &object).await {
                        Ok(pod) => {
                            let (namespace, pod) = related::pod_id(&pod);
                            self.on_open_dock.call(DockRequest::Logs {
                                namespace,
                                pod,
                                container: None,
                            });
                        }
                        Err(e) => fail(&mut status, format!("{e:#}")),
                    }
                });
            }
            Command::Events => self.on_open_dock.call(DockRequest::Events {
                namespace,
                kind: kind.to_string(),
                name,
            }),
            Command::Jump(jump) => self.on_jump.call(jump),
            Command::OnlyNamespace => {
                if let Some(NamespacePicker(pick)) = self.namespaces {
                    pick.call(vec![name.clone()]);
                    status.set(Some((true, format!("Showing only namespace {name}."))));
                }
            }
            Command::Copy(text) => {
                if let Err(e) = copy(text, false) {
                    fail(&mut status, e);
                }
            }
            Command::OpenUrl(url) => {
                if let Err(e) = webbrowser::open(&url) {
                    fail(&mut status, format!("Could not open {url}: {e}"));
                }
            }
            Command::AskAi(seed) => self.on_ask_ai.call(seed),
        }
    }
}

/// The menu items for one row of a table of `group`/`kind`.
pub fn row_menu(
    conn: &ClusterConn,
    group: &str,
    kind: &str,
    row: &RowView,
    targets: MenuTargets,
) -> Vec<MenuItem> {
    let to_item = |label: String, command: Command| {
        let (conn, row) = (conn.clone(), row.clone());
        let (group, kind) = (group.to_string(), kind.to_string());
        let run = move |()| targets.run(&conn, &group, &kind, &row, command.clone());
        MenuItem::action(label, Callback::new(run))
    };
    entries(
        &conn.context.name,
        &conn.discovery,
        group,
        kind,
        row,
        targets.main_window,
    )
    .into_iter()
    .map(|entry| match entry {
        Entry::Item(label, command) => to_item(label, command),
        Entry::Separator => MenuItem::separator(),
        Entry::Submenu(label, items) => MenuItem::submenu(
            label,
            items
                .into_iter()
                .map(|(label, command)| to_item(label, command))
                .collect(),
        ),
    })
    .collect()
}

pub enum ToolRun {
    Now(Callback),
    Menu(Vec<MenuItem>),
}

/// A button of the details of an object.
pub struct Tool {
    pub icon: ToolIcon,
    pub label: String,
    /// The label, and what one should know before clicking.
    pub tip: String,
    pub danger: bool,
    pub run: ToolRun,
}

/// The buttons for an object: the commands of its menu, with `None` between
/// groups. Asking the assistant comes first and deleting last.
pub fn toolbar(
    conn: &ClusterConn,
    group: &str,
    kind: &str,
    row: &RowView,
    targets: MenuTargets,
) -> Vec<Option<Tool>> {
    let (context, main_window) = (&conn.context.name, targets.main_window);
    let all = entries(context, &conn.discovery, group, kind, row, main_window);
    let callback = |command: Command| {
        let (conn, row) = (conn.clone(), row.clone());
        let (group, kind) = (group.to_string(), kind.to_string());
        Callback::new(move |()| targets.run(&conn, &group, &kind, &row, command.clone()))
    };
    tool_groups(all)
        .into_iter()
        .map(|entry| {
            let (label, command, run) = match entry? {
                Entry::Item(label, command) => {
                    let run = ToolRun::Now(callback(command.clone()));
                    (label, command, run)
                }
                Entry::Submenu(label, items) => {
                    let (_, first) = items.first()?.clone();
                    let items = items.into_iter();
                    let items =
                        items.map(|(label, command)| MenuItem::action(label, callback(command)));
                    (label, first, ToolRun::Menu(items.collect()))
                }
                Entry::Separator => return None,
            };
            let label = label.trim_end_matches('…').to_string();
            let tip = match tool_hint(&command, kind) {
                "" => label.clone(),
                hint => format!("{label}: {hint}"),
            };
            Some(Tool {
                icon: tool_icon(&command)?,
                label,
                tip,
                danger: matches!(command, Command::Request(What::Act(a)) if a.is_destructive()),
                run,
            })
        })
        .collect()
}

/// Put text on the clipboard. What is `private` is kept out of the clipboard
/// history of Windows and is not synchronized to other devices.
pub fn copy(text: String, private: bool) -> Result<(), String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| format!("Could not copy: {e}"))?;
    let set = clipboard.set();
    #[cfg(windows)]
    let set = {
        use arboard::SetExtWindows;
        if private {
            set.exclude_from_history().exclude_from_cloud()
        } else {
            set
        }
    };
    #[cfg(not(windows))]
    let _ = private;
    set.text(text).map_err(|e| format!("Could not copy: {e}"))
}

// ------------------------------------------------------------- dialogs ---

/// The dialogs of a table page. They belong to the page and not to the details
/// of a resource, because those close when it goes away.
#[component]
pub fn ObjectDialogs(
    conn: ClusterConn,
    request: Signal<Option<ObjectRequest>>,
    status: Signal<Option<(bool, String)>>,
    /// Something changed in the cluster.
    on_done: EventHandler<()>,
) -> Element {
    let mut confirming = use_signal(|| None::<(RowView, Action)>);
    // The object being edited and the text the editor started with. That is
    // the whole object, not the one shown in the table.
    let mut editing = use_signal(|| None::<(RowView, String)>);
    let mut edit_error = use_signal(|| None::<String>);
    let mut edit_busy = use_signal(|| false);
    // Counts the times the editor was asked for or cancelled, to tell the
    // outcome for the text in it from that for an earlier one.
    let mut edit_session = use_signal(|| 0u32);
    let mut forwarding = use_signal(|| None::<ForwardRequest>);
    let mut values = use_signal(|| None::<RowView>);

    let client = use_signal(|| conn.client.clone());
    let cluster = conn.context.name.clone();
    let cluster_name = use_signal(|| conn.context.name.clone());

    use_effect(move || {
        if request.read().is_none() {
            return;
        }
        let Some(ObjectRequest { row, what }) = request.write().take() else {
            return;
        };
        let client = client.peek().clone();
        match what {
            What::Act(action) => confirming.set(Some((row, action))),
            What::Values => values.set(Some(row)),
            What::ForwardPod => {
                let port = first_port(&row).unwrap_or(8080);
                forwarding.set(Some(ForwardRequest {
                    namespace: row.namespace,
                    pod: row.name,
                    local_port: local_port(port),
                    pod_port: port,
                }));
            }
            What::EditYaml => {
                edit_error.set(None);
                let session = *edit_session.peek() + 1;
                edit_session.set(session);
                spawn(async move {
                    let loaded = manifest::fetch_yaml(&client, &row.object).await;
                    // Another object was chosen in the meantime.
                    if *edit_session.peek() != session {
                        return;
                    }
                    match loaded {
                        Ok(yaml) => editing.set(Some((row, yaml))),
                        Err(e) => {
                            status.set(Some((false, format!("Could not load the object: {e:#}"))));
                        }
                    }
                });
            }
            What::ForwardService(index) => {
                spawn(async move {
                    match service_forward(&client, &row, index).await {
                        Ok(forward) => forwarding.set(Some(forward)),
                        Err(e) => status.set(Some((false, format!("{e:#}")))),
                    }
                });
            }
        }
    });

    let on_confirm = move |action: Action| {
        let Some((row, _)) = confirming.take() else {
            return;
        };
        if action == Action::Drain {
            let text = format!("Draining node {}. This can take two minutes.", row.name);
            status.set(Some((true, text)));
        } else {
            status.set(None);
        }
        let client = client.peek().clone();
        let work = async move {
            podscope_kube::actions::run_action_on(&client, &row.object, action).await
        };
        run_to_end(
            &cluster_name.read(),
            status,
            work,
            |result| Some(outcome(result, String::clone)),
            move |result| {
                status.set(Some(outcome(&result, String::clone)));
                on_done.call(());
            },
        );
    };

    let on_edit_apply = move |yaml: String| {
        let client = client.peek().clone();
        edit_error.set(None);
        edit_busy.set(true);
        let session = edit_session();
        run_to_end(
            &cluster_name.read(),
            edit_busy,
            async move { manifest::update(&client, &yaml, None).await },
            |result| Some(outcome(result, String::clone)),
            move |result| {
                let cancelled = edit_session() != session;
                if !cancelled {
                    edit_busy.set(false);
                }
                match result {
                    Ok(message) => {
                        if !cancelled {
                            editing.set(None);
                        }
                        status.set(Some((true, message)));
                        on_done.call(());
                    }
                    Err(e) if cancelled => status.set(Some((false, format!("{e:#}")))),
                    Err(e) => edit_error.set(Some(format!("{e:#}"))),
                }
            },
        );
    };

    let on_forward = move |forward: ForwardRequest| {
        forwarding.set(None);
        let client = client.peek().clone();
        let cluster = cluster.clone();
        spawn(async move {
            let ForwardRequest {
                namespace,
                pod,
                local_port,
                pod_port,
            } = forward;
            let started =
                portforward::start(&client, &cluster, &namespace, &pod, local_port, pod_port).await;
            status.set(Some(match started {
                Ok(info) => (
                    true,
                    format!(
                        "Forwarding 127.0.0.1:{} → {}/{}:{}",
                        info.local_port, info.namespace, info.pod, info.pod_port
                    ),
                ),
                Err(e) => (false, format!("{e:#}")),
            }));
        });
    };

    rsx! {
        if let Some((row, action)) = confirming() {
            ConfirmAction {
                row,
                action,
                on_confirm,
                on_cancel: move |()| confirming.set(None),
            }
        }
        if let Some((row, initial)) = editing() {
            YamlEditorModal {
                title: format!("Edit YAML — {}/{}", kind_of(&row), row.name),
                initial,
                error: edit_error(),
                busy: edit_busy(),
                on_apply: on_edit_apply,
                on_cancel: move |_| {
                    edit_session += 1;
                    edit_busy.set(false);
                    editing.set(None);
                },
            }
        }
        if let Some(forward) = forwarding() {
            PortForwardModal {
                init_namespace: forward.namespace,
                init_pod: forward.pod,
                init_local_port: forward.local_port.to_string(),
                init_pod_port: forward.pod_port.to_string(),
                on_apply: on_forward,
                on_cancel: move |_| forwarding.set(None),
            }
        }
        if let Some(row) = values() {
            ValuesModal {
                conn: conn.clone(),
                secret: kind_of(&row) == "Secret",
                namespace: row.namespace,
                name: row.name,
                on_close: move |()| values.set(None),
            }
        }
    }
}

/// Says what an action does and asks whether to go on. For scaling it also
/// asks for the number.
#[component]
fn ConfirmAction(
    row: RowView,
    action: Action,
    on_confirm: EventHandler<Action>,
    on_cancel: EventHandler<()>,
) -> Element {
    let mut replicas = use_signal(move || match action {
        Action::Scale(n) => n.to_string(),
        _ => String::new(),
    });
    let is_scale = matches!(action, Action::Scale(_));
    let chosen = if is_scale {
        let number = replicas.read().trim().parse::<u16>();
        number.ok().map(|n| Action::Scale(n.into()))
    } else {
        Some(action)
    };
    let button = if action.is_destructive() {
        "btn danger"
    } else {
        "btn primary"
    };

    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_cancel.call(()) }
        div { class: "modal",
            div { class: "modal-title", "{action.label(&kind_of(&row))} \"{row.name}\"" }
            div { class: "modal-text", "{action.confirm_text(&row.object)}" }
            if is_scale {
                div { class: "pf-form",
                    label { class: "pf-field",
                        span { class: "pf-label", "Replicas" }
                        input {
                            class: "pf-input",
                            r#type: "number",
                            min: "0",
                            value: "{replicas}",
                            oninput: move |ev: FormEvent| replicas.set(ev.value()),
                        }
                    }
                }
            }
            div { class: "modal-buttons",
                button { class: "btn", onclick: move |_| on_cancel.call(()), "Cancel" }
                button {
                    class: button,
                    disabled: chosen.is_none(),
                    onclick: move |_| {
                        if let Some(action) = chosen {
                            on_confirm.call(action);
                        }
                    },
                    "{action.verb()}"
                }
            }
        }
    }
}

// -------------------------------------------------------------- values ---

/// The values of a ConfigMap or Secret, to read or copy. Those of a Secret are
/// fetched when this opens, and hidden until asked for.
#[component]
fn ValuesModal(
    conn: ClusterConn,
    secret: bool,
    namespace: String,
    name: String,
    on_close: EventHandler<()>,
) -> Element {
    let client = conn.client.clone();
    let (ns, object) = (namespace.clone(), name.clone());
    let fetched = use_resource(move || {
        let (client, ns, object) = (client.clone(), ns.clone(), object.clone());
        async move { fetch_values(&client, secret, &ns, &object).await }
    });
    let kind = if secret { "Secret" } else { "ConfigMap" };
    rsx! {
        div { class: "modal-backdrop", onclick: move |_| on_close.call(()) }
        div { class: "modal values-modal",
            div { class: "modal-title", "Values of {kind} \"{name}\"" }
            div { class: "values-list",
                match &*fetched.read() {
                    None => rsx! { div { class: "dim", "Loading…" } },
                    Some(Err(e)) => rsx! { div { class: "pf-error", "{e}" } },
                    Some(Ok(entries)) if entries.is_empty() => rsx! {
                        div { class: "dim", "This {kind} is empty." }
                    },
                    Some(Ok(entries)) => rsx! {
                        for entry in entries.clone() {
                            ValueRow { key: "{entry.key}", entry, secret }
                        }
                    },
                }
            }
            div { class: "modal-buttons",
                button { class: "btn", onclick: move |_| on_close.call(()), "Close" }
            }
        }
    }
}

#[component]
fn ValueRow(entry: ValueEntry, secret: bool) -> Element {
    let mut shown = use_signal(move || !secret);
    let mut copied = use_signal(|| None::<Result<(), String>>);
    let ValueEntry { key, text, bytes } = entry;
    rsx! {
        div { class: "value-row",
            div { class: "value-head",
                span { class: "mono", "{key}" }
                span { class: "dim", "{bytes} bytes" }
                div { class: "toolbar-spacer" }
                if let Some(text) = text.clone() {
                    if secret {
                        button {
                            class: "btn",
                            onclick: move |_| shown.toggle(),
                            if shown() { "Hide" } else { "Show" }
                        }
                    }
                    button {
                        class: "btn",
                        onclick: move |_| copied.set(Some(copy(text.clone(), secret))),
                        if matches!(&*copied.read(), Some(Ok(()))) { "Copied" } else { "Copy" }
                    }
                }
            }
            match text {
                None => rsx! { div { class: "dim", "Binary data" } },
                Some(text) if shown() => rsx! { pre { class: "value-text", "{text}" } },
                Some(_) => rsx! { div { class: "dim", "••••••••" } },
            }
            if let Some(Err(e)) = &*copied.read() {
                div { class: "pf-error", "{e}" }
            }
        }
    }
}
