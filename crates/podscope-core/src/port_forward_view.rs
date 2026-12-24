//! The port forwarding page and its form.

use std::time::Duration;

use anyhow::Result;
use kube::Client;
use podscope_kube::portforward::{self, ForwardInfo, ForwardRequest};

use crate::grid::{Cell, Column, Grid, GridMessage, Sheet};
use crate::k8s::ClusterConn;
use crate::model::{Context, Model};
use crate::object_panel::{describe, Status};

/// Checks what the user typed into the form. The error says what to correct.
pub fn forward_request(
    namespace: &str,
    pod: &str,
    local_port: &str,
    pod_port: &str,
) -> Result<ForwardRequest, &'static str> {
    let namespace = namespace.trim().to_string();
    let pod = pod.trim().to_string();
    if namespace.is_empty() || pod.is_empty() {
        return Err("Namespace and pod name are required.");
    }
    let port = |text: &str| text.trim().parse::<u16>().ok().filter(|port| *port > 0);
    Ok(ForwardRequest {
        namespace,
        pod,
        local_port: port(local_port).ok_or("Local port must be a number between 1 and 65535.")?,
        pod_port: port(pod_port).ok_or("Pod port must be a number between 1 and 65535.")?,
    })
}

/// Starts a forward and returns what to tell the user about it.
pub async fn start(client: &Client, cluster: &str, request: &ForwardRequest) -> Result<String> {
    let info = portforward::start(
        client,
        cluster,
        &request.namespace,
        &request.pod,
        request.local_port,
        request.pod_port,
    )
    .await?;
    Ok(started_text(&info))
}

fn started_text(info: &ForwardInfo) -> String {
    format!(
        "Forwarding {} → {}/{}:{}",
        local_address(info),
        info.namespace,
        info.pod,
        info.pod_port
    )
}

/// Where the pod can be reached from this machine.
pub fn local_address(info: &ForwardInfo) -> String {
    format!("127.0.0.1:{}", info.local_port)
}

/// The page to open in a browser for a [`local_address`].
pub fn browser_url(address: &str) -> String {
    format!("http://{address}/")
}

// ---------------------------------------------------------------- page ---

/// Shown instead of the table while there is nothing in it.
pub const NOTHING_FORWARDED: &str = "No active port forwards";
pub const NOTHING_FORWARDED_HINT: &str =
    "Forward a local port to a pod to reach it from this machine.";

/// The columns of the table. A button to stop comes after them.
pub const COLUMNS: [&str; 5] = ["Cluster", "Namespace", "Pod", "Local address", "Pod port"];

/// The column with the button of each forward.
pub const STOP_COLUMN: &str = "Actions";

pub const ADD_HINT: &str = "Forward a local port to a pod";
pub const STOP_HINT: &str = "Stop this forward and close the local port";

/// What can be done with a forward.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ForwardCommand {
    OpenInBrowser,
    CopyAddress,
    Stop,
}

impl ForwardCommand {
    /// The menu of a forward, with `None` for a line between entries.
    pub const MENU: [Option<Self>; 4] = [
        Some(Self::OpenInBrowser),
        Some(Self::CopyAddress),
        None,
        Some(Self::Stop),
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::OpenInBrowser => "Open in Browser",
            Self::CopyAddress => "Copy Address",
            Self::Stop => "Stop",
        }
    }
}

/// The forwards of all clusters, and the form for another one to a pod of this
/// cluster.
pub struct PortForwards {
    conn: ClusterConn,
    namespaces: Vec<String>,
    sheet: Sheet<ForwardInfo>,
    /// Whether the form is open.
    pub adding: bool,
    pub status: Status,
}

pub enum ForwardsMessage {
    Namespaces(Vec<String>),
    /// Something about the columns.
    Grid(GridMessage),
    Listed(Vec<ForwardInfo>),
    OpenForm,
    CloseForm,
    Start(ForwardRequest),
    Started(Result<String>),
    Run(ForwardInfo, ForwardCommand),
    Status(Status),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ForwardsRequest {
    OpenUrl(String),
    Copy(String),
}

impl PortForwards {
    pub fn new(conn: ClusterConn, namespaces: Vec<String>) -> Self {
        Self {
            conn,
            namespaces,
            sheet: Sheet::new(load_grid()),
            adding: false,
            status: None,
        }
    }

    pub fn sheet(&self) -> &Sheet<ForwardInfo> {
        &self.sheet
    }

    pub fn count_text(&self) -> String {
        format!("{} active", self.sheet.total())
    }

    /// What the form has as the namespace when it opens.
    pub fn first_namespace(&self) -> String {
        self.namespaces.first().cloned().unwrap_or_default()
    }

    /// Lists the forwards now and every two seconds from then on, because they
    /// can also be started elsewhere.
    fn follow(&self, cx: &mut Context<Self>) {
        cx.start("forwards", |out| async move {
            while out.send(ForwardsMessage::Listed(portforward::list())) {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
    }

    fn start_forward(&mut self, request: ForwardRequest, cx: &mut Context<Self>) {
        self.adding = false;
        let client = self.conn.client.clone();
        let cluster = self.conn.context.name.clone();
        cx.finish(
            &self.conn.context.name,
            async move { start(&client, &cluster, &request).await },
            describe,
            ForwardsMessage::Started,
        );
    }

    fn run(&self, forward: ForwardInfo, command: ForwardCommand, cx: &mut Context<Self>) {
        let address = local_address(&forward);
        match command {
            ForwardCommand::OpenInBrowser => {
                cx.request(ForwardsRequest::OpenUrl(browser_url(&address)));
            }
            ForwardCommand::CopyAddress => cx.request(ForwardsRequest::Copy(address)),
            ForwardCommand::Stop => {
                cx.save(move || portforward::stop(forward.id));
                self.follow(cx);
            }
        }
    }
}

fn load_grid() -> Grid {
    let mut columns = Column::all(&COLUMNS);
    // It has the button to stop the forward.
    columns.push(Column::new(STOP_COLUMN).at_least(100.0));
    for column in &mut columns {
        column.is_needed = column.name == STOP_COLUMN || column.name == "Pod";
        column.takes_rest = column.name == "Pod";
    }
    Grid::load("port-forwards", columns)
}

fn cells(forward: &ForwardInfo) -> Vec<Cell> {
    vec![
        Cell::text(&forward.cluster),
        Cell::dim(&forward.namespace),
        Cell::text(&forward.pod),
        Cell::styled(local_address(forward), "mono"),
        Cell::text(forward.pod_port.to_string()),
        Cell::text(""),
    ]
}

impl Model for PortForwards {
    type Message = ForwardsMessage;
    type Request = ForwardsRequest;

    fn start(&mut self, cx: &mut Context<Self>) {
        self.follow(cx);
    }

    fn update(&mut self, message: ForwardsMessage, cx: &mut Context<Self>) {
        use ForwardsMessage as M;
        match message {
            M::Namespaces(namespaces) => self.namespaces = namespaces,
            M::Grid(message) => self.sheet.update(message, cx),
            M::Listed(forwards) => {
                let rows = forwards
                    .into_iter()
                    .map(|forward| (cells(&forward), forward));
                let rows = rows.map(|(cells, forward)| (forward, cells)).collect();
                self.sheet.set_rows(rows);
            }
            M::OpenForm => {
                self.status = None;
                self.adding = true;
            }
            M::CloseForm => self.adding = false,
            M::Start(request) => self.start_forward(request, cx),
            M::Started(result) => {
                self.status = Some(describe(&result));
                self.follow(cx);
            }
            M::Run(forward, command) => self.run(forward, command, cx),
            M::Status(status) => self.status = status,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::conn;

    fn forward(id: u64) -> ForwardInfo {
        ForwardInfo {
            id,
            cluster: "test".into(),
            namespace: "shop".into(),
            pod: "web".into(),
            local_port: 8080,
            pod_port: 80,
        }
    }

    fn send(page: &mut PortForwards, message: ForwardsMessage) -> Context<PortForwards> {
        let mut cx = Context::default();
        page.update(message, &mut cx);
        cx
    }

    #[test]
    fn a_forward_is_started_from_the_form() {
        let mut page = PortForwards::new(conn(), vec!["shop".into(), "flux".into()]);
        assert_eq!(page.first_namespace(), "shop");
        page.status = Some((false, "an earlier problem".into()));
        send(&mut page, ForwardsMessage::OpenForm);
        assert!(page.adding && page.status.is_none());

        let request = forward_request("shop", "web", "8080", "80").ok().unwrap();
        let cx = send(&mut page, ForwardsMessage::Start(request));
        assert_eq!(cx.changes(), 1);
        assert!(!page.adding);

        // The list is read again at once.
        let cx = send(&mut page, ForwardsMessage::Started(Ok("Forwarding".into())));
        assert_eq!(cx.started(), ["forwards"]);
        assert_eq!(page.status, Some((true, "Forwarding".into())));
        let failed = Err(anyhow::anyhow!("no such pod"));
        send(&mut page, ForwardsMessage::Started(failed));
        assert_eq!(page.status, Some((false, "no such pod".into())));
    }

    #[test]
    fn the_menu_of_a_forward_does_what_it_says() {
        let mut page = PortForwards::new(conn(), Vec::new());
        send(&mut page, ForwardsMessage::Listed(vec![forward(1)]));
        assert_eq!(page.count_text(), "1 active");
        let mut run = |command| {
            // No forward of this test program has this number.
            send(&mut page, ForwardsMessage::Run(forward(u64::MAX), command))
        };
        assert_eq!(
            run(ForwardCommand::OpenInBrowser).take_requests(),
            [ForwardsRequest::OpenUrl("http://127.0.0.1:8080/".into())]
        );
        assert_eq!(
            run(ForwardCommand::CopyAddress).take_requests(),
            [ForwardsRequest::Copy("127.0.0.1:8080".into())]
        );
        assert_eq!(run(ForwardCommand::Stop).started(), ["forwards"]);
    }

    #[test]
    fn a_form_is_checked_from_top_to_bottom() {
        let error = |namespace, pod, local, remote| {
            forward_request(namespace, pod, local, remote)
                .err()
                .unwrap()
        };
        assert_eq!(
            error(" ", "web", "", ""),
            "Namespace and pod name are required."
        );
        assert_eq!(
            error("shop", "", "80", "80"),
            "Namespace and pod name are required."
        );
        for port in ["", "0", "65536", "-1", "http"] {
            assert_eq!(
                error("shop", "web", port, port),
                "Local port must be a number between 1 and 65535."
            );
            assert_eq!(
                error("shop", "web", "8080", port),
                "Pod port must be a number between 1 and 65535."
            );
        }
        let request = forward_request(" shop ", " web ", " 8080 ", " 80 ").ok();
        assert!(
            request
                == Some(ForwardRequest {
                    namespace: "shop".into(),
                    pod: "web".into(),
                    local_port: 8080,
                    pod_port: 80,
                })
        );
    }

    #[test]
    fn a_forward_is_named_by_both_ends() {
        let info = forward(1);
        assert_eq!(
            started_text(&info),
            "Forwarding 127.0.0.1:8080 → shop/web:80"
        );
        assert_eq!(browser_url(&local_address(&info)), "http://127.0.0.1:8080/");
    }
}
