//! Cost briefing text returned by the read-only cost tool.

use crate::cost::Allocation;

/// Which cost source produced the figures.
pub struct BriefingSource {
    /// "Kubecost", "OpenCost" or "Estimate".
    pub display_name: String,
    /// True for measured backends, false for the Prometheus estimate.
    pub measured: bool,
}

/// AI-tool window labels.
fn window_label(window: &str) -> &'static str {
    match window {
        "24h" => "24 hours",
        "7d" => "7 days",
        _ => "30 days",
    }
}

/// US dollars with thousands separators; four fraction digits while 0 < cost
/// < 0.01, two otherwise.
fn fmt_money(v: f64) -> String {
    let frac = if v > 0.0 && v < 0.01 { 4 } else { 2 };
    let s = format!("{:.*}", frac, v.abs());
    let (int, dec) = s.split_once('.').unwrap_or((s.as_str(), ""));
    let bytes = int.as_bytes();
    let mut grouped = String::with_capacity(bytes.len() + bytes.len() / 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(*b as char);
    }
    let sign = if v < 0.0 { "-" } else { "" };
    format!("{sign}${grouped}.{dec}")
}

/// An em dash when absent, else a one-decimal-place percentage.
fn fmt_eff(v: Option<f64>) -> String {
    match v {
        None => "—".to_string(),
        Some(x) => format!("{:.1}%", x * 100.0),
    }
}

const GUIDANCE: &str = r#"## Using these figures

- Treat the numbers above as the source for cost. Do not derive prices of your own.
- Summarize first: total spend, the idle share, and the namespaces that account for most of it.
- Then look for savings, largest first. Common ones are unused node capacity, requests well above real use, and replicas or volumes nobody needs.
- Averages hide spikes. Before suggesting a lower request, inspect the workload's spec and its current usage, and say if you could not see peak usage.
- For each suggestion give the change, a rough monthly saving based on the figures above, and the main risk.
- Usage above 100% of requests is a stability problem, not a saving.
- Label estimates as estimates, and list any data you were missing.
- These are suggestions for the user to apply. Nothing here changes the cluster."#;

const BRIEFING_TOP: usize = 25;

/// Build the cost briefing Markdown handed to an AI tool.
pub fn cost_briefing(a: &Allocation, source: &BriefingSource) -> String {
    let money = fmt_money;
    let idle = a.namespaces.iter().find(|n| n.is_idle);
    let mut ranked: Vec<_> = a.namespaces.iter().filter(|n| !n.is_idle).collect();
    ranked.sort_by(|x, y| y.total_cost.total_cmp(&x.total_cost));
    let shown: Vec<_> = ranked.iter().take(BRIEFING_TOP).collect();

    let source_line = if source.measured {
        format!(
            "Source: {}, measured over the last {}. Currency: {}.",
            source.display_name,
            window_label(&a.window),
            a.currency
        )
    } else {
        format!(
            "Source: Podscope estimate over the last {}. Currency: {} ({}). {}",
            window_label(&a.window),
            a.currency,
            crate::cost::estimate::QUALIFIER,
            crate::cost::estimate::EXPLANATION
        )
    };

    let idle_line = match (idle, a.total_cost > 0.0) {
        (Some(ns), true) => format!(
            "{} ({}% of the total)",
            money(ns.total_cost),
            (ns.total_cost / a.total_cost * 100.0).round() as i64
        ),
        (Some(ns), false) => money(ns.total_cost),
        (None, _) => "not reported".to_string(),
    };

    let cluster_eff = match &a.efficiency {
        Some(e) => format!("CPU {}, memory {}", fmt_eff(e.cpu), fmt_eff(e.ram)),
        None => "CPU —, memory —".to_string(),
    };

    let ns_title = if shown.len() < ranked.len() {
        format!(
            "## Namespaces by cost (top {} of {})",
            shown.len(),
            ranked.len()
        )
    } else {
        "## Namespaces by cost".to_string()
    };

    let mut table = vec![
        ns_title,
        String::new(),
        "| Namespace | Total | CPU | Memory | Storage | Network | CPU used/requested | Memory used/requested |".to_string(),
        "|---|---|---|---|---|---|---|---|".to_string(),
    ];
    for n in shown {
        table.push(format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |",
            n.namespace,
            money(n.total_cost),
            money(n.cpu_cost),
            money(n.ram_cost),
            money(n.pv_cost),
            money(n.network_cost),
            fmt_eff(n.cpu_efficiency),
            fmt_eff(n.ram_efficiency),
        ));
    }

    let mut sections = vec![
        format!(
            "# Cluster cost report\n\n{source_line}\n\n- Total: {}\n- Idle (capacity no workload requested): {}\n- Average usage as a share of requests: {cluster_eff}",
            money(a.total_cost),
            idle_line,
        ),
        table.join("\n"),
        GUIDANCE.to_string(),
    ];
    sections.retain(|s| !s.is_empty());
    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cost::{ClusterEfficiency, NamespaceCost};

    fn namespace(name: &str, total: f64, idle: bool) -> NamespaceCost {
        NamespaceCost {
            namespace: name.to_string(),
            cpu_cost: total,
            ram_cost: 0.0,
            pv_cost: 0.0,
            network_cost: 0.0,
            total_cost: total,
            efficiency: None,
            cpu_efficiency: Some(0.5),
            ram_efficiency: None,
            is_idle: idle,
        }
    }

    #[test]
    fn measured_briefing_preserves_format_ranking_and_idle() {
        let allocation = Allocation {
            window: "7d".into(),
            currency: "USD".into(),
            total_cost: 1200.0,
            namespaces: vec![
                namespace("small", 0.005, false),
                namespace("idle", 300.0, true),
                namespace("large", 900.0, false),
            ],
            efficiency: Some(ClusterEfficiency {
                cpu: Some(0.75),
                ram: None,
            }),
        };
        let text = cost_briefing(
            &allocation,
            &BriefingSource {
                display_name: "OpenCost".into(),
                measured: true,
            },
        );
        assert!(text.contains("Source: OpenCost, measured over the last 7 days. Currency: USD."));
        assert!(text.contains("Total: $1,200.00"));
        assert!(text.contains("$300.00 (25% of the total)"));
        assert!(text.contains("CPU 75.0%, memory —"));
        assert!(text.contains("| small | $0.0050 |"));
        assert!(text.find("| large |").unwrap() < text.find("| small |").unwrap());
        assert!(!text.contains("| idle |"));
        assert!(text.contains("Nothing here changes the cluster"));
    }

    #[test]
    fn estimate_and_namespace_limit_are_explicit() {
        let allocation = Allocation {
            window: "24h".into(),
            currency: "USD".into(),
            total_cost: 0.0,
            namespaces: (0..26)
                .map(|i| namespace(&format!("ns-{i}"), i as f64, false))
                .collect(),
            efficiency: None,
        };
        let text = cost_briefing(
            &allocation,
            &BriefingSource {
                display_name: "Estimate".into(),
                measured: false,
            },
        );
        assert!(text.contains("Source: Podscope estimate over the last 24 hours"));
        assert!(text.contains(crate::cost::estimate::QUALIFIER));
        assert!(text.contains("Idle (capacity no workload requested): not reported"));
        assert!(text.contains("(top 25 of 26)"));
        assert!(!text.contains("| ns-0 |"));
    }
}
