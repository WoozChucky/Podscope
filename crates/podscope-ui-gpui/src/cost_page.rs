//! The page with what the cluster costs, drawn from
//! [`podscope_core::cost_page`].

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{ActiveTheme, ElementExt, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::cost_page::{
    retry_text, CostMessage as M, CostPage as Model, SettingsClosed, Shown, CHANGE_SETTINGS,
    CHECK_FAILED, COST_SETTINGS, EFFICIENCY_HINT, ESTIMATE_SOURCE, INCLUDE_IDLE, INSTALL, LOOKING,
    LOOKS_AGAIN, MEASURED_SOURCE, NO_COSTS, NO_NAMESPACES, NO_SOURCE, NO_SOURCE_HINT, OFF,
    OFF_HINT, OPEN_SETTINGS, PERIOD, READ_FAILED, TABLE_TITLE,
};
use podscope_core::cost_view::{
    efficiency_detail, efficiency_note, efficiency_text, fmt_if_measured, fmt_usd, is_over,
    namespace_label, no_cost_text, reading_text, refresh_text, totals_note, window_label, Column,
    Figures, Sort, View, INSTALL_URL, OVER_MARK, OVER_REQUESTS,
};
use podscope_core::k8s::ClusterConn;
use podscope_core::page::Page;
use podscope_observability::cost::{estimate, NamespaceCost, WINDOWS};

use crate::cost_chart::{self, OnRead};
use crate::cost_settings::SettingsDialog;
use crate::dialogs::FocusBefore;
use crate::overview::{columns, section_title, SIDE};
use crate::part::Part;
use crate::theme::colors;
use crate::widgets::{
    button, column, focus_line, hint, loading, meta, row, selectable, title, toolbar, Secondary,
};

pub type Cost = Entity<Part<Model>>;

const ROW_HEIGHT: Pixels = px(33.0);

/// One line of the page with figures. Only those in view are drawn, because a
/// cluster can have thousands of namespaces.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Line {
    /// Everything above the table.
    Summary,
    Header,
    Row(usize),
    Notes,
}

/// The lines besides the rows of the table.
const AROUND_ROWS: usize = 3;

impl Line {
    fn at(place: usize, rows: usize) -> Self {
        match place {
            0 => Self::Summary,
            1 => Self::Header,
            _ if place < rows + 2 => Self::Row(place - 2),
            _ => Self::Notes,
        }
    }
}

pub struct CostPage {
    cost: Cost,
    lines: ListState,
    /// How wide the lines were drawn last.
    lines_width: Rc<Cell<Pixels>>,
    chart: FocusHandle,
    /// The part of the chart that is being read.
    read: Option<usize>,
    /// The room for the cards, which decides how many are in a row.
    width: Pixels,
    settings: Option<Entity<SettingsDialog>>,
    before_dialog: FocusBefore,
    _subscriptions: [Subscription; 3],
}

impl CostPage {
    pub fn new(conn: ClusterConn, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The dialog gives the focus back by itself.
        let on_request = |_: &mut _, SettingsClosed, _: &mut Context<_>| {};
        let cost = cx.new(|cx| Part::new(Model::new(conn.client), on_request, cx));
        let chart = cx.focus_handle().tab_stop(true);
        Self {
            _subscriptions: [
                cx.observe_in(&cost, window, Self::cost_changed),
                cx.on_focus(&chart, window, |this, _, cx| this.start_reading(cx)),
                cx.on_blur(&chart, window, |this, _, cx| this.read(None, cx)),
            ],
            cost,
            lines: ListState::new(AROUND_ROWS, ListAlignment::Top, px(200.0)),
            lines_width: Rc::default(),
            chart,
            read: None,
            width: px(0.0),
            settings: None,
            before_dialog: FocusBefore::default(),
        }
    }

    #[cfg(test)]
    pub fn cost(&self) -> Cost {
        self.cost.clone()
    }

    #[cfg(test)]
    pub fn reading(&self) -> Option<usize> {
        self.read
    }

    fn cost_changed(&mut self, cost: Cost, window: &mut Window, cx: &mut Context<Self>) {
        let model = cost.read(cx).model();
        let has_dialog = model.settings.is_some();
        let shown = model.shown();
        if shown.is_none() {
            // Another chart is read from its start.
            self.read = None;
        }
        let count = shown.map_or(0, |shown| shown.rows.len()) + AROUND_ROWS;
        if count != self.lines.item_count() {
            let top = self.lines.logical_scroll_top();
            self.lines.reset_with_uniform_height(count, ROW_HEIGHT);
            self.lines.scroll_to(top);
        }
        self.before_dialog.follow(has_dialog, window, cx);
        if !has_dialog {
            self.settings = None;
        } else if self.settings.is_none() {
            self.settings = Some(cx.new(|cx| SettingsDialog::new(cost, window, cx)));
        }
        cx.notify();
    }

    /// Tells the page when something is clicked.
    fn sends<E: ?Sized + 'static>(
        &self,
        message: impl Fn(&E) -> M + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let cost = self.cost.clone();
        move |event, _, cx| cost.update(cx, |cost, cx| cost.send(message(event), cx))
    }

    // ------------------------------------------------------------ chart ---

    /// The user reads a part of the chart, or leaves it.
    fn read(&mut self, at: Option<usize>, cx: &mut Context<Self>) {
        if self.read != at {
            self.read = at;
            cx.notify();
        }
    }

    /// The keys start at the latest costs.
    fn start_reading(&mut self, cx: &mut Context<Self>) {
        let shown = self.cost.read(cx).model().shown();
        let count = shown.map_or(0, |shown| shown.chart.columns.len());
        if self.read.is_none() {
            self.read(count.checked_sub(1), cx);
        }
    }

    // ---------------------------------------------------------- toolbar ---

    fn toolbar(&self, model: &Model, cx: &Context<Self>) -> impl IntoElement {
        let window = model.window();
        let windows = WINDOWS.into_iter().map(|name| {
            let is_shown = name == window;
            let button = button(name, window_label(name).to_string()).toggled(is_shown);
            let button = match is_shown {
                true => button.primary(),
                false => button.secondary(),
            };
            button.on_click(self.sends(move |_| M::Window(name)))
        });
        toolbar(cx)
            .child(title(Page::CostMonitoring.title(), cx))
            .child(
                row()
                    .id("windows")
                    .role(Role::Group)
                    .aria_label(PERIOD)
                    .gap(px(4.0))
                    .children(windows),
            )
            .child(
                Checkbox::new("include-idle")
                    .small()
                    .label(INCLUDE_IDLE)
                    .checked(model.include_idle())
                    .on_change(self.sends(|on: &bool| M::IncludeIdle(*on))),
            )
            .child(div().flex_1())
            .child(meta(refresh_text(window), cx))
            .child(
                button("settings", COST_SETTINGS)
                    .secondary()
                    .on_click(self.sends(|_| M::OpenSettings)),
            )
    }

    // ---------------------------------------------------------- notices ---

    fn retry(&self, model: &Model) -> Button {
        let searching = model.searching();
        button("retry", retry_text(searching))
            .secondary_if(!searching)
            .on_click(self.sends(|_| M::Retry))
    }

    /// Shown above figures that could not be refreshed.
    fn stale(&self, model: &Model, cx: &App) -> Option<impl IntoElement> {
        let (title, error) = model.stale()?;
        let p = colors(cx);
        let text = column()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .child(selectable("stale-title", title.clone())),
            )
            .child(selectable("stale-error", error.to_string()));
        let band = row()
            .id("stale")
            .test_support()
            .role(Role::Status)
            .aria_label(format!("{title} {error}"))
            .flex_none()
            .gap(px(16.0))
            .mx(px(SIDE))
            .mt(px(12.0))
            .px(px(14.0))
            .py(px(8.0))
            .border_1()
            .border_l_3()
            .border_color(rgba(p.warning))
            .rounded(cx.theme().radius)
            .bg(rgba(p.bg_warn_tint))
            .text_size(px(13.0))
            .text_color(rgba(p.warning));
        Some(band.child(text).child(self.retry(model)))
    }

    fn no_source(&self, model: &Model, cx: &App) -> Div {
        let limited = model.limited_text().map(|text| {
            let change = button("change-settings", CHANGE_SETTINGS).link().p_0();
            row()
                .flex_wrap()
                .child(text.trim_end().to_string())
                .child(div().w(px(4.0)))
                .child(change.on_click(self.sends(|_| M::OpenSettings)))
        });
        let install = button("install", INSTALL).link().p_0().tooltip(INSTALL_URL);
        let install = install.on_click(|_, _, cx| cx.open_url(INSTALL_URL));
        notice(NO_SOURCE, cx)
            .children(limited)
            .child(NO_SOURCE_HINT)
            .child(
                column()
                    .gap(px(4.0))
                    .child(bullet(strong_start(MEASURED_SOURCE, cx)).child(install))
                    .child(bullet(strong_start(ESTIMATE_SOURCE, cx))),
            )
            .child(LOOKS_AGAIN)
            .child(self.retry(model))
    }

    fn failed(&self, title: &'static str, error: &str, model: &Model, cx: &App) -> Div {
        let error = div()
            .id("error")
            .test_support()
            .role(Role::Alert)
            .aria_label(error.to_string())
            .text_color(rgba(colors(cx).error_text))
            .child(selectable("error-text", error.to_string()));
        notice(title, cx).child(error).child(self.retry(model))
    }

    /// What there is to see while there are no figures.
    fn without_figures(&self, model: &Model, cx: &App) -> AnyElement {
        let window = model.window();
        let content = match model.view() {
            View::Looking => loading(LOOKING, cx).into_any_element(),
            View::Loading => loading(reading_text(window), cx).into_any_element(),
            View::Off => notice(OFF, cx)
                .child(OFF_HINT)
                .child(
                    button("open-settings", OPEN_SETTINGS)
                        .primary()
                        .on_click(self.sends(|_| M::OpenSettings)),
                )
                .into_any_element(),
            View::NoSource => self.no_source(model, cx).into_any_element(),
            View::CheckFailed(error) => {
                let failed = self.failed(CHECK_FAILED, error, model, cx);
                failed.into_any_element()
            }
            View::ReadFailed(error) => {
                let failed = self.failed(READ_FAILED, error, model, cx);
                failed.into_any_element()
            }
            View::NoCost(figures) => column()
                .children(self.stale(model, cx))
                .child(notice(NO_COSTS, cx).child(no_cost_text(figures, window)))
                .into_any_element(),
            // The lines show these.
            View::Figures(_) => div().into_any_element(),
        };
        div()
            .id("content")
            .size_full()
            .overflow_y_scroll()
            .child(content)
            .into_any_element()
    }

    // ---------------------------------------------------------- figures ---

    fn stats(&self, figures: &Figures, shown: &Shown, cx: &App) -> impl IntoElement {
        let stats = &shown.stats;
        let text = |label, value: &str, note: &str| stat(label, value.to_string(), note, cx);
        let efficiency = |label, value: Option<f64>| {
            let is_over = value.is_some_and(is_over);
            stat(label, efficiency_text(value), efficiency_note(value), cx)
                .when(is_over, |this| this.tooltip(hint(OVER_REQUESTS)))
        };
        let namespaces = stats.namespaces.to_string();
        div()
            .grid()
            .grid_cols(columns(self.width, 170.0, 10.0).min(6))
            .gap(px(10.0))
            .px(px(SIDE))
            .pt(px(12.0))
            .pb(px(16.0))
            .child(text("Total cost", &stats.total, &stats.total_note))
            .child(text("Idle cost", &stats.idle, &stats.idle_note))
            .child(efficiency("CPU efficiency", stats.cpu_efficiency))
            .child(efficiency("Memory efficiency", stats.memory_efficiency))
            .child(text("Namespaces", &namespaces, "With recorded costs"))
            .child(text("Source", &figures.source, stats.kind))
    }

    /// Everything above the table.
    fn summary(
        &self,
        model: &Model,
        figures: &Figures,
        shown: &Shown,
        cx: &Context<Self>,
    ) -> AnyElement {
        let page = cx.weak_entity();
        let on_read: OnRead = Rc::new(move |at, _, cx| {
            // The page can be gone by then.
            let _ = page.update(cx, |page, cx| page.read(at, cx));
        });
        let chart = cost_chart::draw(
            &shown.chart,
            &figures.trend,
            self.read,
            &self.chart,
            &on_read,
            cx,
        );
        column()
            .w_full()
            .children(self.stale(model, cx))
            .when(!figures.measured, |this| this.child(estimate_note(cx)))
            .child(self.stats(figures, shown, cx))
            .child(chart)
            .child(section_title(TABLE_TITLE, cx))
            .into_any_element()
    }

    // ------------------------------------------------------------ table ---

    fn header(&self, sort: Sort, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let heads = Column::ALL.into_iter().map(|column| {
            let label = column.label();
            let is_name = column == Column::Namespace;
            let arrow = div().w(px(14.0)).text_center().text_size(px(9.0));
            let arrow = arrow.child(sort.arrow(column));
            let text = label.to_uppercase();
            let order = match (sort.column == column, sort.descending) {
                (false, _) => label.to_string(),
                (true, true) => format!("{label}, descending"),
                (true, false) => format!("{label}, ascending"),
            };
            let button = row()
                .id(label)
                .test_support()
                .role(Role::ColumnHeader)
                .aria_label(order)
                .tab_index(0)
                .cursor_pointer()
                .hover(|style| style.text_color(rgba(p.text_accent)))
                .focus_visible(|style| style.shadow(focus_line(p)))
                .on_click(self.sends(move |_| M::Sort(column)));
            // Numbers end at the right edge, so their label does too.
            let button = match is_name {
                true => button.child(text).child(arrow),
                false => button.child(arrow).child(text),
            };
            cell(column).child(match is_name {
                true => row().child(button),
                false => row().justify_end().child(button),
            })
        });
        row()
            .id("header")
            .role(Role::Row)
            .w_full()
            .h(px(34.0))
            .pr(px(SIDE))
            .bg(rgba(p.bg_primary))
            .border_b_1()
            .border_color(rgba(p.border))
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgba(p.text_secondary))
            .children(heads)
    }

    fn line(&self, place: usize, cx: &Context<Self>) -> AnyElement {
        let model = self.cost.read(cx).model();
        let (View::Figures(figures), Some(shown)) = (model.view(), model.shown()) else {
            return div().into_any_element();
        };
        match Line::at(place, shown.rows.len()) {
            Line::Summary => self.summary(model, figures, shown, cx),
            Line::Header => self.header(model.sort(), cx).into_any_element(),
            Line::Row(index) => match shown.rows.get(index) {
                Some(row) => table_row(index, row, figures.measured, cx).into_any_element(),
                None => div().into_any_element(),
            },
            Line::Notes => notes(shown, figures.measured, cx).into_any_element(),
        }
    }

    /// The header of the table while its rows are scrolled through.
    fn sticky_header(&self, model: &Model, cx: &App) -> Option<impl IntoElement> {
        let top = self.lines.logical_scroll_top();
        let rows = model.shown()?.rows.len();
        let is_past = match Line::at(top.item_ix, rows) {
            Line::Summary | Line::Notes => false,
            Line::Header => top.offset_in_item > px(0.0),
            Line::Row(_) => true,
        };
        let header = is_past.then(|| self.header(model.sort(), cx))?;
        let place = div().id("sticky").occlude().absolute();
        Some(place.top_0().left_0().right_0().child(header))
    }

    /// The page with figures, line by line.
    fn figures(&self, cx: &Context<Self>) -> impl IntoElement {
        let draw = cx.processor(|this, place, _, cx| this.line(place, cx));
        let (lines, last_width) = (self.lines.clone(), self.lines_width.clone());
        div()
            .id("costs")
            .test_support()
            .size_full()
            .child(list(self.lines.clone(), draw).size_full())
            .on_prepaint(move |bounds, _, _| {
                // With another width the list forgets how high the lines are
                // that were not drawn yet, and could not be scrolled to them.
                if last_width.replace(bounds.size.width) != bounds.size.width {
                    let _ = lines.clone().with_uniform_item_height(ROW_HEIGHT);
                }
            })
    }

    /// Takes over how wide the page is, which is only known when it is drawn.
    fn measured(&mut self, width: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        if self.width == width {
            return;
        }
        self.width = width;
        let page = cx.weak_entity();
        // It cannot be drawn again in the middle of this.
        window.on_next_frame(move |_, cx| {
            let _ = page.update(cx, |_, cx| cx.notify());
        });
    }
}

// ------------------------------------------------------------- pieces ---

/// A frame with a title for what there is to say instead of figures.
fn notice(title: &'static str, cx: &App) -> Div {
    let p = colors(cx);
    column()
        .items_start()
        .gap(px(8.0))
        .max_w(px(640.0))
        .mx(px(SIDE))
        .my(px(24.0))
        .px(px(20.0))
        .py(px(16.0))
        .bg(rgba(p.bg_main))
        .border_1()
        .border_color(rgba(p.border))
        .rounded(cx.theme().radius)
        .text_size(px(13.0))
        .line_height(relative(1.5))
        .child(
            div()
                .id("notice")
                .test_support()
                .role(Role::Status)
                .aria_label(title)
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgba(p.text_accent))
                .child(title),
        )
}

/// Text of which the first part stands out.
fn strong_start((strong, rest): (&str, &str), cx: &App) -> StyledText {
    let style = HighlightStyle {
        color: Some(rgba(colors(cx).text_accent).into()),
        font_weight: Some(FontWeight::BOLD),
        ..HighlightStyle::default()
    };
    StyledText::new(format!("{strong}{}", rest.trim_end()))
        .with_highlights([(0..strong.len(), style)])
}

fn bullet(text: StyledText) -> Div {
    let line = row().flex_wrap().gap(px(4.0)).pl(px(8.0));
    line.child(div().w(px(8.0)).child("•"))
        .child(div().max_w(px(560.0)).child(text))
}

fn estimate_note(cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let qualifier = format!("{}.", estimate::QUALIFIER);
    let rest = format!(" {}", estimate::EXPLANATION);
    div()
        .id("estimate")
        .test_support()
        .role(Role::Note)
        .aria_label(format!("{qualifier}{rest}"))
        .mx(px(SIDE))
        .mt(px(12.0))
        .px(px(14.0))
        .py(px(8.0))
        .border_1()
        .border_color(rgba(p.border))
        .rounded(cx.theme().radius)
        .text_size(px(12.5))
        .line_height(relative(1.5))
        .text_color(rgba(p.text_secondary))
        .child(strong_start((&qualifier, &rest), cx))
}

fn stat(
    label: &'static str,
    value: String,
    note: &str,
    cx: &App,
) -> impl StatefulInteractiveElement + FluentBuilder + IntoElement + use<> {
    let p = colors(cx);
    let color = match value.starts_with(OVER_MARK) {
        true => p.warning,
        false => p.text_accent,
    };
    column()
        .id(label)
        .test_support()
        .role(Role::Group)
        .aria_label(format!("{label}: {value}. {note}"))
        .min_w_0()
        .gap(px(2.0))
        .px(px(14.0))
        .py(px(10.0))
        .bg(rgba(p.bg_main))
        .border_1()
        .border_color(rgba(p.border))
        .rounded(cx.theme().radius)
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgba(p.text_secondary))
                .child(label),
        )
        .child(
            div()
                .text_size(px(22.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgba(color))
                .child(selectable("value", value)),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(rgba(p.text_dimmed))
                .child(note.to_string()),
        )
}

/// An efficiency, marked with more than color when it is over 100%.
pub fn efficiency(value: Option<f64>, cx: &App) -> Div {
    let p = colors(cx);
    let color = match value {
        Some(value) if is_over(value) => Some(p.warning),
        Some(_) => None,
        None => Some(p.text_dimmed),
    };
    let text = div().child(efficiency_text(value));
    text.when_some(color, |this, color| this.text_color(rgba(color)))
}

fn cell(column: Column) -> Div {
    let cell = div().flex_1().min_w_0().px(px(12.0)).truncate();
    match column {
        Column::Namespace => cell.flex_grow(2.0),
        Column::Cpu
        | Column::Memory
        | Column::Storage
        | Column::Network
        | Column::Total
        | Column::Efficiency => cell.text_right(),
    }
}

fn table_row(place: usize, cost: &NamespaceCost, measured: bool, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let name = namespace_label(&cost.namespace).to_string();
    let total = fmt_usd(cost.total_cost);
    let label = format!(
        "{name}: total {total}, efficiency {}",
        efficiency_text(cost.efficiency)
    );
    let detail =
        (!cost.is_idle).then(|| efficiency_detail(cost.cpu_efficiency, cost.ram_efficiency));
    let cells = Column::ALL.into_iter().map(|column| {
        let cell = cell(column);
        let cell = match column {
            Column::Namespace => cell
                .when(cost.is_idle, |this| this.text_color(rgba(p.text_dimmed)))
                .child(name.clone()),
            Column::Cpu => cell.child(fmt_usd(cost.cpu_cost)),
            Column::Memory => cell.child(fmt_usd(cost.ram_cost)),
            Column::Storage => cell.child(fmt_if_measured(cost.pv_cost, measured)),
            Column::Network => cell.child(fmt_if_measured(cost.network_cost, measured)),
            Column::Total => cell
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgba(p.text_accent))
                .child(total.clone()),
            Column::Efficiency => cell.child(efficiency(cost.efficiency, cx)),
        };
        let tip = match column {
            Column::Namespace => Some(cost.namespace.clone()),
            Column::Efficiency => detail.clone(),
            Column::Cpu | Column::Memory | Column::Storage | Column::Network | Column::Total => {
                None
            }
        };
        cell.id(column.label())
            .role(Role::Cell)
            .when_some(tip, |this, tip| this.tooltip(hint(tip)))
    });
    row()
        .id(SharedString::from(format!("cost-{}", cost.namespace)))
        .test_support()
        .role(Role::Row)
        .aria_label(label)
        .aria_row_index(place)
        .w_full()
        // The scrollbar lies over the end of the row.
        .pr(px(SIDE))
        .h(ROW_HEIGHT)
        .border_b_1()
        .border_color(rgba(p.row_border))
        .when(place % 2 == 1, |this| this.bg(rgba(p.stripe)))
        .hover(|style| style.bg(rgba(p.hover)))
        .text_size(px(13.0))
        .children(cells)
}

/// What is to know about the table, below it.
fn notes(shown: &Shown, measured: bool, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let nothing = shown.rows.is_empty().then_some(NO_NAMESPACES);
    let over = shown.any_over().then(|| {
        let mark = HighlightStyle {
            color: Some(rgba(p.warning).into()),
            ..HighlightStyle::default()
        };
        let text = StyledText::new(format!("{OVER_MARK} {OVER_REQUESTS}"));
        text.with_highlights([(0..OVER_MARK.len(), mark)])
    });
    column()
        .gap(px(8.0))
        .px(px(SIDE))
        .pt(px(12.0))
        .pb(px(20.0))
        .text_size(px(12.0))
        .line_height(relative(1.5))
        .text_color(rgba(p.text_dimmed))
        .children(nothing)
        .children(over)
        .child(format!("{EFFICIENCY_HINT}{}", totals_note(measured)))
}

impl Render for CostPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.cost.read(cx).model();
        let body = match model.shown() {
            None => self.without_figures(model, cx),
            Some(_) => div()
                .size_full()
                .child(self.figures(cx))
                .children(self.sticky_header(model, cx))
                .child(Scrollbar::vertical(&self.lines))
                .into_any_element(),
        };
        let page = cx.weak_entity();
        column()
            .id("page")
            .relative()
            .size_full()
            .child(self.toolbar(model, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .on_prepaint(move |bounds, window, cx| {
                        let width = bounds.size.width;
                        // The page can be gone by then.
                        let _ = page.update(cx, |page, cx| page.measured(width, window, cx));
                    })
                    .child(body),
            )
            .children(self.settings.clone())
    }
}

#[cfg(test)]
mod tests {
    // Not all of it, because GPUI has a `test` of its own.
    use super::{Line, AROUND_ROWS};

    #[test]
    fn every_line_has_its_place() {
        let lines = |rows: usize| -> Vec<Line> {
            let places = 0..rows + AROUND_ROWS;
            places.map(|place| Line::at(place, rows)).collect()
        };
        assert_eq!(lines(0), [Line::Summary, Line::Header, Line::Notes]);
        assert_eq!(
            lines(2),
            [
                Line::Summary,
                Line::Header,
                Line::Row(0),
                Line::Row(1),
                Line::Notes
            ]
        );
    }
}
