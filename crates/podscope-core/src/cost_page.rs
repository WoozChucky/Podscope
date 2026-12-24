//! The page with what the cluster costs per namespace and over time: which
//! source it reads, what it shows of it and the settings for it. The figures
//! themselves are worked out in [`crate::cost_view`].

use std::time::Duration;

use podscope_observability::cost::{self, Detection, NamespaceCost};
use podscope_settings::{self as settings, CostSettings, PROVIDER_AUTO};

use crate::cost_view::{
    fetch, fmt_age, fmt_usd, is_over, known_provider, namespace_label, node_prices_note,
    parse_rate, provider_hint, provider_label, refresh_after, save_settings, stats, table_rows,
    view, Chart, Column, Figures, RateTexts, Request, Slots, Sort, Stats, View,
    FAILURES_BEFORE_SEARCH, MAX_DISCOUNT, RETRY,
};
use crate::grid::{self, Grid, GridMessage};
use crate::model::{Context, Model, Out};

// ---------------------------------------------------------------- texts ---

/// What the buttons for the time ranges are about.
pub const PERIOD: &str = "Period";
pub const INCLUDE_IDLE: &str = "Include idle capacity";
pub const COST_SETTINGS: &str = "Cost settings";

pub const LOOKING: &str = "Looking for a cost source in the cluster…";
pub const OFF: &str = "Cost monitoring is off";
pub const OFF_HINT: &str = "Choose where cost figures come from to turn it on.";
pub const OPEN_SETTINGS: &str = "Open cost settings";
pub const CHECK_FAILED: &str = "Could not check for a cost source";
pub const READ_FAILED: &str = "Could not read the costs";
pub const NO_COSTS: &str = "No costs yet";

pub const NO_SOURCE: &str = "No cost source found";
pub const NO_SOURCE_HINT: &str =
    "Podscope reads costs from what is installed in the cluster. Install one of these:";
/// What can be installed, and what for.
pub const MEASURED_SOURCE: (&str, &str) = (
    "OpenCost or Kubecost",
    " for measured figures, including storage and network. ",
);
pub const ESTIMATE_SOURCE: (&str, &str) = (
    "Prometheus with kube-state-metrics",
    " for an estimate from requests, usage and list prices.",
);
pub const INSTALL: &str = "Install OpenCost";
pub const LOOKS_AGAIN: &str = "Podscope looks again every minute.";
pub const CHANGE_SETTINGS: &str = "Change the cost settings";

pub const NO_TREND: &str = "The source has no costs over time for this period yet.";
pub const UTC_NOTE: &str = "Times are in UTC";
pub const NO_DATA: &str = "No data";
/// The heads of the legend beside the chart.
pub const LEGEND: [&str; 4] = ["Shown as", "Cost", "Share", "Efficiency"];
pub const TABLE_TITLE: &str = "Cost by namespace";
pub const NO_NAMESPACES: &str = "No namespace had a cost in this period.";
pub const EFFICIENCY_HINT: &str =
    "Efficiency is usage as a share of requests, weighted by what CPU and memory cost. ";

pub const SETTINGS_SCOPE: &str = "These settings apply to every cluster.";
pub const SOURCE_LABEL: &str = "Source of cost figures";
pub const PRICES_LABEL: &str = "Prices for the estimate, in US dollars";
pub const PRICES_HINT: &str =
    "An empty field uses the default shown in it. Kubecost and OpenCost have their own prices.";
/// How to set the prices of whole nodes. The flag marks what is code.
pub const NODE_PRICES_HINT: [(&str, bool); 9] = [
    ("Prices of whole nodes are set in the settings file, ", false),
    ("%APPDATA%\\podscope\\settings.json", true),
    (", under ", false),
    ("cost.node_prices", true),
    (". Each key is ", false),
    ("<cloud>/<region>/<instance type>/<spot|on-demand>", true),
    (" and each value is dollars per hour, for example ", false),
    ("\"aws/eu-west-1/m5.large/on-demand\": 0.107", true),
    (
        ". Write - for a cloud or region the node does not report, and the size, such as 4cpu-16gib, for a missing instance type. ",
        false,
    ),
];

/// The button that looks for the source again.
pub fn retry_text(searching: bool) -> &'static str {
    if searching {
        "Trying again…"
    } else {
        "Try again"
    }
}

/// The title of the chart.
pub fn chart_title(chart: &Chart) -> String {
    format!("Cost per {} by namespace", chart.unit)
}

/// What the chart is called for screen readers.
pub fn chart_label(chart: &Chart) -> String {
    format!("{}. Arrow keys move through time.", chart_title(chart))
}

// ------------------------------------------------------------- settings ---

/// A price that the user can set for the estimate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rate {
    Cpu,
    Memory,
    Gpu,
    SpotDiscount,
}

impl Rate {
    pub const ALL: [Self; 4] = [Self::Cpu, Self::Memory, Self::Gpu, Self::SpotDiscount];

    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU, per core and hour",
            Self::Memory => "Memory, per GiB and hour",
            Self::Gpu => "GPU, per hour",
            Self::SpotDiscount => "Spot discount, from 0 to 1",
        }
    }

    /// The largest number that makes sense, if there is one.
    fn max(self) -> Option<f64> {
        match self {
            Self::Cpu | Self::Memory | Self::Gpu => None,
            Self::SpotDiscount => Some(MAX_DISCOUNT),
        }
    }

    fn of(self, texts: &mut RateTexts) -> &mut String {
        match self {
            Self::Cpu => &mut texts.cpu,
            Self::Memory => &mut texts.memory,
            Self::Gpu => &mut texts.gpu,
            Self::SpotDiscount => &mut texts.discount,
        }
    }

    /// What an empty field stands for.
    pub fn default_text(self) -> String {
        std::mem::take(self.of(&mut RateTexts::defaults()))
    }
}

/// The settings as they are being changed.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsForm {
    /// One of [`crate::cost_view::PROVIDERS`].
    pub provider: &'static str,
    rates: RateTexts,
    node_prices: usize,
}

impl SettingsForm {
    fn new(saved: &CostSettings) -> Self {
        Self {
            provider: known_provider(&saved.provider),
            rates: RateTexts::new(&saved.rates),
            node_prices: saved.node_prices.len(),
        }
    }

    /// What the chosen source does.
    pub fn hint(&self) -> &'static str {
        provider_hint(self.provider)
    }

    pub fn text(&self, rate: Rate) -> &str {
        match rate {
            Rate::Cpu => &self.rates.cpu,
            Rate::Memory => &self.rates.memory,
            Rate::Gpu => &self.rates.gpu,
            Rate::SpotDiscount => &self.rates.discount,
        }
    }

    /// What is wrong with a price.
    pub fn error(&self, rate: Rate) -> Option<String> {
        parse_rate(self.text(rate), rate.max()).err()
    }

    pub fn can_save(&self) -> bool {
        self.rates.parse().is_ok()
    }

    /// How many prices of nodes there are, to follow [`NODE_PRICES_HINT`].
    pub fn node_prices(&self) -> Option<String> {
        node_prices_note(self.node_prices)
    }
}

// ----------------------------------------------------------------- page ---

/// What is drawn of the figures.
pub struct Shown {
    pub stats: Stats,
    pub chart: Chart,
    pub rows: Vec<NamespaceCost>,
}

impl Shown {
    fn new(figures: &Figures, include_idle: bool, sort: Sort) -> Self {
        Self {
            stats: stats(figures, include_idle),
            chart: Chart::new(figures, include_idle),
            rows: table_rows(figures, include_idle, sort),
        }
    }

    /// Whether more was used than requested somewhere, which needs explaining.
    pub fn any_over(&self) -> bool {
        let mut rows = self.rows.iter();
        rows.any(|row| row.efficiency.is_some_and(is_over))
    }
}

pub struct CostPage {
    client: kube::Client,
    request: Request,
    detection: Option<Detection>,
    /// The source that the settings allowed at the last search.
    provider: String,
    figures: Option<Figures>,
    problem: Option<String>,
    /// Apart from the figures, so that colors outlast a change of window.
    slots: Slots,
    include_idle: bool,
    grid: Grid,
    shown: Option<Shown>,
    outdated: bool,
    /// The settings dialog, if it is open.
    pub settings: Option<SettingsForm>,
}

pub enum CostMessage {
    /// Show another period: one of [`cost::WINDOWS`].
    Window(&'static str),
    IncludeIdle(bool),
    /// Something about the columns of the table.
    Grid(GridMessage),
    /// Look for the source again now.
    Retry,

    OpenSettings,
    SettingsRead(CostSettings),
    CloseSettings,
    Provider(String),
    Rate(Rate, String),
    SaveSettings,

    // From the work in the background.
    /// The outcome of a search and the setting that limited it.
    Found(Request, String, Detection),
    Read(Request, Result<Box<Figures>, String>),
}

/// The settings dialog closed. The focus goes back to where it was.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SettingsClosed;

impl CostPage {
    pub fn new(client: kube::Client) -> Self {
        Self {
            client,
            request: Request {
                window: cost::DEFAULT_WINDOW,
                round: 0,
            },
            detection: None,
            provider: PROVIDER_AUTO.to_string(),
            figures: None,
            problem: None,
            slots: Slots::default(),
            include_idle: false,
            grid: load_grid(),
            shown: None,
            outdated: false,
            settings: None,
        }
    }

    // ------------------------------------------------------- what to draw ---

    pub fn window(&self) -> &'static str {
        self.request.window
    }

    pub fn include_idle(&self) -> bool {
        self.include_idle
    }

    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    fn sort(&self) -> Sort {
        let sort = self.grid.sort().and_then(|(index, ascending)| {
            Some(Sort {
                column: *Column::ALL.get(index)?,
                descending: !ascending,
            })
        });
        sort.unwrap_or_default()
    }

    /// Which state the page is in.
    pub fn view(&self) -> View<'_> {
        view(
            self.request.window,
            self.detection.as_ref(),
            self.figures.as_ref(),
            self.problem.as_deref(),
        )
    }

    /// What is drawn of the figures. It is there in [`View::Figures`].
    pub fn shown(&self) -> Option<&Shown> {
        self.shown.as_ref()
    }

    /// Whether the source is being looked for, so that asking for it again would
    /// do nothing.
    pub fn searching(&self) -> bool {
        self.detection.is_none()
    }

    /// Says that figures on screen are old, and why.
    pub fn stale(&self) -> Option<(String, &str)> {
        let problem = self.problem.as_deref()?;
        let age = fmt_age(self.figures.as_ref()?.fetched_at.elapsed());
        let title = format!("Refresh failed. These figures are {age} old.");
        Some((title, problem))
    }

    /// Says so if the settings are why no source was found.
    pub fn limited_text(&self) -> Option<String> {
        let label = provider_label(&self.provider);
        (self.provider != PROVIDER_AUTO)
            .then(|| format!("The settings limit the search to {label}. "))
    }

    // ------------------------------------------------------------- changes ---

    /// Reads the figures and refreshes them from then on.
    fn follow(&self, cx: &mut Context<Self>) {
        let (client, request) = (self.client.clone(), self.request);
        let (detection, slots) = (self.detection.clone(), self.slots.clone());
        cx.start("figures", move |out| {
            follow(client, request, detection, slots, out)
        });
    }

    fn clear(&mut self) {
        self.figures = None;
        self.problem = None;
    }

    fn start_over(&mut self, cx: &mut Context<Self>) {
        self.detection = None;
        self.request.round += 1;
        self.follow(cx);
    }

    fn found(&mut self, detection: Detection) {
        match &detection {
            Detection::Off => self.clear(),
            Detection::Failed(e) => self.problem = Some(e.clone()),
            Detection::NotDetected => {
                self.problem = Some("The cost source is no longer there.".to_string());
            }
            Detection::Detected { .. } => {
                // Next to figures the problem explains their age, so it stays
                // until newer ones arrive.
                if self.figures.is_none() && !is_there(self.detection.as_ref()) {
                    self.problem = None;
                }
            }
        }
        self.detection = Some(detection);
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        cx.stop("settings");
        if self.settings.take().is_some() {
            cx.request(SettingsClosed);
        }
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.settings else { return };
        let Ok(rates) = form.rates.parse() else {
            return;
        };
        let provider = form.provider.to_string();
        // Before the search, which goes by it.
        cx.save(move || save_settings(provider, rates));
        // Other settings can mean another source or other prices.
        self.clear();
        self.start_over(cx);
        self.close_settings(cx);
    }
}

/// The table with the costs, the largest first.
fn load_grid() -> Grid {
    let columns = Column::ALL.into_iter().map(|column| match column {
        Column::Namespace => grid::Column {
            is_needed: true,
            takes_rest: true,
            ..grid::Column::new(column.label())
        },
        // It has a bar.
        Column::Efficiency => grid::Column::number(column.label()).at_least(190.0),
        _ => grid::Column::number(column.label()).at_least(110.0),
    });
    let mut grid = Grid::load("cost", columns.collect());
    grid.sort_by(Column::Total.label(), false);
    grid
}

fn is_there(detection: Option<&Detection>) -> bool {
    matches!(detection, Some(Detection::Detected { .. }))
}

impl Model for CostPage {
    type Message = CostMessage;
    type Request = SettingsClosed;

    fn start(&mut self, cx: &mut Context<Self>) {
        self.follow(cx);
    }

    fn update(&mut self, message: CostMessage, cx: &mut Context<Self>) {
        use CostMessage as M;
        self.outdated |= !matches!(
            message,
            M::OpenSettings | M::SettingsRead(_) | M::CloseSettings | M::Provider(_) | M::Rate(..)
        );
        match message {
            M::Window(window) => {
                if self.request.window != window {
                    self.request.window = window;
                    self.clear();
                    self.follow(cx);
                }
            }
            M::IncludeIdle(on) => self.include_idle = on,
            M::Grid(message) => {
                self.grid.update(message, cx);
            }
            M::Retry => {
                // With figures on screen the problem still explains their age.
                if self.figures.is_none() {
                    self.problem = None;
                }
                self.start_over(cx);
            }

            M::OpenSettings => cx.start("settings", |out| async move {
                out.send(M::SettingsRead(settings::load_cost()));
            }),
            M::SettingsRead(saved) => self.settings = Some(SettingsForm::new(&saved)),
            M::CloseSettings => self.close_settings(cx),
            M::Provider(id) => {
                if let Some(form) = &mut self.settings {
                    form.provider = known_provider(&id);
                }
            }
            M::Rate(rate, text) => {
                if let Some(form) = &mut self.settings {
                    *rate.of(&mut form.rates) = text;
                }
            }
            M::SaveSettings => self.save_settings(cx),

            // A result can still arrive for the previous request.
            M::Found(request, ..) | M::Read(request, _) if request != self.request => {}
            M::Found(_, provider, detection) => {
                self.provider = provider;
                self.found(detection);
            }
            M::Read(_, Ok(figures)) => {
                self.slots = figures.slots.clone();
                self.figures = Some(*figures);
                self.problem = None;
            }
            M::Read(_, Err(problem)) => self.problem = Some(problem),
        }
    }

    fn settle(&mut self) {
        if std::mem::take(&mut self.outdated) {
            let shown = match self.view() {
                View::Figures(figures) => Some(Shown::new(figures, self.include_idle, self.sort())),
                View::Looking
                | View::Off
                | View::CheckFailed(_)
                | View::NoSource
                | View::Loading
                | View::ReadFailed(_)
                | View::NoCost(_) => None,
            };
            for row in shown.iter().flat_map(|shown| &shown.rows) {
                let cells = Column::ALL.map(|column| match column {
                    Column::Namespace => namespace_label(&row.namespace).to_string(),
                    Column::Cpu => fmt_usd(row.cpu_cost),
                    Column::Memory => fmt_usd(row.ram_cost),
                    Column::Storage => fmt_usd(row.pv_cost),
                    Column::Network => fmt_usd(row.network_cost),
                    Column::Total => fmt_usd(row.total_cost),
                    Column::Efficiency => String::new(),
                });
                self.grid
                    .measure(cells.iter().map(|text| (text.as_str(), false)));
            }
            self.shown = shown;
        }
    }
}

/// Counts the failed refreshes of a source.
#[derive(Default)]
struct Failures(u32);

impl Failures {
    /// How long to wait after a refresh, and whether to look for the source
    /// again after that.
    fn after(&mut self, ok: bool, window: &str) -> (Duration, bool) {
        if ok {
            self.0 = 0;
            return (refresh_after(window), false);
        }
        self.0 += 1;
        (RETRY, self.0.is_multiple_of(FAILURES_BEFORE_SEARCH))
    }
}

/// Looks for a source if none is known, and reads its figures again and again
/// until it is cancelled.
async fn follow(
    client: kube::Client,
    request: Request,
    detection: Option<Detection>,
    mut slots: Slots,
    out: Out<CostMessage>,
) {
    let mut source = detection.filter(|found| is_there(Some(found)));
    let mut failures = Failures::default();
    loop {
        if source.is_none() {
            let provider = settings::load_cost().provider;
            let found = cost::detect_source(&client, &provider).await;
            out.send(CostMessage::Found(request, provider, found.clone()));
            if found == Detection::Off {
                return;
            }
            source = Some(found).filter(|found| is_there(Some(found)));
        }
        let mut pause = RETRY;
        if let Some(found) = source.clone() {
            let read = fetch(&client, found, request.window, &slots).await;
            let (wait, search) = failures.after(read.is_ok(), request.window);
            if let Ok(figures) = &read {
                slots = figures.slots.clone();
            }
            out.send(CostMessage::Read(
                request,
                read.map(Box::new).map_err(|e| format!("{e:#}")),
            ));
            if search {
                source = None;
            }
            pause = wait;
        }
        tokio::time::sleep(pause).await;
    }
}

#[cfg(test)]
mod tests {
    use podscope_observability::cost::IDLE;

    use super::*;
    use crate::cost_view::Series;
    use crate::test_support::{conn, cost_figures};

    fn detected() -> Detection {
        Detection::Detected {
            provider_id: "opencost".to_string(),
            display_name: "OpenCost".to_string(),
            handle: None,
            measured: true,
        }
    }

    /// Sends a message and returns what was started.
    fn send(page: &mut CostPage, message: CostMessage) -> Vec<&'static str> {
        let mut cx = Context::default();
        page.update(message, &mut cx);
        page.settle();
        cx.started()
    }

    fn found(page: &mut CostPage, detection: Detection) {
        let message = CostMessage::Found(page.request, "auto".into(), detection);
        send(page, message);
    }

    fn read(page: &mut CostPage, result: Result<Figures, &str>) {
        let result = result.map(Box::new).map_err(String::from);
        let message = CostMessage::Read(page.request, result);
        send(page, message);
    }

    fn open() -> CostPage {
        let mut page = CostPage::new(conn().client);
        let mut cx = Context::default();
        page.start(&mut cx);
        assert_eq!(cx.started(), ["figures"]);
        page
    }

    /// The page with the costs of two namespaces and of idle capacity.
    fn with_figures() -> CostPage {
        let mut page = open();
        found(&mut page, detected());
        read(&mut page, Ok(cost_figures("24h", COSTS)));
        page
    }

    const COSTS: &[(&str, f64)] = &[("shop", 6.0), (IDLE, 4.0), ("infra", 2.0)];

    fn names(page: &CostPage) -> Vec<&str> {
        let rows = page.shown().unwrap().rows.iter();
        rows.map(|row| row.namespace.as_str()).collect()
    }

    #[test]
    fn a_source_is_looked_for_and_then_read() {
        let mut page = open();
        assert_eq!(page.view(), View::Looking);
        assert!(page.searching());
        found(&mut page, detected());
        assert_eq!(page.view(), View::Loading);
        read(&mut page, Ok(cost_figures("24h", COSTS)));
        assert!(matches!(page.view(), View::Figures(_)));
        assert_eq!(names(&page), ["shop", "infra"]);
        assert_eq!(page.stale(), None);
    }

    #[test]
    fn a_cluster_without_a_source_is_no_error() {
        let mut page = open();
        found(&mut page, Detection::NotDetected);
        assert_eq!(page.view(), View::NoSource);
        assert_eq!(page.limited_text(), None);
        let message = CostMessage::Found(page.request, "opencost".into(), Detection::NotDetected);
        send(&mut page, message);
        assert_eq!(
            page.limited_text().as_deref(),
            Some("The settings limit the search to OpenCost. ")
        );
        // It can be installed later.
        found(&mut page, detected());
        assert_eq!(page.view(), View::Loading);
    }

    #[test]
    fn figures_stay_while_the_source_has_problems() {
        let mut page = with_figures();
        read(&mut page, Err("timeout"));
        assert!(matches!(page.view(), View::Figures(_)));
        let (title, problem) = page.stale().unwrap();
        assert_eq!(
            title,
            "Refresh failed. These figures are less than a minute old."
        );
        assert_eq!(problem, "timeout");
        // Finding the source again does not make them younger.
        assert_eq!(send(&mut page, CostMessage::Retry), ["figures"]);
        assert!(page.searching() && page.shown().is_some());
        found(&mut page, detected());
        assert_eq!(page.stale().unwrap().1, "timeout");
        found(&mut page, Detection::NotDetected);
        assert_eq!(
            page.stale().unwrap().1,
            "The cost source is no longer there."
        );
        read(&mut page, Ok(cost_figures("24h", COSTS)));
        assert_eq!(page.stale(), None);
    }

    #[test]
    fn a_source_that_never_answered_keeps_its_error_until_it_does() {
        let mut page = open();
        found(&mut page, detected());
        read(&mut page, Err("down"));
        assert_eq!(page.view(), View::ReadFailed("down"));
        found(&mut page, detected());
        assert_eq!(page.view(), View::ReadFailed("down"));
        send(&mut page, CostMessage::Retry);
        assert_eq!(page.view(), View::Looking);
        found(&mut page, detected());
        assert_eq!(page.view(), View::Loading);
    }

    #[test]
    fn another_period_starts_over_with_the_same_source_and_colors() {
        let mut page = with_figures();
        assert!(send(&mut page, CostMessage::Window("24h")).is_empty());
        let before = page.request;
        assert_eq!(send(&mut page, CostMessage::Window("7d")), ["figures"]);
        assert_eq!(page.view(), View::Loading);
        assert!(page.shown().is_none() && !page.searching());
        assert!(page.slots.contains(&Some("shop".to_string())));
        // What was on its way for the other period comes too late.
        let late = Ok(Box::new(cost_figures("24h", COSTS)));
        send(&mut page, CostMessage::Read(before, late));
        assert_eq!(page.view(), View::Loading);
        read(&mut page, Ok(cost_figures("7d", COSTS)));
        assert!(matches!(page.view(), View::Figures(_)));
    }

    #[test]
    fn idle_capacity_and_the_order_are_up_to_the_user() {
        let mut page = with_figures();
        send(&mut page, CostMessage::IncludeIdle(true));
        assert_eq!(names(&page), ["shop", IDLE, "infra"]);
        let shown = page.shown().unwrap();
        assert_eq!(shown.stats.total, "$12.00");
        let series: Vec<_> = shown.chart.entries.iter().map(|e| e.series).collect();
        assert_eq!(series, [Series::Named(0), Series::Named(1), Series::Idle]);
        let sort =
            |column: Column| CostMessage::Grid(GridMessage::Sort(column.label().to_string()));
        send(&mut page, sort(Column::Total));
        assert_eq!(names(&page), ["infra", IDLE, "shop"]);
        send(&mut page, CostMessage::IncludeIdle(false));
        assert_eq!(names(&page), ["infra", "shop"]);
        // Costs start with the largest, and names with A.
        send(&mut page, sort(Column::Cpu));
        assert_eq!(names(&page), ["shop", "infra"]);
        send(&mut page, sort(Column::Namespace));
        assert_eq!(names(&page), ["infra", "shop"]);
    }

    #[test]
    fn turned_off_means_no_figures() {
        let mut page = with_figures();
        found(&mut page, Detection::Off);
        assert_eq!(page.view(), View::Off);
        assert!(page.shown().is_none());
    }

    #[test]
    fn settings_are_checked_before_they_are_saved() {
        let mut page = with_figures();
        assert_eq!(send(&mut page, CostMessage::OpenSettings), ["settings"]);
        let mut saved = CostSettings::new();
        saved.provider = "gone".into();
        saved.rates.cpu_per_core_hour = Some(0.05);
        send(&mut page, CostMessage::SettingsRead(saved));
        let form = page.settings.as_ref().unwrap();
        assert_eq!(form.provider, PROVIDER_AUTO);
        assert_eq!((form.text(Rate::Cpu), form.text(Rate::Gpu)), ("0.05", ""));
        assert!(form.can_save());

        let discount = |text: &str| CostMessage::Rate(Rate::SpotDiscount, text.into());
        send(&mut page, discount("2"));
        let form = page.settings.as_ref().unwrap();
        assert!(form.error(Rate::SpotDiscount).is_some() && !form.can_save());
        assert!(send(&mut page, CostMessage::SaveSettings).is_empty());
        assert!(page.settings.is_some());

        send(&mut page, discount("0.6"));
        send(&mut page, CostMessage::Provider("estimated".into()));
        assert_eq!(page.settings.as_ref().unwrap().provider, "estimated");
        // Nothing runs the effects here, so nothing is written.
        let mut cx = Context::default();
        page.update(CostMessage::SaveSettings, &mut cx);
        assert_eq!(cx.started(), ["figures"]);
        assert_eq!(cx.take_requests(), [SettingsClosed]);
        assert!(page.settings.is_none());
        assert_eq!(page.view(), View::Looking);
    }

    #[test]
    fn closing_the_settings_changes_nothing() {
        let mut page = with_figures();
        send(&mut page, CostMessage::SettingsRead(CostSettings::new()));
        assert!(send(&mut page, CostMessage::CloseSettings).is_empty());
        assert!(page.settings.is_none() && page.shown().is_some());
    }

    #[test]
    fn every_price_has_a_default_that_is_valid() {
        let mut form = SettingsForm::new(&CostSettings::new());
        for rate in Rate::ALL {
            *rate.of(&mut form.rates) = rate.default_text();
            assert_eq!(form.error(rate), None, "{}", rate.label());
        }
        assert!(form.can_save());
    }

    #[test]
    fn a_source_that_keeps_failing_is_looked_for_again() {
        let mut failures = Failures::default();
        let mut after = |ok| failures.after(ok, "24h");
        assert_eq!(after(true), (Duration::from_secs(300), false));
        assert_eq!(after(false), (RETRY, false));
        assert_eq!(after(false), (RETRY, false));
        assert_eq!(after(false), (RETRY, true));
        assert_eq!(after(true).0, Duration::from_secs(300));
        assert_eq!(after(false), (RETRY, false));
    }
}
