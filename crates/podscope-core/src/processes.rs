//! What runs in the background, for the panel of the status bar.

use std::time::Duration;

use podscope_ai::{self as ai, AiRunInfo};
use podscope_kube::copy::{self, CopyInfo};
use podscope_kube::portforward::{self, ForwardInfo};

use crate::model::{Context, Model};
use crate::navigation::ProcessRow;

pub const TITLE: &str = "Background Processes";
pub const LABEL: &str = "Processes";
pub const TIP: &str = "View and stop background port-forwards";
pub const EMPTY: &str = "No active background processes";

/// The port forwards, the AI runs and the copies of this Podscope.
#[derive(Default)]
pub struct Processes {
    forwards: Vec<ForwardInfo>,
    ai_runs: Vec<AiRunInfo>,
    copies: Vec<CopyInfo>,
    pub is_open: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ProcessKind {
    PortForward,
    Copy,
    AiRun,
}

impl ProcessKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::PortForward => "Port Forwards",
            Self::Copy => "File Copies",
            Self::AiRun => "Ask AI",
        }
    }

    pub fn stop_tip(self) -> &'static str {
        match self {
            Self::PortForward => "Stop port-forward",
            Self::Copy => "Stop copy",
            Self::AiRun => "Stop AI run",
        }
    }
}

pub enum ProcessMessage {
    Listed(Vec<ForwardInfo>, Vec<AiRunInfo>, Vec<CopyInfo>),
    /// Opens or closes the panel.
    Open(bool),
    Stop(ProcessKind, u64),
}

impl Processes {
    pub fn count(&self) -> usize {
        self.forwards.len() + self.ai_runs.len() + self.copies.len()
    }

    /// What runs, by kind. A kind without any is left out.
    pub fn sections(&self) -> Vec<(ProcessKind, Vec<ProcessRow>)> {
        let forwards = self.forwards.iter().map(ProcessRow::from).collect();
        let ai_runs = self.ai_runs.iter().map(ProcessRow::from).collect();
        let copies = self.copies.iter().map(ProcessRow::from).collect();
        let sections = [
            (ProcessKind::PortForward, forwards),
            (ProcessKind::Copy, copies),
            (ProcessKind::AiRun, ai_runs),
        ];
        let is_used = |(_, rows): &(_, Vec<_>)| !rows.is_empty();
        sections.into_iter().filter(is_used).collect()
    }
}

impl Model for Processes {
    type Message = ProcessMessage;
    type Request = ();

    fn start(&mut self, cx: &mut Context<Self>) {
        cx.start("processes", |out| async move {
            let mut last = (Vec::new(), Vec::new(), Vec::new());
            loop {
                let now = (portforward::list(), ai::list_runs(), copy::list());
                if now != last {
                    last = now.clone();
                    if !out.send(ProcessMessage::Listed(now.0, now.1, now.2)) {
                        return;
                    }
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
    }

    fn update(&mut self, message: ProcessMessage, cx: &mut Context<Self>) {
        match message {
            ProcessMessage::Listed(forwards, ai_runs, copies) => {
                (self.forwards, self.ai_runs, self.copies) = (forwards, ai_runs, copies);
            }
            ProcessMessage::Open(is_open) => self.is_open = is_open,
            ProcessMessage::Stop(ProcessKind::PortForward, id) => {
                self.forwards.retain(|forward| forward.id != id);
                cx.save(move || portforward::stop(id));
            }
            // These stay in the list until they have stopped.
            ProcessMessage::Stop(ProcessKind::Copy, id) => cx.save(move || copy::stop(id)),
            ProcessMessage::Stop(ProcessKind::AiRun, id) => cx.save(move || ai::cancel_run(id)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forward(id: u64) -> ForwardInfo {
        ForwardInfo {
            id,
            cluster: "dev".into(),
            namespace: "shop".into(),
            pod: "web".into(),
            local_port: 8080,
            pod_port: 80,
        }
    }

    fn send(model: &mut Processes, message: ProcessMessage) {
        model.update(message, &mut Context::default());
    }

    #[test]
    fn only_kinds_that_run_have_a_section() {
        let mut model = Processes::default();
        assert!(model.sections().is_empty());
        let listed = ProcessMessage::Listed(vec![forward(1), forward(2)], Vec::new(), Vec::new());
        send(&mut model, listed);
        let sections = model.sections();
        assert_eq!((model.count(), sections.len()), (2, 1));
        assert_eq!(sections[0].0, ProcessKind::PortForward);
        assert_eq!(sections[0].1[0].target, "dev · shop/web");
    }

    #[test]
    fn a_stopped_forward_is_gone_at_once() {
        let mut model = Processes::default();
        send(
            &mut model,
            ProcessMessage::Listed(vec![forward(1), forward(2)], Vec::new(), Vec::new()),
        );
        send(
            &mut model,
            ProcessMessage::Stop(ProcessKind::PortForward, 1),
        );
        assert_eq!(model.count(), 1);
        assert_eq!(model.sections()[0].1[0].id, 2);
    }
}
