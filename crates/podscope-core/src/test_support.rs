//! What tests of several modules need.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Result;
use futures::future::BoxFuture;
use kube::Config;
use podscope_ai::{AiEvent, WireMessage};
use podscope_integrations::helm::Release;
use podscope_observability::cost::{Allocation, NamespaceCost, Trend, TrendBucket, IDLE};
use podscope_settings::AiSettings;
use serde_json::{json, Value};

use crate::ask_ai::{Change, Outside, Request};
use crate::chat::{self, Conversation, TurnCtx};
use crate::cost_view::{Figures, Slots};
use crate::k8s::{ClusterConn, ContextInfo};
use crate::rows::RowView;

/// A connection to a cluster that never answers, so that no result comes
/// between the steps of a test.
pub fn conn() -> ClusterConn {
    static SILENT: OnceLock<SocketAddr> = OnceLock::new();
    let silent = SILENT.get_or_init(|| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        // Connections that nobody accepts are refused once too many of them
        // wait. The kept ones stay open.
        std::thread::spawn(move || listener.incoming().collect::<Vec<_>>());
        address
    });
    conn_to(&format!("http://{silent}"))
}

/// A connection to a server that a test brings along. From then on, the helm
/// CLI is not used.
pub fn conn_to(server: &str) -> ClusterConn {
    podscope_integrations::helm_cli::pretend();
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _runtime = crate::model::handle().enter();
    ClusterConn {
        client: podscope_kube::client_for(Config::new(server.parse().unwrap())).unwrap(),
        context: Arc::new(ContextInfo {
            name: "dev".into(),
            namespace: None,
            server: None,
            source: None,
            file: PathBuf::new(),
        }),
        server: server.to_string(),
        version: None,
        cache: Default::default(),
        discovery: Default::default(),
        integration_versions: Default::default(),
        access: Default::default(),
    }
}

/// An API server with one object, which can be read, replaced and tried.
#[derive(Default)]
pub struct OneObject {
    pub object: Value,
    /// What the next changes are answered with instead: code and message.
    pub refusals: VecDeque<(u16, &'static str)>,
    /// The requests that would change something, such as "PUT dry run".
    pub changes: Vec<&'static str>,
}

/// A connection to a server that has only this object.
pub fn conn_to_one(object: Value) -> (ClusterConn, Arc<Mutex<OneObject>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(Mutex::new(OneObject {
        object,
        ..OneObject::default()
    }));
    let shared = state.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            // A connection can be given up at any time.
            let _ = serve(&stream, &shared);
        }
    });
    (conn_to(&server), state)
}

fn serve(mut stream: &TcpStream, state: &Mutex<OneObject>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream);
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        lines.push(line.to_lowercase());
    }
    let length = lines.iter().find_map(|line| {
        let length = line.strip_prefix("content-length:")?;
        length.trim().parse().ok()
    });
    let mut body = vec![0; length.unwrap_or(0)];
    reader.read_exact(&mut body)?;
    let request = lines.first().map(String::as_str).unwrap_or_default();
    let (code, answer) = state.lock().unwrap().answer(request, &body);
    let answer = answer.to_string();
    write!(
        stream,
        "HTTP/1.1 {code} x\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{answer}",
        answer.len()
    )
}

impl OneObject {
    fn answer(&mut self, request: &str, body: &[u8]) -> (u16, Value) {
        if request.contains("selfsubjectaccessreviews") {
            // The user may do everything, and to ask changes nothing.
            let mut review: Value = serde_json::from_slice(body).unwrap_or_default();
            review["status"] = json!({"allowed": true});
            return (201, review);
        }
        let kind = self.object["kind"].as_str().unwrap_or_default();
        let plural = format!("{}s", kind.to_lowercase());
        let failure = |code: u16, reason: &str, message: &str| {
            let status = json!({
                "kind": "Status", "apiVersion": "v1", "status": "Failure",
                "code": code, "reason": reason, "message": message,
            });
            (code, status)
        };
        let (method, path) = request.split_once(' ').unwrap_or_default();
        if method == "get" && !path.contains(&plural) {
            let resource = |name: String| json!({"name": name, "singularName": "", "namespaced": true, "kind": kind, "verbs": []});
            let resources = [
                resource(plural.clone()),
                resource(format!("{plural}/status")),
            ];
            let version = &self.object["apiVersion"];
            let list =
                json!({"kind": "APIResourceList", "groupVersion": version, "resources": resources});
            return (200, list);
        }
        let is_dry_run = path.contains("dryrun=all");
        match (method, is_dry_run) {
            ("get", _) => return (200, self.object.clone()),
            ("post", _) => {
                self.changes.push("POST");
                return failure(409, "AlreadyExists", "already exists");
            }
            (_, true) => self.changes.push("PUT dry run"),
            _ => self.changes.push("PUT"),
        }
        if let Some((code, message)) = self.refusals.pop_front() {
            return failure(code, "Refused", message);
        }
        let mut object: Value = serde_json::from_slice(body).unwrap();
        if object["metadata"]["resourceVersion"] != self.object["metadata"]["resourceVersion"] {
            return failure(409, "Conflict", "the object has been modified");
        }
        if !is_dry_run {
            self.touch();
            object["metadata"]["resourceVersion"] =
                self.object["metadata"]["resourceVersion"].clone();
            self.object = object.clone();
        }
        (200, object)
    }

    /// Gives the object a new version, as every change does.
    pub fn touch(&mut self) {
        let version = &mut self.object["metadata"]["resourceVersion"];
        *version = format!("{}1", version.as_str().unwrap_or_default()).into();
    }
}

pub fn row(namespace: &str, name: &str) -> RowView {
    RowView {
        namespace: namespace.into(),
        name: name.into(),
        cells: Vec::new(),
        object: json!({"metadata": {"namespace": namespace, "name": name}}),
        ts: 0,
    }
}

/// Costs that a source measured in a window: the namespaces, each with its
/// share of both hours in the chart.
pub fn cost_figures(window: &str, costs: &[(&str, f64)]) -> Figures {
    let namespaces = costs.iter().map(|(name, total)| NamespaceCost {
        namespace: name.to_string(),
        cpu_cost: total * 0.75,
        ram_cost: total * 0.25,
        pv_cost: 0.0,
        network_cost: 0.0,
        total_cost: *total,
        efficiency: Some(0.5),
        cpu_efficiency: Some(0.5),
        ram_efficiency: None,
        is_idle: *name == IDLE,
    });
    let bucket = |hour: i64| TrendBucket {
        started_at: hour * 3_600_000,
        cost_by_namespace: costs
            .iter()
            .map(|(n, c)| (n.to_string(), c / 2.0))
            .collect(),
    };
    let mut slots = Slots::default();
    let named = costs.iter().filter(|(name, _)| *name != IDLE);
    for (slot, (name, _)) in slots.iter_mut().zip(named) {
        *slot = Some(name.to_string());
    }
    Figures {
        allocation: Allocation {
            window: window.to_string(),
            currency: "USD".to_string(),
            total_cost: costs.iter().map(|(_, cost)| cost).sum(),
            namespaces: namespaces.collect(),
            efficiency: None,
        },
        trend: Trend {
            window: window.to_string(),
            step: "1h".to_string(),
            buckets: vec![bucket(0), bucket(1)],
        },
        slots,
        source: "OpenCost".to_string(),
        measured: true,
        fetched_at: Instant::now(),
    }
}

/// Ask AI without a provider, a cluster, settings or files. It writes down what
/// it was asked for.
#[derive(Default)]
pub struct FakeOutside {
    pub settings: Mutex<AiSettings>,
    /// What the model says, reply by reply. It says nothing more after that,
    /// until it is stopped.
    pub replies: Mutex<VecDeque<Vec<AiEvent>>>,
    pub conversations: Mutex<HashMap<String, Vec<WireMessage>>>,
    log: Mutex<Vec<String>>,
}

impl FakeOutside {
    /// With a model, which needs no key.
    pub fn new(replies: impl IntoIterator<Item = Vec<AiEvent>>) -> Arc<Self> {
        let fake = Self::default();
        fake.settings.lock().unwrap().openai.model_ids = "made-up".into();
        fake.replies.lock().unwrap().extend(replies);
        Arc::new(fake)
    }

    /// What was asked for since the last time.
    pub fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut self.log.lock().unwrap())
    }

    fn note(&self, what: impl Into<String>) {
        self.log.lock().unwrap().push(what.into());
    }
}

/// The model says this.
pub fn says(text: &str) -> AiEvent {
    AiEvent::Text(text.into())
}

/// The model calls this tool.
pub fn calls(index: usize, tool: &str, args: Value) -> AiEvent {
    AiEvent::ToolCallDelta {
        index,
        id: Some(format!("call-{index}")),
        name: Some(tool.into()),
        arguments: args.to_string(),
    }
}

impl Outside for FakeOutside {
    fn load_settings(&self) -> AiSettings {
        self.settings.lock().unwrap().clone()
    }

    fn change_settings(&self, change: Change) {
        change(&mut self.settings.lock().unwrap());
    }

    fn save_draft(&self, _: &AiSettings, draft: AiSettings) -> Result<AiSettings, String> {
        self.note("save settings");
        *self.settings.lock().unwrap() = draft.clone();
        Ok(draft)
    }

    fn load_conversation(&self, context: &str) -> Conversation {
        let saved = self.conversations.lock().unwrap();
        let wire = saved.get(context).cloned().unwrap_or_default();
        (chat::msgs_from_wire(&wire), wire)
    }

    fn save_conversation(&self, context: &str, wire: &[WireMessage]) {
        let mut saved = self.conversations.lock().unwrap();
        saved.insert(context.into(), wire.to_vec());
    }

    fn reply<'a>(
        &'a self,
        request: &'a Request,
        on_event: &'a mut (dyn FnMut(AiEvent) + Send),
    ) -> BoxFuture<'a, Result<()>> {
        self.note("reply");
        Box::pin(async move {
            let reply = self.replies.lock().unwrap().pop_front();
            if let Some(reply) = reply {
                reply.into_iter().for_each(on_event);
                return Ok(());
            }
            while !request.cancel.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok(())
        })
    }

    fn read<'a>(
        &'a self,
        _: &'a TurnCtx,
        tool: &'a str,
        args: &'a Value,
    ) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            self.note(format!("read {tool} {args}"));
            Ok(json!({"found": 3}))
        })
    }

    fn search<'a>(&'a self, args: &'a Value) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            self.note(format!("search {args}"));
            Ok(json!({"results": []}))
        })
    }

    fn check_connection<'a>(&'a self, _: &'a AiSettings) -> BoxFuture<'a, (bool, String)> {
        Box::pin(async move {
            self.note("check");
            (true, "Connection successful".into())
        })
    }

    fn launch_cli(&self, executable: &str) -> Result<()> {
        self.note(format!("launch {executable}"));
        Ok(())
    }
}

/// A release at its first revision.
pub fn release(namespace: &str, name: &str) -> Release {
    Release {
        namespace: namespace.into(),
        storage_namespace: namespace.into(),
        name: name.into(),
        revision: 1,
        status: "deployed".into(),
        chart: "web".into(),
        chart_version: "1.0.0".into(),
        app_version: String::new(),
        updated: String::new(),
        description: String::new(),
        manifest: String::new(),
    }
}
