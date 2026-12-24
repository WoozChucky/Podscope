//! What the cost page shows.

use std::cmp::Ordering;
use std::time::{Duration, Instant};

use k8s_openapi::jiff::Timestamp;
use keyboard_types::Key;
use podscope_observability::cost::{
    self, estimate, pricing, Allocation, Detection, NamespaceCost, Trend, TrendBucket, IDLE,
};
use podscope_settings::{
    self as settings, CostSettings, RateOverrides, PROVIDER_AUTO, PROVIDER_OFF,
};

use crate::charts::{axis_ticks, share};

/// How long to wait after a round without new figures.
pub const RETRY: Duration = Duration::from_secs(60);
/// A month of data can take a while to add up, but a request that hangs must
/// not stop the refreshes.
const FETCH_TIMEOUT: Duration = Duration::from_secs(90);
/// Failed refreshes in a row after which the source is looked for again. It
/// may have been moved or replaced.
pub const FAILURES_BEFORE_SEARCH: u32 = 3;

/// Namespaces the chart shows by name. Each has a color of its own; many more
/// could not be told apart with color blindness.
pub const NAMED: usize = 5;

/// Where the installation of OpenCost is described.
pub const INSTALL_URL: &str = "https://www.opencost.io/docs/installation/install";

/// The selector keeps the sign from turning into a color emoji.
pub const OVER_MARK: &str = "⚠\u{fe0e}";
/// What an efficiency above 100% means.
pub const OVER_REQUESTS: &str =
    "Over 100% means more was used than requested. The requests are too \
     low, so the scheduler does not reserve what the pods need and they can run short on a busy \
     node. That is a risk, not a saving.";

/// How long figures stay on screen before they are read again. A longer window
/// changes less from one minute to the next and costs Prometheus more to read.
pub fn refresh_after(window: &str) -> Duration {
    Duration::from_secs(match window {
        "24h" => 5 * 60,
        "7d" => 15 * 60,
        _ => 30 * 60,
    })
}

/// How often the figures of a window are read, for the toolbar.
pub fn refresh_text(window: &str) -> String {
    let minutes = refresh_after(window).as_secs() / 60;
    format!("Refreshed every {minutes} minutes")
}

/// What the page is asking for. A new round starts over with the same window.
#[derive(Clone, Copy, PartialEq)]
pub struct Request {
    pub window: &'static str,
    pub round: u32,
}

/// Read the figures for a window from a detected source.
pub async fn fetch(
    client: &kube::Client,
    source: Detection,
    window: &str,
    slots: &Slots,
) -> anyhow::Result<Figures> {
    let Detection::Detected {
        provider_id,
        display_name,
        handle: Some(handle),
        measured,
    } = source
    else {
        anyhow::bail!("there is no service to read costs from");
    };
    let read = async {
        match cost::measured_provider(&provider_id) {
            Some(provider) => futures::try_join!(
                cost::fetch_allocation(client, &handle, provider, window),
                cost::fetch_trend(client, &handle, provider, window),
            ),
            None => estimate::estimate(client, &handle, window, &settings::load_cost()).await,
        }
    };
    let (allocation, trend) = tokio::time::timeout(FETCH_TIMEOUT, read)
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "{display_name} did not answer within {} seconds",
                FETCH_TIMEOUT.as_secs()
            )
        })??;
    Ok(Figures {
        slots: assign_slots(slots, &allocation),
        allocation,
        trend,
        source: display_name,
        measured,
        fetched_at: Instant::now(),
    })
}

/// The name of a period.
pub fn window_label(window: &str) -> &str {
    match window {
        "24h" => "Last 24 hours",
        "7d" => "Last 7 days",
        "30d" => "Last 30 days",
        other => other,
    }
}

/// Said while the figures of a window are read.
pub fn reading_text(window: &str) -> String {
    format!(
        "Reading the costs of the {}…",
        window_label(window).to_lowercase()
    )
}

/// Said when the source works but every cost in the window is zero.
pub fn no_cost_text(figures: &Figures, window: &str) -> String {
    let subject = if figures.measured {
        format!("{} is working but has no costs for the ", figures.source)
    } else {
        "Prometheus has no usage data to estimate costs from for the ".to_string()
    };
    format!(
        "{subject}{}. A new installation needs time to collect data: about an hour for the first \
         hourly figures and up to a day for daily ones.",
        window_label(window).to_lowercase()
    )
}

// ------------------------------------------------------------- figures ---

/// The figures above the chart, as text.
#[derive(Clone, Debug, PartialEq)]
pub struct Stats {
    pub total: String,
    pub total_note: String,
    pub idle: String,
    pub idle_note: String,
    pub cpu_efficiency: Option<f64>,
    pub memory_efficiency: Option<f64>,
    pub namespaces: usize,
    /// How the source gets its figures.
    pub kind: &'static str,
}

/// Sums up the figures of a window.
pub fn stats(figures: &Figures, include_idle: bool) -> Stats {
    let allocation = &figures.allocation;
    let window = window_label(&allocation.window);
    let total_note = if include_idle {
        format!("{window}, with idle capacity")
    } else {
        format!("{window}, without idle capacity")
    };
    let idle = idle_cost(allocation);
    let idle_note = match idle.and_then(|idle| share(idle, allocation.total_cost)) {
        Some(share) => format!("{} of the whole cluster", fmt_percent(share)),
        None => "Not reported by the source".to_string(),
    };
    let efficiency = allocation.efficiency;
    Stats {
        total: fmt_usd(shown_total(allocation, include_idle)),
        total_note,
        idle: idle.map_or("—".to_string(), fmt_usd),
        idle_note,
        cpu_efficiency: efficiency.and_then(|e| e.cpu),
        memory_efficiency: efficiency.and_then(|e| e.ram),
        namespaces: namespace_count(allocation),
        kind: if figures.measured {
            "Measured in the cluster"
        } else {
            estimate::QUALIFIER
        },
    }
}

/// An efficiency as text, with a mark when it is over 100%.
pub fn efficiency_text(efficiency: Option<f64>) -> String {
    match efficiency {
        Some(value) if is_over(value) => format!("{OVER_MARK} {}", fmt_percent(value)),
        Some(value) => fmt_percent(value),
        None => "—".to_string(),
    }
}

/// What an efficiency means, in a few words.
pub fn efficiency_note(efficiency: Option<f64>) -> &'static str {
    match efficiency {
        Some(value) if is_over(value) => "More used than requested: a risk",
        Some(_) => "Used, of what was requested",
        None => "Nothing requested, or usage unknown",
    }
}

/// The chart of costs over time, as numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    /// The series, bottom to top.
    pub entries: Vec<Entry>,
    /// What each entry cost, per bucket.
    pub columns: Vec<Vec<f64>>,
    /// The values on the axis, from zero to `top`.
    pub ticks: Vec<f64>,
    pub top: f64,
    /// Every how many buckets the time axis has a label.
    pub label_every: usize,
    /// What one bucket covers: an hour or a day.
    pub unit: &'static str,
}

impl Chart {
    /// Scales the costs over time and splits them over the series.
    pub fn new(figures: &Figures, include_idle: bool) -> Self {
        let Figures {
            allocation,
            trend,
            slots,
            ..
        } = figures;
        let entries = chart_entries(allocation, trend, slots, include_idle);
        let columns: Vec<Vec<f64>> = trend
            .buckets
            .iter()
            .map(|bucket| bucket_costs(bucket, slots, &entries))
            .collect();
        let peak = columns
            .iter()
            .map(|costs| costs.iter().filter(|cost| **cost > 0.0).sum())
            .fold(0.0, f64::max);
        let ticks = axis_ticks(peak);
        Self {
            top: ticks[ticks.len() - 1],
            // Leaves room for about seven labels, whatever the window.
            label_every: columns.len().div_ceil(7).max(1),
            unit: if trend.step == "1h" { "hour" } else { "day" },
            entries,
            columns,
            ticks,
        }
    }

    /// The exact figures of the bucket at `index`.
    pub fn readout(&self, trend: &Trend, index: usize) -> Readout {
        let bucket = &trend.buckets[index];
        Readout {
            period: bucket_period(bucket.started_at, &trend.step),
            has_data: !bucket.cost_by_namespace.is_empty(),
            total: self.columns[index].iter().sum(),
            costs: self
                .entries
                .iter()
                .zip(&self.columns[index])
                .map(|(entry, cost)| (entry.series, entry.label.clone(), *cost))
                .collect(),
        }
    }
}

/// The exact figures of one bucket.
pub struct Readout {
    pub period: String,
    pub has_data: bool,
    pub total: f64,
    /// Series, name and cost, bottom to top.
    pub costs: Vec<(Series, String, f64)>,
}

impl Readout {
    /// The figures as one sentence, for screen readers.
    pub fn text(&self) -> String {
        if !self.has_data {
            return format!("{}: no data", self.period);
        }
        let mut text = format!("{}: total {}", self.period, fmt_usd(self.total));
        for (_, label, cost) in &self.costs {
            text.push_str(&format!(", {label} {}", fmt_usd(*cost)));
        }
        text
    }
}

// ----------------------------------------------------- settings dialog ---

/// The sources to choose from: id, name and what it does.
pub const PROVIDERS: [(&str, &str, &str); 5] = [
    (
        PROVIDER_AUTO,
        "Automatic",
        "Uses Kubecost, OpenCost or an estimate, whichever is found first.",
    ),
    (
        PROVIDER_OFF,
        "Off",
        "Podscope does not look for costs in any cluster.",
    ),
    (
        cost::KUBECOST.id,
        cost::KUBECOST.display_name,
        cost::KUBECOST.description,
    ),
    (
        cost::OPEN_COST.id,
        cost::OPEN_COST.display_name,
        cost::OPEN_COST.description,
    ),
    (
        "estimated",
        "Estimate",
        "Worked out from the cluster's Prometheus and list prices.",
    ),
];

/// The name of a provider, or its id if it is not known.
pub fn provider_label(id: &str) -> &str {
    PROVIDERS
        .iter()
        .find(|(known, ..)| *known == id)
        .map_or(id, |(_, label, _)| label)
}

/// The provider to offer for a saved id. An id this version does not know finds
/// nothing, so the default takes its place.
pub fn known_provider(saved: &str) -> &'static str {
    PROVIDERS
        .iter()
        .map(|(id, ..)| *id)
        .find(|id| *id == saved)
        .unwrap_or(PROVIDER_AUTO)
}

/// What a provider does, for the line below the choice.
pub fn provider_hint(id: &str) -> &'static str {
    PROVIDERS
        .iter()
        .find(|(known, ..)| *known == id)
        .map_or("", |(.., hint)| hint)
}

/// The prices of the estimate as they stand in text fields.
#[derive(Clone, Debug, PartialEq)]
pub struct RateTexts {
    pub cpu: String,
    pub memory: String,
    pub gpu: String,
    pub discount: String,
}

impl RateTexts {
    /// The saved prices. A price that is not set is empty.
    pub fn new(rates: &RateOverrides) -> Self {
        let text = |rate: Option<f64>| rate.map(|rate| rate.to_string()).unwrap_or_default();
        Self {
            cpu: text(rates.cpu_per_core_hour),
            memory: text(rates.ram_per_gib_hour),
            gpu: text(rates.gpu_per_hour),
            discount: text(rates.spot_discount),
        }
    }

    /// What an empty field stands for.
    pub fn defaults() -> Self {
        Self {
            cpu: pricing::DEFAULT_CPU_PER_CORE_HOUR.to_string(),
            memory: pricing::DEFAULT_RAM_PER_GIB_HOUR.to_string(),
            gpu: pricing::DEFAULT_GPU_PER_HOUR.to_string(),
            discount: format!("{:.3}", pricing::DEFAULT_SPOT_DISCOUNT),
        }
    }

    /// The prices to save, or the first problem.
    pub fn parse(&self) -> Result<RateOverrides, String> {
        Ok(RateOverrides {
            cpu_per_core_hour: parse_rate(&self.cpu, None)?,
            ram_per_gib_hour: parse_rate(&self.memory, None)?,
            gpu_per_hour: parse_rate(&self.gpu, None)?,
            spot_discount: parse_rate(&self.discount, Some(MAX_DISCOUNT))?,
        })
    }
}

/// The largest spot discount: all of the price.
pub const MAX_DISCOUNT: f64 = 1.0;

/// Saves what the settings dialog holds.
pub fn save_settings(provider: String, rates: RateOverrides) {
    // Read again, so that prices added to the file meanwhile are kept.
    let node_prices = settings::load_cost().node_prices;
    settings::save_cost(&CostSettings {
        provider,
        rates,
        node_prices,
    });
}

/// How many prices of whole nodes the settings file has, if it has any.
pub fn node_prices_note(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("1 price is set and is kept.".to_string()),
        _ => Some(format!("{count} prices are set and are kept.")),
    }
}

// ---------------------------------------------------------- formatting ---

/// The digits of a number without its sign, in groups of three.
fn grouped(value: f64, decimals: usize) -> String {
    let digits = format!("{:.decimals$}", value.abs());
    let (whole, fraction) = match digits.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (digits.as_str(), None),
    };
    let mut text = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            text.push(',');
        }
        text.push(digit);
    }
    if let Some(fraction) = fraction {
        text.push('.');
        text.push_str(fraction);
    }
    text
}

/// US dollars. Small amounts get more decimals so that they do not read as
/// zero.
pub fn fmt_usd(value: f64) -> String {
    const SMALLEST: f64 = 0.0001;
    if !value.is_finite() {
        return "—".to_string();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    match value.abs() {
        0.0 => "$0.00".to_string(),
        size if size < SMALLEST / 2.0 && value > 0.0 => "<$0.0001".to_string(),
        size if size < SMALLEST / 2.0 => ">-$0.0001".to_string(),
        size if size < 0.1 => format!("{sign}${}", grouped(value, 4)),
        _ => format!("{sign}${}", grouped(value, 2)),
    }
}

/// A ratio as a percentage.
pub fn fmt_percent(ratio: f64) -> String {
    let percent = ratio * 100.0;
    if !percent.is_finite() {
        return "—".to_string();
    }
    let sign = if percent < 0.0 { "-" } else { "" };
    match percent.abs() {
        0.0 => "0%".to_string(),
        size if size < 0.05 && percent > 0.0 => "<0.1%".to_string(),
        size if size < 9.95 => format!("{sign}{}%", grouped(percent, 1)),
        _ => format!("{sign}{}%", grouped(percent, 0)),
    }
}

/// Usage above requests, as far as the displayed percentage shows it.
pub fn is_over(efficiency: f64) -> bool {
    (efficiency * 100.0).round() > 100.0
}

/// The efficiency of CPU and memory apart, and what a value above 100% means.
pub fn efficiency_detail(cpu: Option<f64>, memory: Option<f64>) -> String {
    let text = |value: Option<f64>| value.map_or("unknown".to_string(), fmt_percent);
    let detail = format!(
        "CPU {}, memory {} (usage as a share of requests)",
        text(cpu),
        text(memory)
    );
    if cpu.is_some_and(is_over) || memory.is_some_and(is_over) {
        format!("{detail}. {OVER_REQUESTS}")
    } else {
        detail
    }
}

/// Cost sources use names in double underscores for costs that belong to no
/// namespace. Kubernetes does not allow underscores in real ones.
fn is_placeholder(namespace: &str) -> bool {
    namespace.starts_with("__")
}

/// The name to show for a namespace or a placeholder.
pub fn namespace_label(name: &str) -> &str {
    match name {
        IDLE => "Idle capacity",
        "__unmounted__" => "Unmounted volumes",
        "__unallocated__" => "Not in a namespace",
        other => other,
    }
}

const HOUR_MS: i64 = 3_600_000;

fn utc(milliseconds: i64, format: &str) -> String {
    match Timestamp::from_millisecond(milliseconds) {
        Ok(time) => time.strftime(format).to_string(),
        Err(_) => "—".to_string(),
    }
}

/// The period a bucket covers, in full.
fn bucket_period(started_at: i64, step: &str) -> String {
    if step == "1h" {
        let start = utc(started_at, "%a %-d %b, %H:%M");
        return format!("{start} to {} UTC", utc(started_at + HOUR_MS, "%H:%M"));
    }
    let day = 24 * HOUR_MS;
    if started_at.rem_euclid(day) == 0 {
        return utc(started_at, "%a %-d %b, UTC day");
    }
    // Some sources count days back from now instead of from midnight.
    let format = "%-d %b %H:%M";
    format!(
        "{} to {} UTC",
        utc(started_at, format),
        utc(started_at + day, format)
    )
}

/// A bucket's start, short enough for the axis.
pub fn bucket_tick(started_at: i64, step: &str) -> String {
    utc(started_at, if step == "1h" { "%H:%M" } else { "%-d %b" })
}

/// How long ago something was read, in the largest full unit.
pub fn fmt_age(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    let (count, unit) = match minutes {
        0 => return "less than a minute".to_string(),
        1..=59 => (minutes, "minute"),
        _ => (minutes / 60, "hour"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

// -------------------------------------------------------------- totals ---

/// The cost of what is on screen: everything, or everything but idle.
fn shown_total(allocation: &Allocation, include_idle: bool) -> f64 {
    allocation
        .namespaces
        .iter()
        .filter(|n| include_idle || !n.is_idle)
        .map(|n| n.total_cost)
        .sum()
}

/// `None` when the source says nothing about idle capacity.
fn idle_cost(allocation: &Allocation) -> Option<f64> {
    let idle = allocation.namespaces.iter().filter(|n| n.is_idle);
    idle.map(|n| n.total_cost).reduce(|a, b| a + b)
}

fn namespace_count(allocation: &Allocation) -> usize {
    let names = allocation.namespaces.iter().map(|n| n.namespace.as_str());
    names.filter(|name| !is_placeholder(name)).count()
}

// --------------------------------------------------------------- chart ---

/// The namespace shown in each series color.
pub type Slots = [Option<String>; NAMED];

fn has_slot(slots: &Slots, name: &str) -> bool {
    slots.iter().flatten().any(|taken| taken == name)
}

/// Give the most expensive namespaces a color. Those that had one keep it, so
/// that a refresh or another window does not repaint them.
fn assign_slots(previous: &Slots, allocation: &Allocation) -> Slots {
    // The allocation lists the most expensive first.
    let top: Vec<&str> = allocation
        .namespaces
        .iter()
        .filter(|n| !n.is_idle && n.total_cost > 0.0)
        .map(|n| n.namespace.as_str())
        .take(NAMED)
        .collect();
    let mut slots = previous
        .clone()
        .map(|taken| taken.filter(|name| top.contains(&name.as_str())));
    for name in top {
        if !has_slot(&slots, name) {
            if let Some(free) = slots.iter_mut().find(|slot| slot.is_none()) {
                *free = Some(name.to_string());
            }
        }
    }
    slots
}

/// What a part of a bar stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Series {
    /// The namespace in this slot.
    Named(usize),
    Other,
    Idle,
}

/// One series of the chart and its line in the legend.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub series: Series,
    pub label: String,
    pub cost: f64,
    pub share: Option<f64>,
    /// The namespace, if the entry stands for just one.
    pub namespace: Option<NamespaceCost>,
}

/// The chart's series, bottom to top.
fn chart_entries(
    allocation: &Allocation,
    trend: &Trend,
    slots: &Slots,
    include_idle: bool,
) -> Vec<Entry> {
    let total = shown_total(allocation, include_idle);
    let entry = |series, label: &str, cost, namespace| Entry {
        series,
        label: label.to_string(),
        cost,
        share: share(cost, total),
        namespace,
    };
    let mut entries: Vec<Entry> = Vec::new();
    for (slot, name) in slots.iter().enumerate() {
        let Some(name) = name else { continue };
        let namespace = allocation.namespaces.iter().find(|n| n.namespace == *name);
        entries.push(entry(
            Series::Named(slot),
            namespace_label(name),
            namespace.map_or(0.0, |n| n.total_cost),
            namespace.cloned(),
        ));
    }

    let is_rest = |name: &str| name != IDLE && !has_slot(slots, name);
    let rest: Vec<f64> = allocation
        .namespaces
        .iter()
        .filter(|n| is_rest(&n.namespace))
        .map(|n| n.total_cost)
        .collect();
    let in_trend = |wanted: &dyn Fn(&str) -> bool| {
        let mut buckets = trend.buckets.iter();
        buckets.any(|b| b.cost_by_namespace.keys().any(|name| wanted(name)))
    };
    if !rest.is_empty() || in_trend(&is_rest) {
        let label = match rest.len() {
            0 => "Other namespaces".to_string(),
            1 => "1 other namespace".to_string(),
            count => format!("{count} other namespaces"),
        };
        entries.push(entry(Series::Other, &label, rest.iter().sum(), None));
    }

    let idle = idle_cost(allocation);
    if include_idle && (idle.is_some() || in_trend(&|name| name == IDLE)) {
        entries.push(entry(
            Series::Idle,
            namespace_label(IDLE),
            idle.unwrap_or(0.0),
            None,
        ));
    }
    entries
}

/// What each entry cost in one bucket.
fn bucket_costs(bucket: &TrendBucket, slots: &Slots, entries: &[Entry]) -> Vec<f64> {
    let costs = &bucket.cost_by_namespace;
    let cost = |name: &str| costs.get(name).copied().unwrap_or(0.0);
    entries
        .iter()
        .map(|entry| match entry.series {
            Series::Named(slot) => slots[slot].as_deref().map_or(0.0, cost),
            Series::Idle => cost(IDLE),
            Series::Other => costs
                .iter()
                .filter(|(name, _)| *name != IDLE && !has_slot(slots, name))
                .map(|(_, cost)| cost)
                .sum(),
        })
        .collect()
}

/// A part of a stacked bar, in percent of the chart's height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub entry: usize,
    pub bottom: f64,
    pub height: f64,
}

/// Stack one bucket's costs. A negative cost, such as a credit, cannot be
/// drawn as part of a stack.
pub fn stack(costs: &[f64], top: f64) -> Vec<Segment> {
    let mut bottom = 0.0;
    let mut segments = Vec::new();
    if top <= 0.0 {
        return segments;
    }
    for (entry, cost) in costs.iter().enumerate().filter(|(_, cost)| **cost > 0.0) {
        let height = cost / top * 100.0;
        segments.push(Segment {
            entry,
            bottom,
            height,
        });
        bottom += height;
    }
    segments
}

/// A value on the cost axis whose ticks are `step` apart.
pub fn fmt_tick(value: f64, step: f64) -> String {
    let decimals = match step {
        _ if value == 0.0 || step >= 1.0 => 0,
        // Rounded first, because the logarithm of 0.001 is not exactly -3.
        _ => (-(step.log10() + 1e-9).floor()).max(2.0) as usize,
    };
    format!("${}", grouped(value, decimals))
}

/// Where a key press moves the chart's selected bucket, or `None` if the key
/// is not for the chart.
pub fn moved(selected: Option<usize>, key: &Key, count: usize) -> Option<Option<usize>> {
    let last = count.checked_sub(1)?;
    match key {
        Key::ArrowRight => Some(Some(selected.map_or(0, |index| (index + 1).min(last)))),
        Key::ArrowLeft => Some(Some(selected.map_or(last, |index| index.saturating_sub(1)))),
        Key::Home => Some(Some(0)),
        Key::End => Some(Some(last)),
        Key::Escape => Some(None),
        _ => None,
    }
}

// --------------------------------------------------------------- table ---

/// A column of the table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Column {
    Namespace,
    Cpu,
    Memory,
    Storage,
    Network,
    Total,
    Efficiency,
}

impl Column {
    pub const ALL: [Self; 7] = [
        Self::Namespace,
        Self::Cpu,
        Self::Memory,
        Self::Storage,
        Self::Network,
        Self::Total,
        Self::Efficiency,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Namespace => "Namespace",
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Storage => "Storage",
            Self::Network => "Network",
            Self::Total => "Total",
            Self::Efficiency => "Efficiency",
        }
    }
}

/// The order of the table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sort {
    pub column: Column,
    pub descending: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            column: Column::Total,
            descending: true,
        }
    }
}

impl Sort {
    /// The order after a click on a column's header.
    pub fn clicked(self, column: Column) -> Self {
        let descending = if column == self.column {
            !self.descending
        } else {
            // Names read from A, while the largest costs matter most.
            column != Column::Namespace
        };
        Self { column, descending }
    }

    /// The sign beside the header of the column that sets the order.
    pub fn arrow(self, column: Column) -> &'static str {
        match (self.column == column, self.descending) {
            (false, _) => "",
            (true, true) => "▼",
            (true, false) => "▲",
        }
    }
}

/// The namespaces in the order of the table.
pub fn table_rows(figures: &Figures, include_idle: bool, sort: Sort) -> Vec<NamespaceCost> {
    let mut rows: Vec<NamespaceCost> = figures
        .allocation
        .namespaces
        .iter()
        .filter(|row| include_idle || !row.is_idle)
        .cloned()
        .collect();
    sort_rows(&mut rows, sort);
    rows
}

/// A cost that only a measuring source knows. The estimate leaves these out,
/// which is not the same as free.
pub fn fmt_if_measured(cost: f64, measured: bool) -> String {
    if measured {
        fmt_usd(cost)
    } else {
        "—".to_string()
    }
}

/// What the totals of the table contain or lack.
pub fn totals_note(measured: bool) -> &'static str {
    if measured {
        "Totals can include costs without a column, such as GPUs and load balancers."
    } else {
        "Storage and network are not part of the estimate."
    }
}

/// Unknown efficiency goes last in both directions.
fn sort_rows(rows: &mut [NamespaceCost], sort: Sort) {
    let directed = |order: Ordering| {
        if sort.descending {
            order.reverse()
        } else {
            order
        }
    };
    let name = |row: &NamespaceCost| namespace_label(&row.namespace).to_lowercase();
    let by = |a: &NamespaceCost, b: &NamespaceCost, cost: fn(&NamespaceCost) -> f64| {
        directed(cost(a).total_cmp(&cost(b)))
    };
    rows.sort_by(|a, b| {
        let order = match sort.column {
            Column::Namespace => directed(name(a).cmp(&name(b))),
            Column::Cpu => by(a, b, |row| row.cpu_cost),
            Column::Memory => by(a, b, |row| row.ram_cost),
            Column::Storage => by(a, b, |row| row.pv_cost),
            Column::Network => by(a, b, |row| row.network_cost),
            Column::Total => by(a, b, |row| row.total_cost),
            Column::Efficiency => match (a.efficiency, b.efficiency) {
                (Some(a), Some(b)) => directed(a.total_cmp(&b)),
                (a, b) => b.is_some().cmp(&a.is_some()),
            },
        };
        order
            .then_with(|| b.total_cost.total_cmp(&a.total_cost))
            .then_with(|| a.namespace.cmp(&b.namespace))
    });
}

// ------------------------------------------------------------ settings ---

/// Read a price or share from a text field; empty means the default.
pub fn parse_rate(text: &str, max: Option<f64>) -> Result<Option<f64>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let in_range =
        |value: &f64| value.is_finite() && *value >= 0.0 && max.is_none_or(|max| *value <= max);
    match text.parse::<f64>().ok().filter(in_range) {
        Some(value) => Ok(Some(value)),
        None => Err(match max {
            Some(max) => format!("Enter a number from 0 to {max}, such as 0.6"),
            None => "Enter a number of 0 or more, such as 0.05".to_string(),
        }),
    }
}

// --------------------------------------------------------------- states ---

/// Figures for one window, all from one fetch.
#[derive(Clone, Debug, PartialEq)]
pub struct Figures {
    pub allocation: Allocation,
    pub trend: Trend,
    pub slots: Slots,
    pub source: String,
    pub measured: bool,
    pub fetched_at: Instant,
}

/// The states of the page.
#[derive(Debug, PartialEq)]
pub enum View<'a> {
    Looking,
    Off,
    CheckFailed(&'a str),
    NoSource,
    Loading,
    ReadFailed(&'a str),
    NoCost(&'a Figures),
    Figures(&'a Figures),
}

/// What to show for `window`. Figures stay up while the source has problems,
/// but figures of another window are never shown.
pub fn view<'a>(
    window: &str,
    detection: Option<&'a Detection>,
    figures: Option<&'a Figures>,
    problem: Option<&'a str>,
) -> View<'a> {
    if let Some(figures) = figures.filter(|f| f.allocation.window == window) {
        let mut costs = figures.allocation.namespaces.iter().map(|n| n.total_cost);
        return if costs.any(|cost| cost != 0.0) {
            View::Figures(figures)
        } else {
            View::NoCost(figures)
        };
    }
    match (detection, problem) {
        (None, _) => View::Looking,
        (Some(Detection::Off), _) => View::Off,
        (Some(Detection::Failed(error)), _) => View::CheckFailed(error),
        (Some(Detection::NotDetected), _) => View::NoSource,
        (Some(Detection::Detected { .. }), Some(problem)) => View::ReadFailed(problem),
        (Some(Detection::Detected { .. }), None) => View::Loading,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn namespace(name: &str, total: f64, efficiency: Option<f64>) -> NamespaceCost {
        NamespaceCost {
            namespace: name.to_string(),
            cpu_cost: total * 0.75,
            ram_cost: total * 0.25,
            pv_cost: 0.0,
            network_cost: 0.0,
            total_cost: total,
            efficiency,
            cpu_efficiency: efficiency,
            ram_efficiency: None,
            is_idle: name == IDLE,
        }
    }

    fn allocation(costs: &[(&str, f64)]) -> Allocation {
        Allocation {
            window: "24h".to_string(),
            currency: "USD".to_string(),
            total_cost: costs.iter().map(|(_, cost)| cost).sum(),
            namespaces: costs.iter().map(|(n, c)| namespace(n, *c, None)).collect(),
            efficiency: None,
        }
    }

    fn bucket(costs: &[(&str, f64)]) -> TrendBucket {
        TrendBucket {
            started_at: 0,
            cost_by_namespace: costs.iter().map(|(n, c)| (n.to_string(), *c)).collect(),
        }
    }

    fn trend(buckets: Vec<TrendBucket>) -> Trend {
        Trend {
            window: "24h".to_string(),
            step: "1h".to_string(),
            buckets,
        }
    }

    fn slots(names: &[&str]) -> Slots {
        std::array::from_fn(|i| {
            names
                .get(i)
                .filter(|n| !n.is_empty())
                .map(|n| n.to_string())
        })
    }

    fn figures(costs: &[(&str, f64)]) -> Figures {
        Figures {
            allocation: allocation(costs),
            trend: trend(Vec::new()),
            slots: Slots::default(),
            source: "OpenCost".to_string(),
            measured: true,
            fetched_at: Instant::now(),
        }
    }

    #[test]
    fn dollars_are_grouped_and_small_amounts_are_not_zero() {
        for (value, text) in [
            (0.0, "$0.00"),
            (1234567.891, "$1,234,567.89"),
            (999.999, "$1,000.00"),
            (123.4, "$123.40"),
            (0.5, "$0.50"),
            (0.0123, "$0.0123"),
            (0.00004, "<$0.0001"),
            (-1234.5, "-$1,234.50"),
            (-0.00004, ">-$0.0001"),
            (f64::NAN, "—"),
        ] {
            assert_eq!(fmt_usd(value), text, "{value}");
        }
    }

    #[test]
    fn percentages_keep_small_and_large_values_readable() {
        for (ratio, text) in [
            (0.0, "0%"),
            (0.0001, "<0.1%"),
            (0.034, "3.4%"),
            (0.0999, "10%"),
            (0.456, "46%"),
            (12.5, "1,250%"),
            (f64::NAN, "—"),
        ] {
            assert_eq!(fmt_percent(ratio), text, "{ratio}");
        }
    }

    #[test]
    fn efficiency_is_over_only_when_it_shows_as_over() {
        assert!(!is_over(1.0));
        assert!(!is_over(1.004), "shown as 100%");
        assert!(is_over(1.01));
    }

    #[test]
    fn an_efficiency_is_marked_when_it_is_over() {
        assert_eq!(efficiency_text(Some(1.2)), format!("{OVER_MARK} 120%"));
        assert_eq!(efficiency_text(Some(1.0)), "100%");
        assert_eq!(efficiency_text(None), "—");
    }

    #[test]
    fn longer_windows_are_read_less_often() {
        for (window, text) in [
            ("24h", "Refreshed every 5 minutes"),
            ("7d", "Refreshed every 15 minutes"),
            ("30d", "Refreshed every 30 minutes"),
        ] {
            assert_eq!(refresh_text(window), text);
        }
    }

    #[test]
    fn efficiency_detail_names_unknown_parts_and_the_risk() {
        assert_eq!(
            efficiency_detail(Some(0.5), None),
            "CPU 50%, memory unknown (usage as a share of requests)"
        );
        let over = efficiency_detail(Some(0.5), Some(1.5));
        assert!(over.starts_with("CPU 50%, memory 150%"));
        assert!(over.contains("too low"), "{over}");
    }

    #[test]
    fn placeholder_namespaces_get_a_readable_name() {
        assert_eq!(namespace_label("kube-system"), "kube-system");
        assert_eq!(namespace_label(IDLE), "Idle capacity");
        assert_eq!(namespace_label("__unmounted__"), "Unmounted volumes");
        assert_eq!(namespace_label("__other__"), "__other__");
    }

    #[test]
    fn bucket_times_are_utc() {
        // 2024-02-29 23:00 UTC, and the midnights around it.
        let hour = 1_709_247_600_000;
        let midnight = 1_709_164_800_000;
        assert_eq!(
            bucket_period(hour, "1h"),
            "Thu 29 Feb, 23:00 to 00:00 UTC".to_string()
        );
        assert_eq!(bucket_tick(hour, "1h"), "23:00");
        assert_eq!(bucket_period(midnight, "1d"), "Thu 29 Feb, UTC day");
        assert_eq!(bucket_tick(midnight, "1d"), "29 Feb");
        // A backend may count days back from now instead of from midnight.
        assert_eq!(
            bucket_period(hour, "1d"),
            "29 Feb 23:00 to 1 Mar 23:00 UTC".to_string()
        );
    }

    #[test]
    fn age_is_rounded_down() {
        for (seconds, text) in [
            (20, "less than a minute"),
            (60, "1 minute"),
            (179, "2 minutes"),
            (3600, "1 hour"),
            (7300, "2 hours"),
        ] {
            assert_eq!(fmt_age(Duration::from_secs(seconds)), text);
        }
    }

    #[test]
    fn idle_counts_towards_the_total_only_when_included() {
        let costs = allocation(&[("a", 6.0), (IDLE, 4.0), ("__unmounted__", 0.0)]);
        assert_eq!(shown_total(&costs, false), 6.0);
        assert_eq!(shown_total(&costs, true), 10.0);
        assert_eq!(idle_cost(&costs), Some(4.0));
        assert_eq!(idle_cost(&allocation(&[("a", 6.0)])), None);
        assert_eq!(namespace_count(&costs), 1);
    }

    #[test]
    fn the_most_expensive_namespaces_get_colors_in_order() {
        let costs = allocation(&[
            (IDLE, 50.0),
            ("a", 9.0),
            ("b", 8.0),
            ("c", 7.0),
            ("d", 6.0),
            ("e", 5.0),
            ("f", 4.0),
        ]);
        let assigned = assign_slots(&Slots::default(), &costs);
        assert_eq!(assigned, slots(&["a", "b", "c", "d", "e"]));
        let free = allocation(&[("a", 1.0), ("free", 0.0)]);
        assert_eq!(assign_slots(&Slots::default(), &free), slots(&["a"]));
    }

    #[test]
    fn a_namespace_keeps_its_color_while_it_is_shown() {
        let before = slots(&["a", "b", "c", "d", "e"]);
        let now = allocation(&[
            ("new", 9.0),
            ("e", 8.0),
            ("c", 7.0),
            ("b", 6.0),
            ("a", 5.0),
            ("d", 4.0),
        ]);
        assert_eq!(
            assign_slots(&before, &now),
            slots(&["a", "b", "c", "new", "e"])
        );
    }

    #[test]
    fn entries_combine_the_rest_and_put_idle_last() {
        let costs = allocation(&[(IDLE, 10.0), ("a", 6.0), ("x", 3.0), ("y", 1.0)]);
        let named = slots(&["", "a"]);
        let without = chart_entries(&costs, &trend(vec![]), &named, false);
        let series: Vec<_> = without.iter().map(|e| (e.series, e.cost)).collect();
        assert_eq!(series, [(Series::Named(1), 6.0), (Series::Other, 4.0)]);
        assert_eq!(without[0].share, Some(0.6));
        assert_eq!(without[1].label, "2 other namespaces");

        let with = chart_entries(&costs, &trend(vec![]), &named, true);
        assert_eq!(with[0].series, without[0].series);
        assert_eq!(with[0].share, Some(0.3));
        assert_eq!((with[2].series, with[2].cost), (Series::Idle, 10.0));
        assert!(with[0].namespace.is_some() && with[1].namespace.is_none());
    }

    #[test]
    fn a_namespace_only_the_trend_knows_is_not_lost() {
        let costs = allocation(&[("a", 6.0)]);
        let over_time = trend(vec![bucket(&[("a", 1.0), ("gone", 2.0)])]);
        let named = slots(&["a"]);
        let entries = chart_entries(&costs, &over_time, &named, false);
        assert_eq!(entries[1].series, Series::Other);
        assert_eq!(
            bucket_costs(&over_time.buckets[0], &named, &entries),
            [1.0, 2.0]
        );
    }

    #[test]
    fn a_bucket_is_split_over_the_entries() {
        let costs = allocation(&[(IDLE, 5.0), ("a", 3.0), ("b", 2.0), ("c", 1.0)]);
        let named = slots(&["a"]);
        let one = bucket(&[("a", 3.0), ("b", 2.0), ("c", 1.0), (IDLE, 5.0)]);
        let split = |idle| {
            let entries = chart_entries(&costs, &trend(vec![one.clone()]), &named, idle);
            bucket_costs(&one, &named, &entries)
        };
        assert_eq!(split(false), [3.0, 3.0]);
        assert_eq!(split(true), [3.0, 3.0, 5.0]);
        let entries = chart_entries(&costs, &trend(vec![]), &named, true);
        assert_eq!(bucket_costs(&bucket(&[]), &named, &entries), [0.0; 3]);
    }

    #[test]
    fn segments_stack_without_gaps_and_skip_what_cannot_be_drawn() {
        let segments = stack(&[2.0, 0.0, -1.0, 3.0], 10.0);
        let expected = [(0, 0.0, 20.0), (3, 20.0, 30.0)];
        assert_eq!(segments.len(), expected.len());
        for (segment, (entry, bottom, height)) in segments.iter().zip(expected) {
            assert_eq!(segment.entry, entry);
            assert!((segment.bottom - bottom).abs() < 1e-9);
            assert!((segment.height - height).abs() < 1e-9);
        }
        assert!(stack(&[1.0], 0.0).is_empty());
    }

    #[test]
    fn axis_labels_have_the_decimals_their_step_needs() {
        assert_eq!(fmt_tick(4000.0, 2000.0), "$4,000");
        assert_eq!(fmt_tick(1.5, 0.5), "$1.50");
        assert_eq!(fmt_tick(0.004, 0.002), "$0.004");
        assert_eq!(fmt_tick(0.0, 0.002), "$0");
    }

    #[test]
    fn arrow_keys_walk_the_buckets() {
        use Key::{ArrowLeft, ArrowRight, End, Escape, Home, Tab};
        for (from, key, to) in [
            (None, ArrowRight, Some(Some(0))),
            (None, ArrowLeft, Some(Some(2))),
            (Some(0), ArrowLeft, Some(Some(0))),
            (Some(1), ArrowRight, Some(Some(2))),
            (Some(2), ArrowRight, Some(Some(2))),
            (Some(2), Home, Some(Some(0))),
            (Some(0), End, Some(Some(2))),
            (Some(1), Escape, Some(None)),
            (Some(1), Tab, None),
        ] {
            assert_eq!(moved(from, &key, 3), to, "{from:?} {key:?}");
        }
        assert_eq!(moved(None, &ArrowRight, 0), None);
    }

    fn sorted(column: Column, descending: bool) -> Vec<String> {
        let mut rows = vec![
            namespace("b", 2.0, None),
            namespace("C", 3.0, Some(0.2)),
            namespace("a", 1.0, Some(1.4)),
            namespace("d", 5.0, None),
        ];
        sort_rows(&mut rows, Sort { column, descending });
        rows.into_iter().map(|row| row.namespace).collect()
    }

    #[test]
    fn unknown_efficiency_is_last_in_both_directions() {
        assert_eq!(sorted(Column::Efficiency, true), ["a", "C", "d", "b"]);
        assert_eq!(sorted(Column::Efficiency, false), ["C", "a", "d", "b"]);
    }

    #[test]
    fn rows_sort_by_any_column() {
        assert_eq!(sorted(Column::Namespace, false), ["a", "b", "C", "d"]);
        assert_eq!(sorted(Column::Namespace, true), ["d", "C", "b", "a"]);
        for column in [Column::Cpu, Column::Memory, Column::Total] {
            assert_eq!(sorted(column, true), ["d", "C", "b", "a"]);
            assert_eq!(sorted(column, false), ["a", "b", "C", "d"]);
        }
        // All equal, so the most expensive comes first.
        assert_eq!(sorted(Column::Storage, false), ["d", "C", "b", "a"]);
    }

    #[test]
    fn a_header_click_reverses_or_starts_with_the_useful_end() {
        let start = Sort {
            column: Column::Total,
            descending: true,
        };
        assert!(!start.clicked(Column::Total).descending);
        assert!(start.clicked(Column::Cpu).descending);
        assert!(!start.clicked(Column::Namespace).descending);
    }

    #[test]
    fn rates_must_be_finite_and_in_range() {
        assert_eq!(parse_rate("  ", None), Ok(None));
        assert_eq!(parse_rate(" 0.05 ", None), Ok(Some(0.05)));
        assert_eq!(parse_rate("0", Some(1.0)), Ok(Some(0.0)));
        assert_eq!(parse_rate("1", Some(1.0)), Ok(Some(1.0)));
        for text in ["-1", "NaN", "inf", "1e999", "0,05", "$1"] {
            assert!(parse_rate(text, None).is_err(), "{text}");
        }
        assert!(parse_rate("1.01", Some(1.0)).is_err());
        assert_eq!(parse_rate("1.01", None), Ok(Some(1.01)));
    }

    #[test]
    fn each_state_has_its_view() {
        let detected = Detection::Detected {
            provider_id: "opencost".to_string(),
            display_name: "OpenCost".to_string(),
            handle: None,
            measured: true,
        };
        let failed = Detection::Failed("denied".to_string());
        assert_eq!(view("24h", None, None, None), View::Looking);
        assert_eq!(view("24h", Some(&Detection::Off), None, None), View::Off);
        assert_eq!(
            view("24h", Some(&failed), None, None),
            View::CheckFailed("denied")
        );
        assert_eq!(
            view("24h", Some(&Detection::NotDetected), None, None),
            View::NoSource
        );
        assert_eq!(view("24h", Some(&detected), None, None), View::Loading);
        assert_eq!(
            view("24h", Some(&detected), None, Some("down")),
            View::ReadFailed("down")
        );
        let empty = figures(&[("a", 0.0)]);
        assert_eq!(
            view("24h", Some(&detected), Some(&empty), None),
            View::NoCost(&empty)
        );
    }

    #[test]
    fn figures_outlast_problems_but_not_a_change_of_window() {
        let figures = figures(&[("a", 1.0)]);
        let failed = Detection::Failed("denied".to_string());
        for detection in [None, Some(&failed), Some(&Detection::NotDetected)] {
            assert_eq!(
                view("24h", detection, Some(&figures), Some("denied")),
                View::Figures(&figures)
            );
        }
        assert_eq!(view("7d", None, Some(&figures), None), View::Looking);
    }

    #[test]
    fn stats_say_what_they_leave_out() {
        let mut figures = figures(&[("a", 6.0), (IDLE, 4.0)]);
        let shown = stats(&figures, false);
        assert_eq!(shown.total, "$6.00");
        assert_eq!(shown.total_note, "Last 24 hours, without idle capacity");
        assert_eq!(shown.idle, "$4.00");
        assert_eq!(shown.idle_note, "40% of the whole cluster");
        assert_eq!(shown.kind, "Measured in the cluster");
        assert_eq!(stats(&figures, true).total, "$10.00");
        figures.measured = false;
        figures.allocation.namespaces.pop();
        let shown = stats(&figures, false);
        assert_eq!(shown.idle, "—");
        assert_eq!(shown.idle_note, "Not reported by the source");
        assert_eq!(shown.kind, estimate::QUALIFIER);
    }

    #[test]
    fn a_source_without_costs_is_explained() {
        let mut figures = figures(&[]);
        let end = "last 7 days. A new installation needs time to collect data: about an hour for \
                   the first hourly figures and up to a day for daily ones.";
        assert_eq!(
            no_cost_text(&figures, "7d"),
            format!("OpenCost is working but has no costs for the {end}")
        );
        figures.measured = false;
        assert_eq!(
            no_cost_text(&figures, "7d"),
            format!("Prometheus has no usage data to estimate costs from for the {end}")
        );
    }

    #[test]
    fn the_chart_covers_the_highest_bar_and_reads_out_a_bucket() {
        let mut figures = figures(&[("a", 6.0), (IDLE, 4.0)]);
        figures.slots = slots(&["a"]);
        figures.trend = trend(vec![bucket(&[("a", 3.0), (IDLE, 4.0)]), bucket(&[])]);
        let chart = Chart::new(&figures, true);
        assert_eq!(chart.columns, [[3.0, 4.0], [0.0, 0.0]]);
        assert_eq!((chart.top, chart.unit, chart.label_every), (8.0, "hour", 1));
        assert_eq!(
            chart.readout(&figures.trend, 0).text(),
            "Thu 1 Jan, 00:00 to 01:00 UTC: total $7.00, a $3.00, Idle capacity $4.00"
        );
        assert_eq!(
            chart.readout(&figures.trend, 1).text(),
            "Thu 1 Jan, 00:00 to 01:00 UTC: no data"
        );
    }

    #[test]
    fn the_table_leaves_out_idle_unless_included() {
        let figures = figures(&[("a", 1.0), (IDLE, 4.0), ("b", 2.0)]);
        let names = |include_idle| {
            let rows = table_rows(&figures, include_idle, Sort::default());
            rows.into_iter()
                .map(|row| row.namespace)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(false), ["b", "a"]);
        assert_eq!(names(true), [IDLE, "b", "a"]);
        assert_eq!(fmt_if_measured(0.0, true), "$0.00");
        assert_eq!(fmt_if_measured(0.0, false), "—");
    }

    #[test]
    fn an_unknown_provider_falls_back_to_the_default() {
        assert_eq!(known_provider("estimated"), "estimated");
        assert_eq!(known_provider("gone"), PROVIDER_AUTO);
        assert_eq!(provider_hint("gone"), "");
        assert_eq!(provider_label("gone"), "gone");
        assert_eq!(provider_label(PROVIDER_AUTO), "Automatic");
    }

    #[test]
    fn saved_rates_survive_their_text_fields() {
        let rates = RateOverrides {
            cpu_per_core_hour: Some(0.05),
            spot_discount: Some(0.6),
            ..RateOverrides::default()
        };
        let mut texts = RateTexts::new(&rates);
        assert_eq!(texts.memory, "");
        assert_eq!(RateTexts::new(&texts.parse().unwrap()), texts);
        texts.discount = "2".to_string();
        assert!(texts.parse().is_err());
        assert!(RateTexts::defaults().parse().is_ok());
    }

    #[test]
    fn prices_of_nodes_are_counted() {
        assert_eq!(node_prices_note(0), None);
        assert_eq!(
            node_prices_note(1).as_deref(),
            Some("1 price is set and is kept.")
        );
        assert_eq!(
            node_prices_note(3).as_deref(),
            Some("3 prices are set and are kept.")
        );
    }
}
