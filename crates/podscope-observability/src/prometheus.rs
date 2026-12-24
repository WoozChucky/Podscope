//! Finding Prometheus in the cluster and running range queries against it.
//!
//! API: <https://prometheus.io/docs/prometheus/latest/querying/api/#range-queries>

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;

use crate::service_proxy::{self, Lookup, ServiceHandle};

/// Labels and ports from the Prometheus Operator and the community Helm
/// charts, in order of preference.
const LOOKUPS: [Lookup; 4] = [
    // The governing service the operator creates for every Prometheus.
    Lookup {
        selector: "operated-prometheus=true",
        ports: &[9090],
        port_names: &["web", "http-web"],
    },
    // kube-prometheus-stack's own service, in case the operator was told to
    // use a different governing service.
    Lookup {
        selector: "app=kube-prometheus-stack-prometheus",
        ports: &[9090],
        port_names: &["web", "http-web"],
    },
    // prometheus-community/prometheus: current labels, then those of older
    // chart versions such as 19.0.
    Lookup {
        selector: "app.kubernetes.io/name=prometheus,app.kubernetes.io/component=server",
        ports: &[80, 9090],
        port_names: &["http"],
    },
    Lookup {
        selector: "app=prometheus,component=server",
        ports: &[80, 9090],
        port_names: &["http"],
    },
];

/// The cluster has no Prometheus that could be found.
pub const NOT_FOUND: &str = "this cluster has no Prometheus";

/// One time series of a range query.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Series {
    pub metric: HashMap<String, String>,
    /// (Unix seconds, value) pairs. A missing value is `NaN`.
    pub values: Vec<(f64, f64)>,
}

/// The current time in Unix seconds.
pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Every Prometheus service in the cluster, most specific match first.
pub async fn find_services(client: &kube::Client) -> Result<Vec<ServiceHandle>> {
    let searches = LOOKUPS
        .iter()
        .map(|lookup| service_proxy::find_services(client, lookup));
    let mut found = Vec::new();
    for handle in futures::future::try_join_all(searches).await?.concat() {
        if !found.contains(&handle) {
            found.push(handle);
        }
    }
    Ok(found)
}

/// The preferred Prometheus service, if the cluster has one.
pub async fn find_service(client: &kube::Client) -> Result<Option<ServiceHandle>> {
    Ok(find_services(client).await?.into_iter().next())
}

/// Evaluate a PromQL expression every `step` seconds from `start` to `end`
/// (Unix seconds, both inclusive).
pub async fn query_range(
    client: &kube::Client,
    handle: &ServiceHandle,
    query: &str,
    start: i64,
    end: i64,
    step: i64,
) -> Result<Vec<Series>> {
    let body = service_proxy::get(
        client,
        handle,
        "/api/v1/query_range",
        &[
            ("query", query),
            ("start", &start.to_string()),
            ("end", &end.to_string()),
            ("step", &step.to_string()),
        ],
    )
    .await
    .with_context(|| {
        format!(
            "querying Prometheus at {}/{}:{}",
            handle.namespace, handle.name, handle.port
        )
    })?;
    parse_matrix(&body)
}

fn parse_matrix(body: &str) -> Result<Vec<Series>> {
    let reply: Value = serde_json::from_str(body).context("Prometheus did not return JSON")?;
    if reply["status"] != "success" {
        let reason = reply["error"].as_str().unwrap_or("no reason given");
        bail!("Prometheus rejected the query: {reason}");
    }
    if reply["data"]["resultType"] != "matrix" {
        bail!("Prometheus did not return a range result");
    }
    reply["data"]["result"]
        .as_array()
        .ok_or_else(|| anyhow!("Prometheus returned no result list"))?
        .iter()
        .map(parse_series)
        .collect()
}

fn parse_series(entry: &Value) -> Result<Series> {
    let metric = entry["metric"]
        .as_object()
        .ok_or_else(|| anyhow!("Prometheus returned a series without labels"))?
        .iter()
        .map(|(name, value)| (name.clone(), value.as_str().unwrap_or_default().to_string()))
        .collect();
    let values = entry["values"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|sample| {
            let at = sample[0]
                .as_f64()
                .ok_or_else(|| anyhow!("Prometheus returned a sample without a time"))?;
            // Values are strings so that NaN and the infinities can be sent.
            let value = sample[1]
                .as_str()
                .and_then(|text| text.parse::<f64>().ok())
                .filter(|value| value.is_finite())
                .unwrap_or(f64::NAN);
            Ok((at, value))
        })
        .collect::<Result<_>>()?;
    Ok(Series { metric, values })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_results_keep_labels_and_mark_missing_samples() {
        let series = parse_matrix(
            r#"{"status":"success","data":{"resultType":"matrix","result":[
                {"metric":{"__name__":"up","job":"node"},
                 "values":[[1435781430.781,"1"],[1435781445,"NaN"],[1435781460,"+Inf"]]},
                {"metric":{},"values":[]}]}}"#,
        )
        .unwrap();
        assert_eq!(series[0].metric["job"], "node");
        assert_eq!(series[0].values[0], (1435781430.781, 1.0));
        assert_eq!(series[0].values[1].0, 1435781445.0);
        assert!(series[0].values[1].1.is_nan() && series[0].values[2].1.is_nan());
        assert_eq!(series[1], Series::default());
    }

    #[test]
    fn failed_or_unexpected_replies_are_errors() {
        let error = parse_matrix(r#"{"status":"error","errorType":"bad_data","error":"oops"}"#);
        assert!(error.unwrap_err().to_string().contains("oops"));
        assert!(
            parse_matrix(r#"{"status":"success","data":{"resultType":"vector","result":[]}}"#)
                .is_err()
        );
        assert!(parse_matrix("<html>login</html>").is_err());
    }
}
