//! Read-only Prometheus node CPU and memory history.

use std::net::{IpAddr, SocketAddr};

use serde_json::Value;

use crate::prometheus::{self, Series};

const HISTORY_SECONDS: i64 = 3600;
const STEP_SECONDS: i64 = 60;
const CPU_QUERY: &str = "sum by (instance) (rate(node_cpu_seconds_total{mode!=\"idle\"}[5m]))";
const MEMORY_QUERY: &str =
    "sum by (instance) (node_memory_MemTotal_bytes - node_memory_MemAvailable_bytes)";

#[derive(Clone, Default)]
pub struct History {
    pub start: i64,
    pub end: i64,
    pub cpu: Vec<(f64, f64)>,
    pub memory: Vec<(f64, f64)>,
    pub note: Option<String>,
}

pub fn node_addresses(object: &Value) -> Vec<IpAddr> {
    object
        .pointer("/status/addresses")
        .and_then(Value::as_array)
        .map(|addresses| {
            addresses
                .iter()
                .filter_map(|entry| match entry.get("type").and_then(Value::as_str) {
                    Some("InternalIP" | "ExternalIP") => {
                        entry.get("address")?.as_str()?.parse().ok()
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn instance_ip(instance: &str) -> Option<IpAddr> {
    instance
        .parse::<SocketAddr>()
        .ok()
        .map(|addr| addr.ip())
        .or_else(|| instance.parse().ok())
}

/// Avoid silently attributing another host's samples to a node. Multiple
/// matching exporters are ambiguous rather than summed together.
fn series_for_node(series: Vec<Series>, addresses: &[IpAddr]) -> Result<Vec<(f64, f64)>, String> {
    let mut matched = series.into_iter().filter(|s| {
        s.metric
            .get("instance")
            .and_then(|v| instance_ip(v))
            .is_some_and(|ip| addresses.contains(&ip))
    });
    let Some(series) = matched.next() else {
        return Ok(Vec::new());
    };
    if matched.next().is_some() {
        return Err(
            "Multiple node-exporter instances match this node; history is ambiguous.".to_string(),
        );
    }
    Ok(series
        .values
        .into_iter()
        .filter(|(ts, value)| ts.is_finite() && value.is_finite() && *value >= 0.0)
        .collect())
}

pub async fn fetch_history(client: &kube::Client, addresses: &[IpAddr]) -> Result<History, String> {
    if addresses.is_empty() {
        return Err(
            "This node has no IP address to match against node-exporter instances.".to_string(),
        );
    }
    let handle = prometheus::find_service(client)
        .await
        .map_err(|e| format!("{e:#}"))?
        .ok_or_else(|| "No Prometheus service was discovered.".to_string())?;
    let end = prometheus::unix_now();
    let start = end - HISTORY_SECONDS;
    let (cpu, memory) = tokio::join!(
        prometheus::query_range(client, &handle, CPU_QUERY, start, end, STEP_SECONDS),
        prometheus::query_range(client, &handle, MEMORY_QUERY, start, end, STEP_SECONDS),
    );
    let cpu = cpu
        .map_err(|e| format!("CPU history: {e:#}"))
        .and_then(|series| series_for_node(series, addresses));
    let memory = memory
        .map_err(|e| format!("Memory history: {e:#}"))
        .and_then(|series| series_for_node(series, addresses));
    let mut notes = Vec::new();
    let cpu = match cpu {
        Ok(values) => values,
        Err(e) => {
            notes.push(e);
            Vec::new()
        }
    };
    let memory = match memory {
        Ok(values) => values,
        Err(e) => {
            notes.push(e);
            Vec::new()
        }
    };
    if cpu.is_empty() {
        notes.push("No CPU history matched this node.".to_string());
    }
    if memory.is_empty() {
        notes.push("No memory history matched this node.".to_string());
    }
    Ok(History {
        start,
        end,
        cpu,
        memory,
        note: (!notes.is_empty()).then(|| notes.join(" ")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(instance: &str, values: Vec<(f64, f64)>) -> Series {
        Series {
            metric: [("instance".to_string(), instance.to_string())]
                .into_iter()
                .collect(),
            values,
        }
    }

    #[test]
    fn node_addresses_include_only_valid_internal_and_external_ips() {
        let node = serde_json::json!({"status": {"addresses": [
            {"type": "InternalIP", "address": "10.0.0.1"},
            {"type": "ExternalIP", "address": "2001:db8::1"},
            {"type": "Hostname", "address": "10.0.0.2"},
            {"type": "InternalIP", "address": "not-an-ip"}
        ]}});
        assert_eq!(
            node_addresses(&node),
            vec![
                "10.0.0.1".parse::<IpAddr>().unwrap(),
                "2001:db8::1".parse().unwrap()
            ]
        );
        assert!(node_addresses(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn matches_node_ip_not_similar_or_unrelated_hosts() {
        let ip = "10.10.1.15".parse().unwrap();
        let found = series_for_node(
            vec![
                series("10.10.1.150:9100", vec![(1.0, 9.0)]),
                series("10.10.1.15:9100", vec![(1.0, 2.0), (2.0, f64::NAN)]),
            ],
            &[ip],
        )
        .unwrap();
        assert_eq!(found, vec![(1.0, 2.0)]);
        assert!(series_for_node(
            vec![
                series("10.10.1.15:9100", vec![]),
                series("10.10.1.15:9200", vec![])
            ],
            &[ip]
        )
        .is_err());
        assert_eq!(instance_ip("[::1]:9100"), Some("::1".parse().unwrap()));
    }
}
