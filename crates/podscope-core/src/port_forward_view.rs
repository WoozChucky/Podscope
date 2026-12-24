//! What the port forwarding page and its form show.

use anyhow::Result;
use kube::Client;
use podscope_kube::portforward::{self, ForwardInfo, ForwardRequest};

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

#[cfg(test)]
mod tests {
    use super::*;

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
        let info = ForwardInfo {
            id: 1,
            cluster: "test".into(),
            namespace: "shop".into(),
            pod: "web".into(),
            local_port: 8080,
            pod_port: 80,
        };
        assert_eq!(
            started_text(&info),
            "Forwarding 127.0.0.1:8080 → shop/web:80"
        );
        assert_eq!(browser_url(&local_address(&info)), "http://127.0.0.1:8080/");
    }
}
