//! What tests of several modules need.

use std::collections::{HashMap, VecDeque};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::Result;
use futures::future::BoxFuture;
use kube::{Client, Config};
use podscope_ai::{AiEvent, WireMessage};
use podscope_settings::AiSettings;
use serde_json::{json, Value};

use crate::ask_ai::{Change, Outside, Request};
use crate::chat::{self, Conversation, TurnCtx};
use crate::k8s::{ClusterConn, ContextInfo};
use crate::rows::RowView;

/// A connection to a cluster that never answers, so that no result comes
/// between the steps of a test.
pub fn conn() -> ClusterConn {
    static SILENT: OnceLock<TcpListener> = OnceLock::new();
    let silent = SILENT.get_or_init(|| TcpListener::bind("127.0.0.1:0").unwrap());
    conn_to(&format!("http://{}", silent.local_addr().unwrap()))
}

/// A connection to a server that a test brings along.
pub fn conn_to(server: &str) -> ClusterConn {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _runtime = crate::model::handle().enter();
    ClusterConn {
        client: Client::try_from(Config::new(server.parse().unwrap())).unwrap(),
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
