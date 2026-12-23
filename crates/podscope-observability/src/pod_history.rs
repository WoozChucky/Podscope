//! Read-only Prometheus pod CPU and memory history.

use crate::prometheus::{self, Series};

const WINDOW: i64 = 3600;
const STEP: i64 = 60;

#[derive(Clone, Default)]
pub struct History {
    pub start: i64,
    pub end: i64,
    pub source: String,
    pub cpu: Vec<(f64, f64)>,
    pub memory: Vec<(f64, f64)>,
    pub note: Option<String>,
}

/// Encode a PromQL string literal, including control characters.
fn promql_string(value: &str) -> String {
    let mut result = String::new();
    for c in value.chars() {
        match c {
            '\\' => result.push_str("\\\\"),
            '"' => result.push_str("\\\""),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            c if c.is_control() => result.push_str(&format!("\\u{:04x}", c as u32)),
            c => result.push(c),
        }
    }
    result
}

fn pod_queries(namespace: &str, pod: &str) -> (String, String) {
    let labels = format!(
        "namespace=\"{}\",pod=\"{}\",container!=\"\",container!=\"POD\",image!=\"\"",
        promql_string(namespace),
        promql_string(pod)
    );
    // Collapse duplicate scrape targets per container before summing.
    (
        format!(
            "sum(max by (container) (rate(container_cpu_usage_seconds_total{{{labels}}}[5m])))"
        ),
        format!("sum(max by (container) (container_memory_working_set_bytes{{{labels}}}))"),
    )
}

fn single_series(series: Vec<Series>) -> Result<Vec<(f64, f64)>, String> {
    if series.len() > 1 {
        return Err("The query returned multiple totals.".to_string());
    }
    Ok(series
        .into_iter()
        .next()
        .map(|series| {
            series
                .values
                .into_iter()
                .filter(|(ts, value)| ts.is_finite() && value.is_finite() && *value >= 0.0)
                .collect()
        })
        .unwrap_or_default())
}

pub async fn fetch_history(
    client: &kube::Client,
    namespace: &str,
    pod: &str,
) -> Result<History, String> {
    let handle = prometheus::find_service(client)
        .await
        .map_err(|e| format!("{e:#}"))?
        .ok_or_else(|| "No Prometheus service was discovered.".to_string())?;
    let source = format!("{}/{}:{}", handle.namespace, handle.name, handle.port);
    let end = prometheus::unix_now();
    let start = end - WINDOW;
    let (cpu_query, memory_query) = pod_queries(namespace, pod);
    let (cpu, memory) = tokio::join!(
        prometheus::query_range(client, &handle, &cpu_query, start, end, STEP),
        prometheus::query_range(client, &handle, &memory_query, start, end, STEP),
    );
    let mut notes = Vec::new();
    let cpu = match cpu
        .map_err(|e| format!("CPU history: {e:#}"))
        .and_then(single_series)
    {
        Ok(data) => data,
        Err(e) => {
            notes.push(e);
            Vec::new()
        }
    };
    let memory = match memory
        .map_err(|e| format!("Memory history: {e:#}"))
        .and_then(single_series)
    {
        Ok(data) => data,
        Err(e) => {
            notes.push(e);
            Vec::new()
        }
    };
    if cpu.is_empty() {
        notes.push("No CPU history reported for this pod.".to_string());
    }
    if memory.is_empty() {
        notes.push("No memory history reported for this pod.".to_string());
    }
    Ok(History {
        start,
        end,
        source,
        cpu,
        memory,
        note: (!notes.is_empty()).then(|| notes.join(" ")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pod_query_escapes_literals_and_deduplicates_targets() {
        let (cpu, memory) = pod_queries("ns\"},up=1", "pod\\name\n");
        assert!(cpu.contains("namespace=\"ns\\\"},up=1\""));
        assert!(cpu.contains("pod=\"pod\\\\name\\n\""));
        assert!(cpu.contains("max by (container)"));
        assert!(memory.contains("container_memory_working_set_bytes"));
    }

    #[test]
    fn missing_invalid_or_ambiguous_series_are_not_invented() {
        assert!(single_series(vec![]).unwrap().is_empty());
        let series = Series {
            metric: Default::default(),
            values: vec![(1.0, 3.0), (2.0, f64::NAN), (3.0, -1.0)],
        };
        assert_eq!(
            single_series(vec![series.clone()]).unwrap(),
            vec![(1.0, 3.0)]
        );
        assert!(single_series(vec![series.clone(), series]).is_err());
    }
}
