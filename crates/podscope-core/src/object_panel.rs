//! What a page does with one object of its table: the details beside the table,
//! the commands of the menu, and the dialogs they open.

use std::sync::Arc;

use anyhow::Result;
use podscope_kube::manifest::{self, Opened};
use podscope_kube::portforward::ForwardRequest;
use podscope_kube::related::{self, Members};
use serde_json::Value;

use crate::actions::Action;
use crate::blocked::{self, Blocked};
use crate::dock::DockRequest;
use crate::k8s::ClusterConn;
use crate::model::{Context, Model};
use crate::object_menu::{
    self, fetch_values, first_port, kind_of, local_port, service_forward, Command, DetailTab,
    Entry, Jump, JumpTo, ObjectRequest, Place, PodDialog, ValueEntry, What,
};
use crate::port_forward_view;
use crate::review_dialog::{self, Asked, ReviewMessage, ReviewRequest, Reviewing};
use crate::rows::RowView;
use crate::workspace::AskSeed;

/// An outcome to show above the table: whether it is good news, and the text.
pub type Status = Option<(bool, String)>;

/// The YAML of an object in the editor.
#[derive(Clone, Debug, PartialEq)]
pub struct Editing {
    pub row: RowView,
    /// The text the editor starts with: the whole object, not the one shown in
    /// the table.
    pub initial: String,
    /// The object that this text was made from.
    opened: Arc<Value>,
    /// Another one for each text that was loaded.
    pub number: u32,
    pub error: Option<String>,
    pub busy: bool,
}

impl Editing {
    pub fn title(&self) -> String {
        format!("Edit YAML — {}/{}", kind_of(&self.row), self.row.name)
    }
}

/// The values of a ConfigMap or Secret. Those of a Secret are fetched when this
/// opens, and hidden until asked for.
#[derive(Clone, PartialEq)]
pub struct Values {
    pub secret: bool,
    pub namespace: String,
    pub name: String,
    /// `None` while they are loading.
    pub entries: Option<Result<Vec<ValueEntry>, String>>,
}

/// An object that was asked for before the rows were there.
struct Wanted {
    kind: String,
    namespace: String,
    name: String,
    tab: DetailTab,
}

pub struct ObjectPanel {
    conn: ClusterConn,
    /// The dock and Ask AI are only in the main window.
    place: Place,
    pub status: Status,
    /// The object whose details are open.
    pub selected: Option<RowView>,
    pub tab: DetailTab,
    pub confirming: Option<(RowView, Action)>,
    pub editing: Option<Editing>,
    /// The review of what is in the editor. Without one, nothing is saved in
    /// the native interface.
    pub review: Option<Reviewing>,
    pub forwarding: Option<ForwardRequest>,
    pub values: Option<Values>,
    wanted: Option<Wanted>,
    /// Counts the times the editor or a review was asked for or cancelled, to
    /// tell the outcome for the text in it from that for an earlier one.
    edit_session: u32,
    /// Counts the times values were asked for, so that late ones of another
    /// object are not shown.
    values_session: u32,
}

pub enum PanelMessage {
    /// Open the details of an object.
    Open(RowView),
    CloseDetails,
    SelectTab(DetailTab),
    /// A command of the menu of an object of `group`/`kind`.
    Run {
        group: String,
        kind: String,
        row: RowView,
        command: Command,
    },
    Status(Status),
    Jump(Jump),
    /// Copy a label or annotation, and say so.
    CopyTag(String),
    PodFound(Result<(String, String)>),
    Confirm(Action),
    CancelConfirm,
    /// The change is done, or has failed.
    Changed(Result<String>),
    EditorLoaded(u32, RowView, Result<Opened>),
    /// Asks for a review in the native interface. The web view, which does not
    /// have it, saves at once.
    ApplyEdit(String),
    InReview(ReviewMessage),
    Edited(u32, Result<String>),
    CancelEdit,
    ForwardReady(Result<ForwardRequest>),
    StartForward(ForwardRequest),
    CancelForward,
    ValuesLoaded(u32, Result<Vec<ValueEntry>, String>),
    CloseValues,
    /// The menu or the details of an object opened. Finds out what the user may do with it.
    MenuOpened {
        group: String,
        kind: String,
        row: RowView,
    },
    /// Something is known now about what the user may do.
    AccessKnown,
}

#[derive(Clone, Debug)]
pub enum PanelRequest {
    Jump(Jump),
    AskAi(AskSeed),
    OpenDock(DockRequest),
    /// Show only these namespaces in the whole cluster tab.
    PickNamespaces(Vec<String>),
    Copy(String),
    OpenUrl(String),
    OpenDialog(PodDialog),
    /// Something changed in the cluster, so that the table should be read again.
    Refresh,
}

/// The outcome of a change, for a [`Status`].
pub(crate) fn describe(result: &Result<String>) -> (bool, String) {
    match result {
        Ok(text) => (true, text.clone()),
        Err(e) => (false, format!("{e:#}")),
    }
}

impl ObjectPanel {
    pub fn new(conn: ClusterConn, place: Place) -> Self {
        Self {
            conn,
            place,
            status: None,
            selected: None,
            tab: DetailTab::default(),
            confirming: None,
            editing: None,
            review: None,
            forwarding: None,
            values: None,
            wanted: None,
            edit_session: 0,
            values_session: 0,
        }
    }

    /// Whether a change of a whole object is reviewed before it is saved.
    pub(crate) fn has_reviews(&self) -> bool {
        self.place.native
    }

    /// The menu of an object.
    pub fn menu(&self, group: &str, kind: &str, row: &RowView) -> Vec<Entry> {
        object_menu::entries(
            &self.conn.context.name,
            &self.conn.discovery,
            group,
            kind,
            row,
            self.place,
        )
    }

    /// Why a command of the menu cannot be used now, if so.
    pub fn blocked(
        &self,
        group: &str,
        kind: &str,
        row: &RowView,
        command: &Command,
    ) -> Option<Blocked> {
        blocked::command(&self.conn, group, kind, row, command)
    }

    /// Asks the cluster what the user may do with these objects.
    pub(crate) fn ask_access(
        &self,
        group: &str,
        kind: &str,
        objects: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if !self.place.native {
            return;
        }
        let conn = self.conn.clone();
        let needs = blocked::all_needs(&conn, group, kind);
        cx.start("access", move |out| async move {
            for (namespace, name) in objects {
                let asked = conn.access.ask(&conn.client, &needs, &namespace, &name);
                asked.await;
                out.send(PanelMessage::AccessKnown);
            }
        });
    }

    /// The cluster may have refused a change because permissions are others now.
    fn note_failure<T>(&self, result: &Result<T>) {
        if result.is_err() {
            self.conn.access.forget();
        }
    }

    /// Keeps in mind which object the user came for.
    pub(crate) fn want(&mut self, jump: JumpTo) {
        if let JumpTo::Object {
            kind,
            namespace,
            name,
            tab,
        } = jump
        {
            self.wanted = Some(Wanted {
                kind,
                namespace,
                name,
                tab,
            });
        }
    }

    /// Opens the details that a jump was for, once its object is in the list.
    /// `current` tells whether `rows` are what the cluster has now, not what was
    /// kept from an earlier visit.
    pub(crate) fn arrive(&mut self, rows: &[RowView], current: bool) {
        let Some(wanted) = &self.wanted else {
            return;
        };
        let found = rows.iter().find(|row| {
            // A reference does not say whether its kind is cluster-scoped.
            let here = row.namespace.is_empty() || row.namespace == wanted.namespace;
            here && row.name == wanted.name && kind_of(row) == wanted.kind
        });
        if let Some(row) = found {
            self.tab = wanted.tab;
            self.selected = Some(row.clone());
        } else if current {
            let place = match wanted.namespace.as_str() {
                "" => String::new(),
                namespace => format!(" of namespace {namespace}"),
            };
            let (kind, name) = (&wanted.kind, &wanted.name);
            let text = format!("{kind} {name}{place} is not in this list.");
            self.status = Some((false, text));
        } else {
            return;
        }
        self.wanted = None;
    }

    /// Shows the open object as it is in `rows`, and closes it when it is gone.
    /// Some lists have several kinds, whose objects can share a name.
    pub(crate) fn follow(&mut self, rows: &[RowView]) {
        let Some(open) = &self.selected else {
            return;
        };
        let same = rows.iter().find(|row| {
            row.name == open.name
                && row.namespace == open.namespace
                && kind_of(row) == kind_of(open)
        });
        self.selected = same.cloned();
    }

    fn open(&mut self, row: RowView) {
        self.status = None;
        self.tab = DetailTab::Summary;
        self.selected = Some(row);
    }

    fn command(
        &mut self,
        group: String,
        kind: String,
        row: RowView,
        command: Command,
        cx: &mut Context<Self>,
    ) {
        let (namespace, name) = (row.namespace.clone(), row.name.clone());
        self.status = None;
        match command {
            Command::Details => self.open(row),
            Command::Request(what) => self.dialog(ObjectRequest { row, what }, cx),
            Command::Logs(container) => cx.request(PanelRequest::OpenDock(DockRequest::Logs {
                namespace,
                pod: name,
                container,
            })),
            Command::Terminal(container) => {
                cx.request(PanelRequest::OpenDock(DockRequest::Terminal {
                    namespace,
                    pod: name,
                    container,
                }));
            }
            Command::LogsOfOnePod => {
                let client = self.conn.client.clone();
                cx.start("pod of a workload", move |out| async move {
                    let pod = related::one_pod_of(&client, &group, &kind, &row.object).await;
                    out.send(PanelMessage::PodFound(pod.map(|pod| related::pod_id(&pod))));
                });
            }
            Command::LogsOfWorkload => match related::pods_of(&group, &kind, &row.object) {
                Some(Members::Selected(namespace, pods)) => {
                    cx.request(PanelRequest::OpenDock(DockRequest::WorkloadLogs {
                        namespace,
                        kind,
                        name,
                        pods,
                    }));
                }
                _ => {
                    let text = format!("{kind} {name} does not select any pods");
                    self.status = Some((false, text));
                }
            },
            Command::Events => cx.request(PanelRequest::OpenDock(DockRequest::Events {
                namespace,
                kind,
                name,
            })),
            Command::Jump(jump) => cx.request(PanelRequest::Jump(jump)),
            // Only the main window has a choice of namespaces.
            Command::OnlyNamespace if !self.place.main_window => {}
            Command::OnlyNamespace => {
                self.status = Some((true, format!("Showing only namespace {name}.")));
                cx.request(PanelRequest::PickNamespaces(vec![name]));
            }
            Command::Copy(text) => cx.request(PanelRequest::Copy(text)),
            Command::OpenUrl(url) => cx.request(PanelRequest::OpenUrl(url)),
            Command::AskAi(seed) => cx.request(PanelRequest::AskAi(seed)),
        }
    }

    fn dialog(&mut self, request: ObjectRequest, cx: &mut Context<Self>) {
        let ObjectRequest { row, what } = request;
        let client = self.conn.client.clone();
        match what {
            What::Act(action) => self.confirming = Some((row, action)),
            What::Values => {
                let secret = kind_of(&row) == "Secret";
                let (namespace, name) = (row.namespace, row.name);
                self.values = Some(Values {
                    secret,
                    namespace: namespace.clone(),
                    name: name.clone(),
                    entries: None,
                });
                self.values_session += 1;
                let session = self.values_session;
                cx.start("values", move |out| async move {
                    let values = fetch_values(&client, secret, &namespace, &name).await;
                    out.send(PanelMessage::ValuesLoaded(session, values));
                });
            }
            What::ForwardPod => {
                let port = first_port(&row).unwrap_or(8080);
                self.forwarding = Some(ForwardRequest {
                    namespace: row.namespace,
                    pod: row.name,
                    local_port: local_port(port),
                    pod_port: port,
                });
            }
            What::ForwardService(index) => cx.start("pod of a service", move |out| async move {
                let forward = service_forward(&client, &row, index).await;
                out.send(PanelMessage::ForwardReady(forward));
            }),
            What::Debug => cx.request(PanelRequest::OpenDialog(PodDialog::Debug {
                namespace: row.namespace,
                pod: row.name,
                container: None,
            })),
            What::CopyFiles => cx.request(PanelRequest::OpenDialog(PodDialog::CopyFiles {
                namespace: row.namespace,
                pod: row.name,
            })),
            What::EditYaml => self.load_editor(row, cx),
        }
    }

    fn load_editor(&mut self, row: RowView, cx: &mut Context<Self>) {
        self.edit_session += 1;
        let session = self.edit_session;
        let client = self.conn.client.clone();
        cx.start("yaml", move |out| async move {
            let opened = manifest::open(&client, &row.object).await;
            out.send(PanelMessage::EditorLoaded(session, row, opened));
        });
    }

    fn review(&mut self, yaml: String, cx: &mut Context<Self>) {
        let Some(editing) = &mut self.editing else {
            return;
        };
        editing.error = None;
        editing.busy = true;
        self.edit_session += 1;
        let asked = Asked {
            yaml,
            namespace: None,
            opened: Some(editing.opened.clone()),
        };
        let review = Reviewing::new(&self.conn, self.edit_session, asked);
        self.review = review_dialog::open(review, PanelMessage::InReview, cx);
    }

    fn in_review(&mut self, message: ReviewMessage, cx: &mut Context<Self>) {
        let is_open = self.review.is_some();
        match review_dialog::pass(&mut self.review, message, PanelMessage::InReview, cx) {
            None => {}
            Some(ReviewRequest::Back(error)) => {
                if let Some(editing) = &mut self.editing {
                    editing.busy = false;
                    editing.error = error;
                }
            }
            Some(ReviewRequest::LoadAgain) => {
                if let Some(editing) = &self.editing {
                    self.load_editor(editing.row.clone(), cx);
                }
            }
            Some(ReviewRequest::Over(ok, text)) => {
                if is_open && self.review.is_none() {
                    self.editing = None;
                }
                self.status = Some((ok, text));
                cx.request(PanelRequest::Refresh);
            }
        }
    }

    fn confirm(&mut self, action: Action, cx: &mut Context<Self>) {
        let Some((row, _)) = self.confirming.take() else {
            return;
        };
        self.status = (action == Action::Drain).then(|| {
            let text = format!("Draining node {}. This can take two minutes.", row.name);
            (true, text)
        });
        let client = self.conn.client.clone();
        cx.finish(
            &self.conn.context.name,
            async move { podscope_kube::actions::run_action_on(&client, &row.object, action).await },
            describe,
            PanelMessage::Changed,
        );
    }

    fn start_forward(&mut self, forward: ForwardRequest, cx: &mut Context<Self>) {
        self.forwarding = None;
        let client = self.conn.client.clone();
        let cluster = self.conn.context.name.clone();
        let started = async move { port_forward_view::start(&client, &cluster, &forward).await };
        cx.finish(&self.conn.context.name, started, describe, |result| {
            PanelMessage::Status(Some(describe(&result)))
        });
    }

    fn edited(&mut self, session: u32, result: Result<String>, cx: &mut Context<Self>) {
        let editing = self.editing.as_mut();
        let editing = editing.filter(|_| self.edit_session == session);
        match (result, editing) {
            (Ok(text), editing) => {
                if editing.is_some() {
                    self.editing = None;
                }
                self.status = Some((true, text));
                cx.request(PanelRequest::Refresh);
            }
            (Err(e), Some(editing)) => {
                editing.busy = false;
                editing.error = Some(format!("{e:#}"));
            }
            (Err(e), None) => self.status = Some((false, format!("{e:#}"))),
        }
    }
}

impl Context<ObjectPanel> {
    /// Takes the wish to read the table again, which is not for the window.
    pub(crate) fn take_refresh(&mut self) -> bool {
        let requests = self.requests_mut();
        let before = requests.len();
        requests.retain(|request| !matches!(request, PanelRequest::Refresh));
        requests.len() < before
    }
}

impl Model for ObjectPanel {
    type Message = PanelMessage;
    type Request = PanelRequest;

    fn start(&mut self, _: &mut Context<Self>) {}

    fn update(&mut self, message: PanelMessage, cx: &mut Context<Self>) {
        match message {
            PanelMessage::Open(row) => self.open(row),
            PanelMessage::CloseDetails => self.selected = None,
            PanelMessage::SelectTab(tab) => self.tab = tab,
            PanelMessage::Run {
                group,
                kind,
                row,
                command,
            } => self.command(group, kind, row, command, cx),
            PanelMessage::Status(status) => self.status = status,
            PanelMessage::Jump(jump) => cx.request(PanelRequest::Jump(jump)),
            PanelMessage::CopyTag(tag) => {
                self.status = Some((true, format!("Copied {tag}")));
                cx.request(PanelRequest::Copy(tag));
            }
            PanelMessage::PodFound(Ok((namespace, pod))) => {
                cx.request(PanelRequest::OpenDock(DockRequest::Logs {
                    namespace,
                    pod,
                    container: None,
                }));
            }
            PanelMessage::PodFound(Err(e)) => self.status = Some((false, format!("{e:#}"))),
            PanelMessage::Confirm(action) => self.confirm(action, cx),
            PanelMessage::CancelConfirm => self.confirming = None,
            PanelMessage::Changed(result) => {
                self.note_failure(&result);
                self.status = Some(describe(&result));
                cx.request(PanelRequest::Refresh);
            }
            // Another object was chosen in the meantime.
            PanelMessage::EditorLoaded(session, ..) if session != self.edit_session => {}
            PanelMessage::EditorLoaded(number, row, Ok(opened)) => {
                self.editing = Some(Editing {
                    row,
                    initial: opened.yaml,
                    opened: Arc::new(opened.object),
                    number,
                    error: None,
                    busy: false,
                });
            }
            PanelMessage::EditorLoaded(_, _, Err(e)) => {
                let text = format!("Could not load the object: {e:#}");
                match &mut self.editing {
                    // It was loaded again, and the text is still there.
                    Some(editing) => {
                        editing.busy = false;
                        editing.error = Some(text);
                    }
                    None => self.status = Some((false, text)),
                }
            }
            PanelMessage::ApplyEdit(yaml) if self.has_reviews() => self.review(yaml, cx),
            PanelMessage::InReview(message) => self.in_review(message, cx),
            PanelMessage::ApplyEdit(yaml) => {
                let Some(editing) = &mut self.editing else {
                    return;
                };
                editing.error = None;
                editing.busy = true;
                let session = self.edit_session;
                let client = self.conn.client.clone();
                cx.finish(
                    &self.conn.context.name,
                    async move { manifest::update(&client, &yaml, None).await },
                    describe,
                    move |result| PanelMessage::Edited(session, result),
                );
            }
            PanelMessage::Edited(session, result) => {
                self.note_failure(&result);
                self.edited(session, result, cx);
            }
            PanelMessage::CancelEdit => {
                self.edit_session += 1;
                self.editing = None;
                review_dialog::close(&mut self.review, cx);
            }
            PanelMessage::ForwardReady(Ok(forward)) => self.forwarding = Some(forward),
            PanelMessage::ForwardReady(Err(e)) => self.status = Some((false, format!("{e:#}"))),
            PanelMessage::StartForward(forward) => self.start_forward(forward, cx),
            PanelMessage::CancelForward => self.forwarding = None,
            PanelMessage::ValuesLoaded(session, entries) => {
                let values = self.values.as_mut();
                if let Some(values) = values.filter(|_| self.values_session == session) {
                    values.entries = Some(entries);
                }
            }
            PanelMessage::MenuOpened { group, kind, row } => {
                self.ask_access(&group, &kind, vec![(row.namespace, row.name)], cx);
            }
            // It is read when the menu or the buttons are drawn.
            PanelMessage::AccessKnown => {}
            PanelMessage::CloseValues => {
                self.values = None;
                cx.stop("values");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use podscope_kube::manifest::Saved;

    use super::*;
    use crate::model::{Inbox, Runner};
    use crate::test_support::{conn, row};

    fn send(panel: &mut ObjectPanel, message: PanelMessage) -> Context<ObjectPanel> {
        let mut cx = Context::default();
        panel.update(message, &mut cx);
        cx
    }

    fn run(panel: &mut ObjectPanel, command: Command) -> Context<ObjectPanel> {
        let message = PanelMessage::Run {
            group: String::new(),
            kind: "Pod".into(),
            row: row("shop", "web"),
            command,
        };
        send(panel, message)
    }

    #[test]
    fn an_action_asks_before_it_changes_anything() {
        let mut panel = ObjectPanel::new(conn(), Place::native(true));
        let cx = run(&mut panel, Command::Request(What::Act(Action::Delete)));
        assert_eq!(cx.changes(), 0);
        assert!(panel.confirming.is_some());
        assert_eq!(send(&mut panel, PanelMessage::CancelConfirm).changes(), 0);
        // Nothing is left to confirm.
        let cx = send(&mut panel, PanelMessage::Confirm(Action::Delete));
        assert_eq!(cx.changes(), 0);

        run(&mut panel, Command::Request(What::Act(Action::Delete)));
        let cx = send(&mut panel, PanelMessage::Confirm(Action::Delete));
        assert_eq!(cx.changes(), 1);
        assert!(panel.confirming.is_none());
        let mut cx = send(&mut panel, PanelMessage::Changed(Ok("Deleted.".into())));
        assert_eq!(panel.status, Some((true, "Deleted.".into())));
        assert!(matches!(cx.take_requests()[..], [PanelRequest::Refresh]));
    }

    /// The outcome of [`manifest::open`].
    fn opened(yaml: &str) -> Opened {
        Opened {
            yaml: yaml.into(),
            object: serde_yaml_ng::from_str(yaml).unwrap(),
        }
    }

    // The web view has no reviews.
    #[test]
    fn the_editor_ignores_what_belongs_to_an_earlier_text() {
        let mut panel = ObjectPanel::new(conn(), Place::web(true));
        let edit = || Command::Request(What::EditYaml);
        assert_eq!(run(&mut panel, edit()).started(), ["yaml"]);
        run(&mut panel, edit());
        let loaded =
            |session| PanelMessage::EditorLoaded(session, row("shop", "web"), Ok(opened("a")));
        send(&mut panel, loaded(1));
        assert!(panel.editing.is_none());
        send(&mut panel, loaded(2));
        assert_eq!(panel.editing.as_ref().unwrap().initial, "a");

        let cx = send(&mut panel, PanelMessage::ApplyEdit("b".into()));
        assert_eq!(cx.changes(), 1);
        assert!(panel.editing.as_ref().unwrap().busy);
        let failed = || Err(anyhow::anyhow!("no"));
        send(&mut panel, PanelMessage::Edited(2, failed()));
        let editing = panel.editing.clone().unwrap();
        assert_eq!(
            (editing.busy, editing.error.as_deref()),
            (false, Some("no"))
        );

        // Cancelled while it was saved: the error goes above the table.
        send(&mut panel, PanelMessage::CancelEdit);
        send(&mut panel, PanelMessage::Edited(2, failed()));
        assert_eq!(panel.status, Some((false, "no".into())));
        assert!(panel.editing.is_none());
    }

    const WEB: &str = "apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
  namespace: shop
  resourceVersion: '1'
spec:
  replicas: 2
";

    /// An API server with [`WEB`], which is open in the editor, and the messages
    /// for the panel.
    struct Edit {
        panel: ObjectPanel,
        cluster: Arc<std::sync::Mutex<crate::test_support::OneObject>>,
        runner: Runner<PanelMessage>,
        inbox: Inbox<PanelMessage>,
    }

    impl Edit {
        fn new() -> Self {
            let object = opened(WEB).object;
            let (conn, cluster) = crate::test_support::conn_to_one(object);
            let (runner, inbox) = Runner::new();
            let mut edit = Self {
                panel: ObjectPanel::new(conn, Place::native(true)),
                cluster,
                runner,
                inbox,
            };
            edit.load();
            edit
        }

        fn load(&mut self) {
            let mut row = row("shop", "web");
            row.object["apiVersion"] = "apps/v1".into();
            row.object["kind"] = "Deployment".into();
            self.send(PanelMessage::Run {
                group: "apps".into(),
                kind: "Deployment".into(),
                row,
                command: Command::Request(What::EditYaml),
            });
            self.wait();
        }

        fn send(&mut self, message: PanelMessage) {
            self.runner.step(&mut self.panel, [message]);
        }

        fn in_review(&mut self, message: ReviewMessage) {
            self.send(PanelMessage::InReview(message));
        }

        /// Takes what the work has to say next.
        fn wait(&mut self) {
            let batch = futures::executor::block_on(self.inbox.next_batch()).unwrap();
            self.runner.step(&mut self.panel, batch);
        }

        fn review(&mut self, replicas: &str) {
            let yaml = WEB.replace("replicas: 2", &format!("replicas: {replicas}"));
            self.send(PanelMessage::ApplyEdit(yaml));
            assert!(self.panel.editing.as_ref().unwrap().busy);
            self.wait();
        }

        fn shown(&self) -> &review_dialog::Found {
            let review = self.panel.review.as_ref();
            review.and_then(Reviewing::shown).expect("a review")
        }

        /// Whether the text can be edited, and what is said about it.
        fn editor(&self) -> (bool, Option<&str>) {
            let editing = self.panel.editing.as_ref().unwrap();
            (!editing.busy, editing.error.as_deref())
        }

        fn changes(&self) -> Vec<&'static str> {
            std::mem::take(&mut self.cluster.lock().unwrap().changes)
        }

        fn change(&self, replicas: u32) {
            let mut cluster = self.cluster.lock().unwrap();
            cluster.object["spec"]["replicas"] = replicas.into();
            cluster.touch();
        }
    }

    #[test]
    fn nothing_is_saved_before_a_review() {
        let mut edit = Edit::new();
        edit.review("5");
        assert_eq!(edit.changes(), ["PUT dry run"]);
        let shown = edit.shown();
        assert_eq!(shown.title(), "Review Deployment web");
        assert_eq!(shown.changes(), "1 change");
        assert_eq!(shown.headings(), ["Now", "After saving"]);
        let review = edit.panel.review.as_ref().unwrap();
        assert!(review.can_save() && review.remarks().is_empty());

        edit.in_review(ReviewMessage::Save);
        assert!(!edit.panel.review.as_ref().unwrap().can_save());
        // A second click changes nothing.
        edit.in_review(ReviewMessage::Save);
        edit.wait();
        assert_eq!(edit.changes(), ["PUT"]);
        assert!(edit.panel.editing.is_none() && edit.panel.review.is_none());
        let status = Some((true, "Updated Deployment web".to_string()));
        assert_eq!(edit.panel.status, status);
        assert_eq!(edit.cluster.lock().unwrap().object["spec"]["replicas"], 5);
    }

    #[test]
    fn without_a_change_there_is_nothing_to_save() {
        let mut edit = Edit::new();
        edit.review("2");
        assert_eq!(edit.shown().changes(), "Nothing changes");
        assert!(!edit.panel.review.as_ref().unwrap().can_save());
        edit.in_review(ReviewMessage::Save);
        assert_eq!(edit.changes(), ["PUT dry run"]);
        edit.in_review(ReviewMessage::Back);
        assert!(edit.panel.review.is_none());
        assert_eq!(edit.editor(), (true, None));
    }

    #[test]
    fn a_mistake_shows_up_in_the_editor() {
        let mut edit = Edit::new();
        let refusal = (422, "spec.replicas: Invalid value: -1");
        edit.cluster.lock().unwrap().refusals.push_back(refusal);
        edit.review("-1");
        assert!(edit.panel.review.is_none());
        assert_eq!(edit.editor(), (true, Some(refusal.1)));
        edit.review("3");
        assert_eq!(edit.editor(), (false, None));
        assert_eq!(edit.shown().changes(), "1 change");
    }

    #[test]
    fn what_somebody_else_changed_is_never_overwritten() {
        let mut edit = Edit::new();
        edit.change(7);
        edit.review("5");
        assert!(edit.shown().is_outdated());
        assert_eq!(edit.shown().headings(), ["When you opened it", "Now"]);
        let review = edit.panel.review.as_ref().unwrap();
        assert!(!review.can_save());
        assert!(review.remarks()[0].contains("Deployment web has changed"));
        edit.in_review(ReviewMessage::Save);
        assert_eq!(edit.changes().len(), 0);

        // Loading it again starts from what they made of it.
        let before = edit.panel.editing.as_ref().unwrap().number;
        edit.in_review(ReviewMessage::LoadAgain);
        assert!(edit.panel.review.is_none());
        assert_eq!(edit.editor(), (false, None));
        edit.wait();
        let editing = edit.panel.editing.as_ref().unwrap();
        assert!(editing.initial.contains("replicas: 7"));
        assert!(editing.number != before && !editing.busy);
        edit.review("5");
        assert!(edit.panel.review.as_ref().unwrap().can_save());
    }

    #[test]
    fn a_change_after_the_review_makes_a_new_one() {
        let mut edit = Edit::new();
        edit.review("5");
        // Only its version is another one, as after a new status.
        edit.cluster.lock().unwrap().touch();
        edit.in_review(ReviewMessage::Save);
        edit.wait();
        // It stays on the screen until the new one is there.
        assert_eq!(edit.shown().changes(), "1 change");
        assert!(!edit.panel.review.as_ref().unwrap().can_save());
        edit.wait();
        let review = edit.panel.review.as_ref().unwrap();
        assert!(review.can_save());
        assert!(review.remarks()[0].contains("nothing was saved"));
        assert_eq!(edit.changes(), ["PUT dry run", "PUT", "PUT dry run"]);

        edit.change(7);
        edit.in_review(ReviewMessage::Save);
        edit.wait();
        edit.wait();
        assert!(edit.shown().is_outdated());
        assert_eq!(edit.cluster.lock().unwrap().object["spec"]["replicas"], 7);
    }

    #[test]
    fn saving_goes_on_when_the_review_is_left() {
        let mut edit = Edit::new();
        let refusal = (403, "exceeded quota");
        edit.review("5");
        edit.cluster.lock().unwrap().refusals.push_back(refusal);
        edit.in_review(ReviewMessage::Save);
        edit.in_review(ReviewMessage::Back);
        let review = edit.panel.review.as_ref().unwrap();
        assert!(review.shown().is_none());
        assert_eq!(review.busy_label(), "Saving…");
        edit.wait();
        // The outcome comes to the editor.
        assert!(edit.panel.review.is_none());
        assert_eq!(edit.editor(), (true, Some(refusal.1)));
    }

    #[test]
    fn the_outcome_of_a_closed_editor_goes_above_the_table() {
        let mut panel = ObjectPanel::new(conn(), Place::native(true));
        send(
            &mut panel,
            PanelMessage::EditorLoaded(0, row("shop", "web"), Ok(opened("a: 1"))),
        );
        let cx = send(&mut panel, PanelMessage::ApplyEdit("a: 2".into()));
        assert_eq!((cx.started(), cx.changes()), (vec!["review"], 0));
        send(&mut panel, PanelMessage::CancelEdit);
        assert!(panel.review.is_none());

        let saved = |saved| PanelMessage::InReview(ReviewMessage::Saved(1, Ok(saved)));
        let text = "Updated Deployment web".to_string();
        send(
            &mut panel,
            saved(Saved::Saved {
                text: text.clone(),
                as_reviewed: true,
            }),
        );
        assert_eq!(panel.status, Some((true, text.clone())));
        send(
            &mut panel,
            saved(Saved::Saved {
                text: text.clone(),
                as_reviewed: false,
            }),
        );
        let (ok, said) = panel.status.clone().unwrap();
        assert!(ok && said.contains("than the review showed"), "{said}");
        send(&mut panel, saved(Saved::Outdated("Deployment web".into())));
        let (ok, said) = panel.status.clone().unwrap();
        assert!(!ok && said.contains("nothing was saved"), "{said}");
    }

    #[test]
    fn a_text_stays_when_the_object_cannot_be_loaded_again() {
        let mut panel = ObjectPanel::new(conn(), Place::native(true));
        let loaded = |result| PanelMessage::EditorLoaded(0, row("shop", "web"), result);
        send(&mut panel, loaded(Ok(opened("a: 1"))));
        send(&mut panel, loaded(Err(anyhow::anyhow!("not found"))));
        let editing = panel.editing.unwrap();
        assert_eq!(editing.initial, "a: 1");
        assert!(editing.error.unwrap().contains("not found"));
    }

    #[test]
    fn late_values_of_another_object_are_not_shown() {
        let mut panel = ObjectPanel::new(conn(), Place::native(true));
        let values = || Command::Request(What::Values);
        run(&mut panel, values());
        send(&mut panel, PanelMessage::CloseValues);
        run(&mut panel, values());
        send(&mut panel, PanelMessage::ValuesLoaded(1, Ok(Vec::new())));
        assert!(panel.values.as_ref().unwrap().entries.is_none());
        send(&mut panel, PanelMessage::ValuesLoaded(2, Ok(Vec::new())));
        assert!(panel.values.as_ref().unwrap().entries.is_some());
    }

    #[test]
    fn commands_that_need_the_window_are_requests() {
        let mut panel = ObjectPanel::new(conn(), Place::native(true));
        let mut cx = run(&mut panel, Command::Logs(Some("app".into())));
        match cx.take_requests().pop() {
            Some(PanelRequest::OpenDock(DockRequest::Logs { pod, container, .. })) => {
                assert_eq!((pod.as_str(), container.as_deref()), ("web", Some("app")));
            }
            other => panic!("{other:?}"),
        }
        let mut cx = run(&mut panel, Command::Copy("web".into()));
        assert!(matches!(&cx.take_requests()[..], [PanelRequest::Copy(text)] if text == "web"));
    }

    #[test]
    fn the_logs_of_a_workload_open_with_its_selector() {
        let mut panel = ObjectPanel::new(conn(), Place::native(true));
        let run = |panel: &mut ObjectPanel, selector: serde_json::Value| {
            let mut row = row("shop", "web");
            row.object["spec"] = json!({"selector": selector});
            let message = PanelMessage::Run {
                group: "apps".into(),
                kind: "Deployment".into(),
                row,
                command: Command::LogsOfWorkload,
            };
            send(panel, message).take_requests().pop()
        };
        match run(&mut panel, json!({"matchLabels": {"app": "web"}})) {
            Some(PanelRequest::OpenDock(DockRequest::WorkloadLogs { kind, pods, .. })) => {
                assert_eq!(kind, "Deployment");
                assert_eq!(pods.match_labels.unwrap()["app"], "web");
            }
            other => panic!("{other:?}"),
        }
        assert!(run(&mut panel, json!(null)).is_none());
        let status = "Deployment web does not select any pods";
        assert_eq!(panel.status, Some((false, status.into())));
    }

    #[test]
    fn a_pod_is_forwarded_from_its_first_port() {
        let mut panel = ObjectPanel::new(conn(), Place::native(true));
        let mut pod = row("shop", "web");
        pod.object["spec"] = json!({"containers": [{"ports": [{"containerPort": 80}]}]});
        let request = ObjectRequest {
            row: pod,
            what: What::ForwardPod,
        };
        panel.dialog(request, &mut Context::default());
        let forward = panel.forwarding.unwrap();
        assert_eq!((forward.local_port, forward.pod_port), (8080, 80));
    }
}
