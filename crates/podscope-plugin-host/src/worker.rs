//! Experimental parent supervision for the no-import component worker.
//!
//! The caller must choose a trusted worker executable, create the approved
//! session, and apply platform-specific OS sandboxing before production use.
//! No plugin-controlled path, arguments or environment should reach this API.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use podscope_plugin_api::{UiDocument, MAX_COMPONENT_BYTES, MAX_WORKER_RESPONSE_BYTES};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::PluginSession;

const MAX_WALL_TIME: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerError {
    InvalidInput,
    Revoked,
    TimedOut,
    LaunchFailed,
    ResourceLimitsUnavailable,
    Protocol,
    WorkerFailed,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    ok: bool,
    document: Option<UiDocument>,
    error: Option<String>,
}

fn parse_reply(bytes: &[u8]) -> Result<UiDocument, WorkerError> {
    if bytes.is_empty() || bytes.len() > MAX_WORKER_RESPONSE_BYTES {
        return Err(WorkerError::Protocol);
    }
    let reply: Reply = serde_json::from_slice(bytes).map_err(|_| WorkerError::Protocol)?;
    match (reply.ok, reply.document, reply.error) {
        (true, Some(document), None) => {
            document.validate().map_err(|_| WorkerError::Protocol)?;
            Ok(document)
        }
        (false, None, Some(error)) if error.len() <= 1024 => Err(WorkerError::WorkerFailed),
        _ => Err(WorkerError::Protocol),
    }
}

/// Start a fresh worker with private inherited pipes and an empty environment.
/// The trusted caller owns `worker_path`; it is never supplied by a plugin.
/// A hard deadline and revocation terminate the process, including compilation.
/// Windows uses a job object for process/memory limits; other platforms fail
/// closed. This is not an OS-level filesystem or network sandbox.
pub async fn render_in_worker(
    worker_path: &Path,
    session: &PluginSession,
    component: &[u8],
    wall_time: Duration,
) -> Result<UiDocument, WorkerError> {
    if session.is_revoked() {
        return Err(WorkerError::Revoked);
    }
    if !worker_path.is_absolute() || component.is_empty() || component.len() > MAX_COMPONENT_BYTES {
        return Err(WorkerError::InvalidInput);
    }
    let mut command = Command::new(worker_path);
    command
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = command.spawn().map_err(|_| WorkerError::LaunchFailed)?;
    // The worker is blocked reading stdin until after the job is attached.
    let _job = crate::job::attach(&child).map_err(|_| WorkerError::ResourceLimitsUnavailable)?;
    let mut stdin = child.stdin.take().ok_or(WorkerError::LaunchFailed)?;
    let mut stdout = child.stdout.take().ok_or(WorkerError::LaunchFailed)?;

    let operation = async {
        stdin
            .write_u32(component.len() as u32)
            .await
            .map_err(|_| WorkerError::Protocol)?;
        stdin
            .write_all(component)
            .await
            .map_err(|_| WorkerError::Protocol)?;
        stdin.shutdown().await.map_err(|_| WorkerError::Protocol)?;
        drop(stdin);
        let size = stdout.read_u32().await.map_err(|_| WorkerError::Protocol)? as usize;
        if size == 0 || size > MAX_WORKER_RESPONSE_BYTES {
            return Err(WorkerError::Protocol);
        }
        let mut bytes = vec![0; size];
        stdout
            .read_exact(&mut bytes)
            .await
            .map_err(|_| WorkerError::Protocol)?;
        let mut trailing = [0u8; 1];
        if stdout
            .read(&mut trailing)
            .await
            .map_err(|_| WorkerError::Protocol)?
            != 0
        {
            return Err(WorkerError::Protocol);
        }
        let status = child.wait().await.map_err(|_| WorkerError::WorkerFailed)?;
        if !status.success() {
            return Err(WorkerError::WorkerFailed);
        }
        parse_reply(&bytes)
    };
    let result = tokio::select! {
        biased;
        _ = session.revoked() => Err(WorkerError::Revoked),
        result = tokio::time::timeout(wall_time.min(MAX_WALL_TIME), operation) => {
            result.unwrap_or(Err(WorkerError::TimedOut))
        }
    };
    if result.is_err() {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    // Check again before returning; the caller must also reject stale results
    // if revocation races with delivery to the UI.
    if session.is_revoked() {
        Err(WorkerError::Revoked)
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_malformed_unbounded_or_ambiguous_worker_responses() {
        for body in [
            r#"{"ok":true}"#,
            r#"{"ok":true,"document":{"components":[]},"error":"also failed"}"#,
            r#"{"ok":true,"document":{"components":[{"type":"html","html":"bad"}]}}"#,
            r#"{"ok":true,"document":{"components":[]},"extra":true}"#,
        ] {
            assert_eq!(
                parse_reply(body.as_bytes()).err(),
                Some(WorkerError::Protocol)
            );
        }
        assert_eq!(
            parse_reply(&vec![b' '; MAX_WORKER_RESPONSE_BYTES + 1]).err(),
            Some(WorkerError::Protocol)
        );
        assert!(parse_reply(br#"{"ok":true,"document":{"components":[]}}"#).is_ok());
        assert_eq!(
            parse_reply(br#"{"ok":false,"error":"failure"}"#).err(),
            Some(WorkerError::WorkerFailed)
        );
    }
}
