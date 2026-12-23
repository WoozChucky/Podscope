//! Reading measured costs from OpenCost or Kubecost.
//!
//! Both serve the same allocation model:
//! - <https://www.opencost.io/docs/integrations/api/>
//! - <https://www.ibm.com/docs/en/kubecost/self-hosted/2.x?topic=apis-allocation-api>

use std::collections::HashMap;

use anyhow::{anyhow, bail, Context, Result};
use k8s_openapi::jiff::Timestamp;
use kube::Client;
use serde_json::{Map, Value};

use super::{allocation, first_working, step_name, Allocation, Tally, Trend, TrendBucket, Window};
use super::{DAY, HOUR, IDLE};
use crate::service_proxy::{self, Lookup, ProxyError, ServiceHandle};

/// A cost backend that can be installed in a cluster.
pub struct MeasuredProvider {
    /// Its value in the `provider` setting.
    pub id: &'static str,
    pub display_name: &'static str,
    pub description: &'static str,
    lookup: Lookup,
    path: &'static str,
    /// The parameter that adds idle capacity to the result.
    idle_param: &'static str,
    /// Whether results come as one precomputed set per period unless told to
    /// `accumulate`, or are computed on request, at a given `resolution`.
    splits_by_default: bool,
}

// Labels and ports from the official charts:
// https://github.com/opencost/opencost-helm-chart
pub const OPEN_COST: MeasuredProvider = MeasuredProvider {
    id: "opencost",
    display_name: "OpenCost",
    description: "Costs measured by the OpenCost installation in the cluster.",
    lookup: Lookup {
        selector: "app.kubernetes.io/name=opencost",
        ports: &[9003],
        port_names: &["http"],
    },
    path: "/allocation",
    idle_param: "includeIdle",
    splits_by_default: false,
};

// https://github.com/kubecost/kubecost (named `cost-analyzer` up to 2.x)
pub const KUBECOST: MeasuredProvider = MeasuredProvider {
    id: "kubecost",
    display_name: "Kubecost",
    description: "Costs measured by the Kubecost installation in the cluster.",
    lookup: Lookup {
        selector: "app.kubernetes.io/name in (kubecost,cost-analyzer)",
        ports: &[9090],
        port_names: &["tcp-frontend"],
    },
    path: "/model/allocation",
    idle_param: "idle",
    splits_by_default: true,
};

/// The backend with this id in the settings.
pub fn measured_provider(id: &str) -> Option<&'static MeasuredProvider> {
    [&KUBECOST, &OPEN_COST].into_iter().find(|p| p.id == id)
}

/// The provider's service, provided it answers a small query.
pub(super) async fn find(
    client: &Client,
    provider: &'static MeasuredProvider,
) -> Result<Option<ServiceHandle>> {
    let services = service_proxy::find_services(client, &provider.lookup).await?;
    first_working(services, |service| async move {
        query(client, &service, provider, &[("window", "1h")])
            .await
            .map(|_| true)
    })
    .await
}

/// Cost per namespace over the whole window.
pub async fn fetch_allocation(
    client: &Client,
    handle: &ServiceHandle,
    provider: &MeasuredProvider,
    window: &str,
) -> Result<Allocation> {
    let window = Window::parse(window)?;
    let resolution = resolution(window);
    let params = [
        ("window", window.name),
        match provider.splits_by_default {
            true => ("accumulate", "true"),
            false => ("resolution", &resolution),
        },
    ];
    let sets = query(client, handle, provider, &params).await?;
    Ok(to_allocation(window, &sets))
}

/// Cost per namespace for each step of the window.
pub async fn fetch_trend(
    client: &Client,
    handle: &ServiceHandle,
    provider: &MeasuredProvider,
    window: &str,
) -> Result<Trend> {
    let window = Window::parse(window)?;
    let resolution = resolution(window);
    let params = [
        ("window", window.name),
        ("step", step_name(window.step)),
        match provider.splits_by_default {
            true => ("accumulate", "false"),
            false => ("resolution", &resolution),
        },
    ];
    let sets = query(client, handle, provider, &params).await?;
    Ok(to_trend(window, &sets))
}

/// How often OpenCost samples Prometheus. Its default is every minute, which
/// is slow over long windows.
fn resolution(window: Window) -> String {
    format!("{}m", window.resolution / 60)
}

/// One period's allocations, by namespace.
type Set = Map<String, Value>;

async fn query(
    client: &Client,
    handle: &ServiceHandle,
    provider: &MeasuredProvider,
    extra: &[(&str, &str)],
) -> Result<Vec<Set>> {
    let mut params = vec![("aggregate", "namespace"), (provider.idle_param, "true")];
    params.extend_from_slice(extra);
    service_proxy::check_ready(client, handle)
        .await
        .map_err(|e| explain(provider, e))?;
    let mut reply = service_proxy::get(client, handle, provider.path, &params).await;
    if matches!(reply, Err(ProxyError::Http { code: 404, .. })) {
        // Both products also document an on-demand variant, which is all
        // that some versions serve.
        let path = format!("{}/compute", provider.path);
        reply = service_proxy::get(client, handle, &path, &params).await;
    }
    let body = reply.map_err(|e| explain(provider, e))?;
    parse_sets(&body).with_context(|| format!("unexpected reply from {}", provider.display_name))
}

fn explain(provider: &MeasuredProvider, error: ProxyError) -> anyhow::Error {
    let name = provider.display_name;
    match error {
        ProxyError::NotReady(_) => anyhow!(
            "{name} is installed but not ready to answer yet. It may still be starting. ({error})"
        ),
        other => anyhow!("{name} could not be read: {other}"),
    }
}

fn parse_sets(body: &str) -> Result<Vec<Set>> {
    let mut reply: Value = serde_json::from_str(body).context("the reply is not JSON")?;
    if let Some(code) = reply["code"].as_i64().filter(|code| *code != 200) {
        let message = reply["message"].as_str().unwrap_or("no reason given");
        bail!("error {code}: {message}");
    }
    let data = reply
        .get_mut("data")
        .map(Value::take)
        .ok_or_else(|| anyhow!("the reply has no data"))?;
    // Go encodes an empty list or map that was never filled as null.
    let sets = match data {
        Value::Null => Vec::new(),
        Value::Array(sets) => sets,
        _ => bail!("the data is not a list"),
    };
    sets.into_iter()
        .map(|set| match set {
            Value::Null => Ok(Set::new()),
            Value::Object(set) if set.values().all(Value::is_object) => Ok(set),
            _ => bail!("an allocation set is not a map of allocations"),
        })
        .collect()
}

fn number(entry: &Value, field: &str) -> Option<f64> {
    entry[field].as_f64().filter(|v| v.is_finite())
}

/// A cost together with its later correction against the cloud bill.
fn cost(entry: &Value, field: &str) -> f64 {
    let adjustment = format!("{field}Adjustment");
    number(entry, field).unwrap_or(0.0) + number(entry, &adjustment).unwrap_or(0.0)
}

fn namespace(name: &str) -> &str {
    // With several clusters, idle capacity can be listed for each of them.
    if name.ends_with("/__idle__") {
        IDLE
    } else {
        name
    }
}

fn to_allocation(window: Window, sets: &[Set]) -> Allocation {
    let mut tallies: HashMap<String, Tally> = HashMap::new();
    for (name, entry) in sets.iter().flatten() {
        let tally = tallies.entry(namespace(name).to_string()).or_default();
        tally.cpu_cost += cost(entry, "cpuCost");
        tally.ram_cost += cost(entry, "ramCost");
        tally.pv_cost += cost(entry, "pvCost");
        tally.network_cost += cost(entry, "networkCost");
        tally.total_cost += number(entry, "totalCost").unwrap_or(0.0);
        // Efficiency is worked out from the averages because the products
        // report 100% for a namespace that used something but requested
        // nothing. The averages are over the time the entry covers.
        let hours = number(entry, "minutes").unwrap_or(0.0) / 60.0;
        let total = |field| number(entry, field).map(|average| average * hours);
        tally.cpu.add(
            total("cpuCoreRequestAverage").unwrap_or(0.0),
            total("cpuCoreUsageAverage"),
        );
        tally.ram.add(
            total("ramByteRequestAverage").unwrap_or(0.0),
            total("ramByteUsageAverage"),
        );
    }
    allocation(window, tallies)
}

/// The period an allocation set covers, in Unix seconds.
fn period(set: &Set) -> Option<(i64, i64)> {
    let time = |entry: &Value, field: &str| {
        let text = entry["window"][field].as_str()?;
        text.parse::<Timestamp>().ok().map(|t| t.as_second())
    };
    set.values()
        .find_map(|entry| Some((time(entry, "start")?, time(entry, "end")?)))
}

fn to_trend(window: Window, sets: &[Set]) -> Trend {
    // Kubecost may only have daily sets, whatever step was asked for.
    let step = match sets.iter().find_map(period) {
        Some((start, end)) if end - start > HOUR => DAY,
        _ => window.step,
    };
    let mut buckets: Vec<TrendBucket> = sets
        .iter()
        .filter_map(|set| {
            // A set without allocations does not say what period it is for.
            let (start, _) = period(set)?;
            let mut cost_by_namespace = HashMap::new();
            for (name, entry) in set {
                *cost_by_namespace
                    .entry(namespace(name).to_string())
                    .or_insert(0.0) += number(entry, "totalCost").unwrap_or(0.0);
            }
            Some(TrendBucket {
                started_at: start * 1000,
                cost_by_namespace,
            })
        })
        .collect();
    buckets.sort_by_key(|bucket| bucket.started_at);
    Trend {
        window: window.name.to_string(),
        step: step_name(step).to_string(),
        buckets: fill_gaps(buckets, step * 1000),
    }
}

/// Put an empty bucket in place of each missing one, so that a time without
/// allocations shows as such.
fn fill_gaps(buckets: Vec<TrendBucket>, step: i64) -> Vec<TrendBucket> {
    let mut filled: Vec<TrendBucket> = Vec::with_capacity(buckets.len());
    for bucket in buckets {
        while let Some(last) = filled.last() {
            let next = last.started_at + step;
            if bucket.started_at < next + step {
                break;
            }
            filled.push(TrendBucket {
                started_at: next,
                cost_by_namespace: HashMap::new(),
            });
        }
        filled.push(bucket);
    }
    filled
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shortened from OpenCost's published example:
    /// <https://www.opencost.io/allocation-example-output.json>
    const OPEN_COST_REPLY: &str = r#"{"code":200,"status":"success","data":[{
        "kube-system":{"name":"kube-system",
            "window":{"start":"2023-07-12T11:02:46Z","end":"2023-07-19T11:02:46Z"},
            "minutes":10079.22199,"cpuCoreRequestAverage":0.44979,"cpuCoreUsageAverage":0.00938,
            "cpuCost":1.43086,"cpuCostAdjustment":0,"cpuEfficiency":0.02086,
            "networkCost":0,"pvCost":0,"pvs":null,
            "ramByteRequestAverage":146732650.88941,"ramByteUsageAverage":136951343.34801,
            "ramCost":0.09657,"ramEfficiency":0.93334,"totalCost":1.52743,"totalEfficiency":0.07855},
        "prometheus":{"name":"prometheus",
            "window":{"start":"2023-07-12T11:02:46Z","end":"2023-07-19T11:02:46Z"},
            "minutes":10079.22199,"cpuCoreRequestAverage":0,"cpuCoreUsageAverage":0.00794,
            "cpuCost":0.0218,"cpuCostAdjustment":0,"cpuEfficiency":1,
            "networkCost":0,"pvCost":0,"pvs":null,
            "ramByteRequestAverage":0,"ramByteUsageAverage":558345130.5,
            "ramCost":0.11956,"ramEfficiency":1,"totalCost":0.14136,"totalEfficiency":1}
    }]}"#;

    /// Two daily sets in the shape Kubecost documents, with idle capacity.
    const KUBECOST_REPLY: &str = r#"{"code":200,"data":[
        {"__idle__":{"name":"__idle__","window":{"start":"2024-01-01T00:00:00Z","end":"2024-01-02T00:00:00Z"},
            "minutes":1440,"cpuCost":2.0,"ramCost":1.0,"totalCost":3.0,"cpuEfficiency":0},
         "shop":{"name":"shop","window":{"start":"2024-01-01T00:00:00Z","end":"2024-01-02T00:00:00Z"},
            "minutes":1440,"cpuCoreRequestAverage":2,"cpuCoreUsageAverage":1,"cpuCost":4.0,
            "cpuCostAdjustment":-0.5,"ramCost":1.0,"pvCost":0.25,"networkCost":0.25,"totalCost":5.0}},
        {"shop":{"name":"shop","window":{"start":"2024-01-02T00:00:00Z","end":"2024-01-03T00:00:00Z"},
            "minutes":720,"cpuCoreRequestAverage":2,"cpuCoreUsageAverage":2,"cpuCost":2.0,
            "ramCost":null,"totalCost":2.0}}]}"#;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-4
    }

    fn window(name: &str) -> Window {
        Window::parse(name).unwrap()
    }

    #[test]
    fn opencost_example_is_read() {
        let result = to_allocation(window("7d"), &parse_sets(OPEN_COST_REPLY).unwrap());
        assert_eq!(
            (result.window.as_str(), result.currency.as_str()),
            ("7d", "USD")
        );
        assert!(close(result.total_cost, 1.66879));
        let [system, prometheus] = &result.namespaces[..] else {
            panic!("expected two namespaces");
        };
        assert_eq!(system.namespace, "kube-system");
        assert!(close(system.cpu_efficiency.unwrap(), 0.02086));
        assert!(close(system.ram_efficiency.unwrap(), 0.93334));
        assert!(close(system.efficiency.unwrap(), 0.07855));
        // The backend says 100% here, but nothing was requested.
        assert_eq!(prometheus.cpu_efficiency, None);
        assert_eq!(prometheus.efficiency, None);
        // Cluster-wide, that namespace's usage still counts.
        let cluster = result.efficiency.unwrap();
        assert!(close(cluster.cpu.unwrap(), (0.00938 + 0.00794) / 0.44979));
    }

    #[test]
    fn kubecost_sets_are_added_up_with_idle_and_adjustments() {
        let sets = parse_sets(KUBECOST_REPLY).unwrap();
        let result = to_allocation(window("7d"), &sets);
        assert!(close(result.total_cost, 10.0));
        let [shop, idle] = &result.namespaces[..] else {
            panic!("expected one namespace and idle");
        };
        assert!(close(shop.cpu_cost, 5.5) && close(shop.ram_cost, 1.0));
        assert!(close(shop.pv_cost, 0.25) && close(shop.network_cost, 0.25));
        // 24 hours at 1 of 2 cores, then 12 hours at 2 of 2.
        assert!(close(shop.cpu_efficiency.unwrap(), 48.0 / 72.0));
        assert_eq!(shop.ram_efficiency, None);
        assert!(idle.is_idle && idle.efficiency.is_none());

        let trend = to_trend(window("7d"), &sets);
        assert_eq!(trend.step, "1d");
        assert_eq!(trend.buckets[0].started_at, 1_704_067_200_000);
        assert_eq!(trend.buckets[0].cost_by_namespace[IDLE], 3.0);
        assert_eq!(trend.buckets[1].cost_by_namespace["shop"], 2.0);
    }

    #[test]
    fn trend_orders_sets_and_shows_missing_ones() {
        let set = |start: &str, end: &str| {
            format!(
                r#"{{"a":{{"window":{{"start":"2024-01-01T{start}:00:00Z","end":"2024-01-01T{end}:00:00Z"}},"totalCost":1}}}}"#
            )
        };
        let body = format!(
            r#"{{"code":200,"data":[{},null,{{}},{}]}}"#,
            set("04", "05"),
            set("01", "02")
        );
        let trend = to_trend(window("24h"), &parse_sets(&body).unwrap());
        assert_eq!(trend.step, "1h");
        let costs: Vec<_> = trend
            .buckets
            .iter()
            .map(|b| ((b.started_at / 3_600_000) % 24, b.cost_by_namespace.len()))
            .collect();
        assert_eq!(costs, [(1, 1), (2, 0), (3, 0), (4, 1)]);
        assert!(to_trend(window("24h"), &[]).buckets.is_empty());
    }

    #[test]
    fn missing_numbers_are_no_cost_and_unknown_efficiency() {
        let sets = parse_sets(
            r#"{"code":200,"data":[{"a":{"minutes":60,"cpuCost":null,"cpuCoreRequestAverage":1}}]}"#,
        )
        .unwrap();
        let result = to_allocation(window("24h"), &sets);
        assert_eq!(result.total_cost, 0.0);
        assert_eq!(result.namespaces[0].cpu_cost, 0.0);
        assert_eq!(result.namespaces[0].cpu_efficiency, None);
        assert_eq!(result.efficiency, None);
    }

    #[test]
    fn malformed_replies_are_errors() {
        for body in [
            "<html></html>",
            "{}",
            r#"{"code":200,"data":"soon"}"#,
            r#"{"code":200,"data":[1]}"#,
            r#"{"code":200,"data":[{"a":1}]}"#,
        ] {
            assert!(parse_sets(body).is_err(), "accepted {body}");
        }
        let error = parse_sets(r#"{"code":500,"message":"no data yet"}"#).unwrap_err();
        assert!(error.to_string().contains("no data yet"));
        assert!(parse_sets(r#"{"code":200,"data":null}"#)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_backend_that_is_starting_gets_its_own_message() {
        let failed = |error| explain(&OPEN_COST, error).to_string();
        let reason = "HTTP 503: no endpoints".to_string();
        assert!(failed(ProxyError::NotReady(reason)).contains("not ready"));
        let message = "denied".to_string();
        let denied = failed(ProxyError::Http { code: 403, message });
        assert!(denied.contains("denied") && !denied.contains("not ready"));
    }
}
