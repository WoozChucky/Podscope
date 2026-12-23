//! Finding in-cluster services by label and reading from them through the
//! Kubernetes API server's service proxy, so no port-forward is needed.
//!
//! Proxy URLs: <https://kubernetes.io/docs/tasks/access-application-cluster/access-cluster-services/>

use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result};
use k8s_openapi::api::core::v1::{Service, ServicePort};
use kube::api::ListParams;
use kube::client::Body;
use kube::{Api, Client};

/// One service port reachable through the API server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceHandle {
    pub namespace: String,
    pub name: String,
    pub port: u16,
    https: bool,
}

impl ServiceHandle {
    #[cfg(test)]
    pub(crate) fn for_test(name: &str) -> Self {
        Self {
            namespace: "test".to_string(),
            name: name.to_string(),
            port: 80,
            https: false,
        }
    }

    fn proxy_path(&self, path: &str) -> String {
        let scheme = if self.https { "https:" } else { "" };
        format!(
            "/api/v1/namespaces/{}/services/{scheme}{}:{}/proxy{path}",
            self.namespace, self.name, self.port
        )
    }
}

/// How to recognize a product's service: the labels its chart sets and the
/// port it documents, by number and by name.
pub(crate) struct Lookup {
    pub selector: &'static str,
    pub ports: &'static [u16],
    pub port_names: &'static [&'static str],
}

/// The services matching a lookup, best port match first.
pub(crate) async fn find_services(client: &Client, lookup: &Lookup) -> Result<Vec<ServiceHandle>> {
    let services = Api::<Service>::all(client.clone())
        .list(&ListParams::default().labels(lookup.selector))
        .await
        .context("listing services")?;
    Ok(rank_services(services.items, lookup))
}

fn rank_services(services: Vec<Service>, lookup: &Lookup) -> Vec<ServiceHandle> {
    let mut ranked: Vec<(usize, ServiceHandle)> = services
        .into_iter()
        .filter_map(|service| {
            let ports = service.spec?.ports?;
            let (rank, port) = choose_port(&ports, lookup)?;
            let name = port.name.as_deref().unwrap_or_default();
            Some((
                rank,
                ServiceHandle {
                    namespace: service.metadata.namespace?,
                    name: service.metadata.name?,
                    port: u16::try_from(port.port).ok()?,
                    https: port.app_protocol.as_deref() == Some("https")
                        || name.starts_with("https"),
                },
            ))
        })
        .collect();
    ranked.sort_by(|(a_rank, a), (b_rank, b)| {
        (a_rank, &a.namespace, &a.name).cmp(&(b_rank, &b.namespace, &b.name))
    });
    ranked.into_iter().map(|(_, handle)| handle).collect()
}

/// The documented port number, else the documented port name, else the only
/// port there is. A service with several unknown ports is not guessed at.
fn choose_port<'a>(ports: &'a [ServicePort], lookup: &Lookup) -> Option<(usize, &'a ServicePort)> {
    let by_number = lookup
        .ports
        .iter()
        .find_map(|wanted| ports.iter().find(|p| p.port == i32::from(*wanted)));
    let by_name = || {
        lookup
            .port_names
            .iter()
            .find_map(|wanted| ports.iter().find(|p| p.name.as_deref() == Some(wanted)))
    };
    let only = || (ports.len() == 1).then(|| &ports[0]);
    by_number
        .map(|p| (0, p))
        .or_else(|| by_name().map(|p| (1, p)))
        .or_else(|| only().map(|p| (2, p)))
}

/// Why a proxied request gave no usable body.
#[derive(Debug)]
pub enum ProxyError {
    /// 502, 503, 504 or silence: the service exists but nothing answers for
    /// it yet.
    NotReady(String),
    /// Any other HTTP error status.
    Http { code: u16, message: String },
    /// The API server could not be reached or the reply was cut short.
    Transport(String),
}

impl fmt::Display for ProxyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http { code, message } => write!(f, "HTTP {code}: {message}"),
            Self::NotReady(message) | Self::Transport(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ProxyError {}

fn classify(code: u16, body: &str) -> ProxyError {
    let message = error_message(body);
    match code {
        502..=504 => ProxyError::NotReady(format!("HTTP {code}: {message}")),
        _ => ProxyError::Http { code, message },
    }
}

/// The readable part of an error body: Prometheus reports `error`, while
/// Kubernetes, OpenCost and Kubecost report `message`.
fn error_message(body: &str) -> String {
    const LONGEST: usize = 300;
    let json: Option<serde_json::Value> = serde_json::from_str(body).ok();
    let text = json
        .as_ref()
        .and_then(|v| v.get("error").or_else(|| v.get("message")))
        .and_then(|v| v.as_str())
        .unwrap_or(body)
        .trim();
    text.chars().take(LONGEST).collect()
}

/// GET a path from a service with the given query parameters.
pub(crate) async fn get(
    client: &Client,
    handle: &ServiceHandle,
    path: &str,
    params: &[(&str, &str)],
) -> Result<String, ProxyError> {
    let transport = |e: &dyn fmt::Display| ProxyError::Transport(e.to_string());
    let uri = format!("{}?{}", handle.proxy_path(path), encode_query(params));
    let request = http::Request::get(uri)
        .body(Body::empty())
        .map_err(|e| transport(&e))?;
    let response = client.send(request).await.map_err(|e| transport(&e))?;
    let status = response.status();
    let bytes = response
        .into_body()
        .collect_bytes()
        .await
        .map_err(|e| transport(&e))?;
    let body = String::from_utf8_lossy(&bytes);
    if status.is_success() {
        Ok(body.into_owned())
    } else {
        Err(classify(status.as_u16(), &body))
    }
}

/// Fail early if nothing answers for the service.
///
/// The Kubernetes client retries 503 and 504 for minutes before handing them
/// over, which from here looks the same as a slow query. So ask for the front
/// page first: whatever the status, a running server answers that at once.
pub(crate) async fn check_ready(client: &Client, handle: &ServiceHandle) -> Result<(), ProxyError> {
    const LIMIT: Duration = Duration::from_secs(5);
    match tokio::time::timeout(LIMIT, get(client, handle, "/", &[])).await {
        Ok(Ok(_) | Err(ProxyError::Http { .. })) => Ok(()),
        Ok(Err(error)) => Err(error),
        Err(_) => Err(ProxyError::NotReady(format!(
            "no answer within {} seconds",
            LIMIT.as_secs()
        ))),
    }
}

/// Percent-encode everything outside RFC 3986's unreserved set. PromQL is full
/// of characters that servers would otherwise reinterpret, `+` above all.
fn encode_query(params: &[(&str, &str)]) -> String {
    fn encode(out: &mut String, text: &str) {
        for byte in text.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                out.push(char::from(byte));
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    let mut out = String::new();
    for (key, value) in params {
        if !out.is_empty() {
            out.push('&');
        }
        encode(&mut out, key);
        out.push('=');
        encode(&mut out, value);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOKUP: Lookup = Lookup {
        selector: "",
        ports: &[9003],
        port_names: &["http"],
    };

    fn service(name: &str, ports: serde_json::Value) -> Service {
        serde_json::from_value(serde_json::json!({
            "metadata": {"name": name, "namespace": "costs"},
            "spec": {"ports": ports}
        }))
        .unwrap()
    }

    #[test]
    fn query_strings_survive_plus_quotes_and_braces() {
        assert_eq!(
            encode_query(&[("query", r#"a{b="c"} + 1"#), ("step", "60")]),
            "query=a%7Bb%3D%22c%22%7D%20%2B%201&step=60"
        );
        assert_eq!(encode_query(&[("q", "é&=%")]), "q=%C3%A9%26%3D%25");
    }

    #[test]
    fn documented_port_wins_over_other_ports_and_services() {
        let found = rank_services(
            vec![
                service("a-only-port", serde_json::json!([{"port": 80}])),
                service(
                    "b-unknown",
                    serde_json::json!([{"name": "x", "port": 1}, {"name": "y", "port": 2}]),
                ),
                service(
                    "c-named",
                    serde_json::json!([{"name": "ui", "port": 1}, {"name": "http", "port": 2}]),
                ),
                service(
                    "d-documented",
                    serde_json::json!([{"name": "http-ui", "port": 9090}, {"name": "api", "port": 9003}]),
                ),
            ],
            &LOOKUP,
        );
        let summary: Vec<_> = found.iter().map(|h| (h.name.as_str(), h.port)).collect();
        assert_eq!(
            summary,
            [("d-documented", 9003), ("c-named", 2), ("a-only-port", 80)]
        );
    }

    #[test]
    fn proxy_path_marks_tls_services() {
        let ports = serde_json::json!([{"name": "https", "port": 9003}]);
        let handle = &rank_services(vec![service("api", ports)], &LOOKUP)[0];
        assert_eq!(
            handle.proxy_path("/allocation"),
            "/api/v1/namespaces/costs/services/https:api:9003/proxy/allocation"
        );
    }

    #[test]
    fn gateway_errors_mean_not_ready_and_keep_the_reason() {
        for code in [502, 503, 504] {
            assert!(matches!(classify(code, ""), ProxyError::NotReady(_)));
        }
        let denied = classify(403, r#"{"kind":"Status","message":"no access"}"#);
        assert_eq!(denied.to_string(), "HTTP 403: no access");
        let query = classify(400, r#"{"status":"error","error":"parse error"}"#);
        assert_eq!(query.to_string(), "HTTP 400: parse error");
    }
}
