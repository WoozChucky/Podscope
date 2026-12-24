//! metrics.k8s.io integration: current CPU/memory usage per node and pod,
//! with small quantity parsers for the API's resource strings.
//!
//! k8s-openapi does not model metrics.k8s.io, so objects are read as
//! [`DynamicObject`] and the `usage` map picked out manually.

use anyhow::Result;
use kube::api::DynamicObject;
use kube::core::GroupVersionKind;
use kube::discovery::ApiResource;
use kube::{Api, Client};

/// The cluster does not have the metrics API.
pub const NOT_INSTALLED: &str = "this cluster has no metrics-server";
/// The user has no permission for the metrics API.
pub const NOT_ALLOWED: &str = "your user may not read metrics in this cluster";

/// One usage sample: CPU in cores, memory in bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Usage {
    pub cpu_cores: f64,
    pub mem_bytes: f64,
}

/// Node usage plus the sample timestamp and measurement window supplied by metrics-server.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeSample {
    pub usage: Usage,
    pub timestamp: Option<String>,
    pub window: Option<String>,
}

/// A pod row: identity plus current usage.
#[derive(Clone, Debug)]
pub struct PodMetric {
    pub namespace: String,
    pub name: String,
    pub usage: Usage,
}

fn api_res(kind: &str) -> Result<ApiResource> {
    let gvk = GroupVersionKind::gvk("metrics.k8s.io", "v1beta1", kind);
    Ok(ApiResource::from_gvk(&gvk))
}

async fn fetch_all(client: &Client, kind: &str) -> Result<Vec<DynamicObject>> {
    let res = api_res(kind)?;
    let api: Api<DynamicObject> = Api::all_with(client.clone(), &res);
    let list = api.list(&Default::default()).await;
    Ok(list.map_err(|error| read_error(kind, error))?.items)
}

fn read_error(kind: &str, error: kube::Error) -> anyhow::Error {
    match &error {
        kube::Error::Api(status) if status.code == 404 => anyhow::anyhow!(NOT_INSTALLED),
        kube::Error::Api(status) if status.code == 403 => anyhow::anyhow!(NOT_ALLOWED),
        _ => anyhow::Error::new(error).context(format!("fetching {kind}")),
    }
}

/// The metrics of one object, or `None` if there is no sample of it.
fn found(
    kind: &str,
    result: std::result::Result<DynamicObject, kube::Error>,
) -> Result<Option<DynamicObject>> {
    match result {
        Ok(object) => Ok(Some(object)),
        // Without the metrics API the answer is also 404, but not with this reason.
        Err(kube::Error::Api(status)) if status.code == 404 && status.reason == "NotFound" => {
            Ok(None)
        }
        Err(error) => Err(read_error(kind, error)),
    }
}

/// The top-level `usage` map of a NodeMetrics object as (cpu, mem).
fn usage_of(obj: &DynamicObject) -> Option<Usage> {
    parse_usage(obj.data.get("usage")?)
}

/// A PodMetrics object's usage: the sum over its containers, since each
/// container reports its own `usage` map.
fn pod_usage_of(obj: &DynamicObject) -> Option<Usage> {
    let containers = obj.data.get("containers")?.as_array()?;
    let mut total = Usage {
        cpu_cores: 0.0,
        mem_bytes: 0.0,
    };
    if containers.is_empty() {
        return None;
    }
    for container in containers {
        // Never present a partial total as though every container was counted.
        let usage = parse_usage(container.get("usage")?)?;
        total.cpu_cores += usage.cpu_cores;
        total.mem_bytes += usage.mem_bytes;
    }
    Some(total)
}

fn parse_usage(v: &serde_json::Value) -> Option<Usage> {
    Some(Usage {
        cpu_cores: parse_cpu(v.get("cpu")?.as_str()?)?,
        mem_bytes: parse_bytes(v.get("memory")?.as_str()?)?,
    })
}

/// Current usage for every node, keyed by node name.
pub async fn fetch_nodes(client: &Client) -> Result<Vec<(String, Usage)>> {
    Ok(fetch_all(client, "NodeMetrics")
        .await?
        .iter()
        .filter_map(|obj| {
            let name = obj.metadata.name.clone()?;
            Some((name, usage_of(obj)?))
        })
        .collect())
}

/// Current usage for one node, or None when metrics-server has no sample yet.
pub async fn fetch_node(client: &Client, name: &str) -> Result<Option<NodeSample>> {
    let res = api_res("NodeMetrics")?;
    let api: Api<DynamicObject> = Api::all_with(client.clone(), &res);
    Ok(found("NodeMetrics", api.get(name).await)?
        .as_ref()
        .and_then(|object| {
            Some(NodeSample {
                usage: usage_of(object)?,
                timestamp: object
                    .data
                    .get("timestamp")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                window: object
                    .data
                    .get("window")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
            })
        }))
}

/// Current usage for one pod, or None when metrics-server has no sample yet.
pub async fn fetch_pod(client: &Client, namespace: &str, name: &str) -> Result<Option<Usage>> {
    let res = api_res("PodMetrics")?;
    let api: Api<DynamicObject> = Api::namespaced_with(client.clone(), namespace, &res);
    Ok(found("PodMetrics", api.get(name).await)?
        .as_ref()
        .and_then(pod_usage_of))
}

/// Current usage for every pod, across all namespaces.
pub async fn fetch_pods(client: &Client) -> Result<Vec<PodMetric>> {
    Ok(fetch_all(client, "PodMetrics")
        .await?
        .iter()
        .filter_map(|obj| {
            let md = &obj.metadata;
            Some(PodMetric {
                namespace: md.namespace.clone().unwrap_or_default(),
                name: md.name.clone()?,
                usage: pod_usage_of(obj)?,
            })
        })
        .collect())
}

/// CPU quantity: "161m" -> 0.161 cores, "124096467n" -> 0.124 cores,
/// "2" -> 2 cores. (metrics-server reports nanocores, kubelet millicores.)
pub fn parse_cpu(s: &str) -> Option<f64> {
    let (num, scale) = if let Some(n) = s.strip_suffix('n') {
        (n, 1e-9)
    } else if let Some(n) = s.strip_suffix('u').or_else(|| s.strip_suffix('µ')) {
        (n, 1e-6)
    } else if let Some(n) = s.strip_suffix('m') {
        (n, 1e-3)
    } else {
        (s, 1.0)
    };
    num.trim()
        .parse::<f64>()
        .ok()
        .map(|v| v * scale)
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Byte quantity: binary suffixes (Ki, Mi, …) first, then decimal (k, M, …),
/// then a plain byte count.
pub fn parse_bytes(s: &str) -> Option<f64> {
    const BINARY: [(&str, f64); 6] = [
        ("Ki", 1024.0),
        ("Mi", 1024.0 * 1024.0),
        ("Gi", 1024.0 * 1024.0 * 1024.0),
        ("Ti", 1024.0f64 * 1024.0 * 1024.0 * 1024.0),
        ("Pi", 1024.0f64 * 1024.0 * 1024.0 * 1024.0 * 1024.0),
        ("Ei", 1024.0f64 * 1024.0 * 1024.0 * 1024.0 * 1024.0 * 1024.0),
    ];
    const DECIMAL: [(&str, f64); 6] = [
        ("k", 1e3),
        ("M", 1e6),
        ("G", 1e9),
        ("T", 1e12),
        ("P", 1e15),
        ("E", 1e18),
    ];
    for (suffix, mult) in BINARY {
        if let Some(n) = s.strip_suffix(suffix) {
            return n
                .trim()
                .parse::<f64>()
                .ok()
                .map(|v| v * mult)
                .filter(|v| v.is_finite() && *v >= 0.0);
        }
    }
    for (suffix, mult) in DECIMAL {
        if let Some(n) = s.strip_suffix(suffix) {
            return n
                .trim()
                .parse::<f64>()
                .ok()
                .map(|v| v * mult)
                .filter(|v| v.is_finite() && *v >= 0.0);
        }
    }
    s.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Human formats: CPU as milli-cores ("161m", "2.5"), memory in Mi.
pub fn fmt_cpu(cores: f64) -> String {
    let milli = cores * 1000.0;
    if milli >= 1000.0 {
        format!("{:.2}", cores)
    } else if milli >= 10.0 {
        format!("{milli:.0}m")
    } else {
        format!("{milli:.1}m")
    }
}

pub fn fmt_mem(bytes: f64) -> String {
    let mi = bytes / (1024.0 * 1024.0);
    if mi >= 1024.0 {
        format!("{:.2}Gi", mi / 1024.0)
    } else if mi >= 10.0 {
        format!("{mi:.0}Mi")
    } else {
        format!("{mi:.1}Mi")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pod_totals_are_not_partially_counted() {
        let mut object = DynamicObject::new("pod", &api_res("PodMetrics").unwrap());
        object.data = serde_json::json!({"containers": [
            {"usage": {"cpu": "100m", "memory": "64Mi"}},
            {"usage": {"cpu": "200m", "memory": "128Mi"}}
        ]});
        let usage = pod_usage_of(&object).unwrap();
        assert!((usage.cpu_cores - 0.3).abs() < 1e-10);
        assert_eq!(usage.mem_bytes, 192.0 * 1024.0 * 1024.0);
        object.data["containers"][1]["usage"]["memory"] = serde_json::json!("bad");
        assert!(pod_usage_of(&object).is_none());
        object.data = serde_json::json!({"containers": []});
        assert!(pod_usage_of(&object).is_none());
    }

    #[test]
    fn reject_invalid_or_negative_usage_values() {
        assert_eq!(parse_cpu("NaN"), None);
        assert_eq!(parse_cpu("-1m"), None);
        assert_eq!(parse_bytes("inf"), None);
        assert_eq!(parse_bytes("-1Mi"), None);
        assert_eq!(parse_cpu("250m"), Some(0.25));
        assert_eq!(parse_bytes("1Gi"), Some(1024.0 * 1024.0 * 1024.0));
    }
}
