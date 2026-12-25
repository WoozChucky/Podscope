//! How a program ended that was run in a container.

use k8s_openapi::api::core::v1::Pod;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Status;
use kube::api::{Api, AttachParams};
use kube::Client;

/// Why a program did not do what it was started for.
#[derive(Clone, Debug, PartialEq)]
pub enum ExecProblem {
    /// The container does not have it.
    Missing,
    /// It ended with this code, which is not 0.
    Code(i32),
    /// It could not be started, for this reason.
    NotStarted(String),
    /// The connection ended before the program did.
    Lost,
}

/// Whether this is what a container runtime says about a program that is not in
/// the container.
fn is_missing(message: &str) -> bool {
    message.contains("exec: \"")
        && ["not found", "no such file"]
            .iter()
            .any(|sign| message.contains(sign))
}

/// What the status says that comes when a program has ended.
pub fn outcome(status: Option<&Status>) -> Result<(), ExecProblem> {
    let Some(status) = status else {
        return Err(ExecProblem::Lost);
    };
    if status.status.as_deref() == Some("Success") {
        return Ok(());
    }
    let causes = status.details.iter().flat_map(|details| &details.causes);
    let code = causes
        .flatten()
        .filter(|cause| cause.reason.as_deref() == Some("ExitCode"))
        .find_map(|cause| cause.message.as_ref()?.parse().ok());
    let message = status.message.clone().unwrap_or_default();
    Err(match code {
        Some(code) => ExecProblem::Code(code),
        None if is_missing(&message) => ExecProblem::Missing,
        None => ExecProblem::NotStarted(message),
    })
}

/// Runs a program that needs no input, and leaves out what it says.
pub async fn run(
    client: &Client,
    namespace: &str,
    pod: &str,
    container: &str,
    command: &[&str],
) -> anyhow::Result<Result<(), ExecProblem>> {
    let pods: Api<Pod> = Api::namespaced(client.clone(), namespace);
    // One of the streams has to be asked for.
    let params = AttachParams::default().container(container).stderr(false);
    let mut program = pods.exec(pod, command.iter().copied(), &params).await?;
    let status = program.take_status();
    let ended = program.join().await;
    let status = match status {
        Some(status) => status.await,
        None => None,
    };
    if status.is_none() {
        ended?;
    }
    Ok(outcome(status.as_ref()))
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    fn of(status: Value) -> Result<(), ExecProblem> {
        outcome(Some(&serde_json::from_value(status).unwrap()))
    }

    #[test]
    fn a_program_did_well_only_if_the_cluster_says_so() {
        assert_eq!(of(json!({"status": "Success"})), Ok(()));
        let failed = json!({
            "status": "Failure", "reason": "NonZeroExitCode",
            "message": "command terminated with non-zero exit code: exit status 2",
            "details": {"causes": [{"reason": "ExitCode", "message": "2"}]}
        });
        assert_eq!(of(failed), Err(ExecProblem::Code(2)));
        assert_eq!(outcome(None), Err(ExecProblem::Lost));
        assert!(of(json!({})).is_err());
    }

    #[test]
    fn a_missing_program_is_told_from_other_problems() {
        for message in [
            r#"OCI runtime exec failed: exec: "tar": executable file not found in $PATH"#,
            r#"error executing command: exec: "/bin/sh": stat /bin/sh: no such file or directory"#,
        ] {
            let status = json!({"status": "Failure", "message": message});
            assert_eq!(of(status), Err(ExecProblem::Missing), "{message}");
        }
        let gone = "container not found (\"web\")";
        assert_eq!(
            of(json!({"status": "Failure", "message": gone})),
            Err(ExecProblem::NotStarted(gone.into()))
        );
    }
}
