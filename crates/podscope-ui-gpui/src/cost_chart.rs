//! The chart of the costs over time and its legend, with numbers from
//! [`podscope_core::cost_view`].

use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::cost_page::{chart_label, chart_title, LEGEND, NO_DATA, NO_TREND, UTC_NOTE};
use podscope_core::cost_view::{
    bucket_tick, efficiency_detail, fmt_percent, fmt_tick, fmt_usd, moved, stack, Chart, Entry,
    Readout, Segment, Series,
};
use podscope_core::theme::Palette;
use podscope_observability::cost::Trend;

use crate::charts::{key_of, percent};
use crate::cost_page::efficiency;
use crate::overview::{section_title, SIDE};
use crate::theme::colors;
use crate::widgets::{column, focus_line, hint, row};

const PLOT_HEIGHT: Pixels = px(220.0);
/// The room for the amounts beside the chart, and between them.
const AXIS_WIDTH: Pixels = px(66.0);
const BAR_WIDTH: Pixels = px(24.0);

/// Tells which part of the chart the user reads.
pub type OnRead = Rc<dyn Fn(Option<usize>, &mut Window, &mut App)>;

/// The chart with its title and its legend.
pub fn draw(
    chart: &Chart,
    trend: &Trend,
    read: Option<usize>,
    focus: &FocusHandle,
    on_read: &OnRead,
    cx: &App,
) -> impl IntoElement {
    let p = colors(cx);
    let content = match chart.columns.is_empty() {
        true => div()
            .text_size(px(13.0))
            .text_color(rgba(p.text_dimmed))
            .child(NO_TREND)
            .into_any_element(),
        false => plot_with_axes(chart, trend, read, focus, on_read, cx).into_any_element(),
    };
    let panel = div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap_x(px(28.0))
        .gap_y(px(16.0))
        .mx(px(SIDE))
        .mb(px(20.0))
        .px(px(16.0))
        .pt(px(18.0))
        .pb(px(12.0))
        .bg(rgba(p.bg_main))
        .border_1()
        .border_color(rgba(p.border))
        .rounded(cx.theme().radius)
        .child(
            div()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .flex_basis(px(460.0))
                .min_w_0()
                .child(content),
        )
        .child(legend(&chart.entries, cx));
    column()
        .child(section_title(&chart_title(chart), cx))
        .child(panel)
}

/// The color of a series. Idle capacity is striped, because it is not something
/// a workload used.
fn fill(series: Series, p: &Palette) -> Background {
    let named = [p.cost_1, p.cost_2, p.cost_3, p.cost_4, p.cost_5];
    match series {
        Series::Named(slot) => rgba(named[slot]).into(),
        Series::Other => rgba(p.cost_rest).into(),
        Series::Idle => pattern_slash(rgba(p.cost_rest), 2.0, 3.0),
    }
}

fn swatch(series: Series, p: &Palette) -> Div {
    let swatch = div().flex_none().size(px(10.0)).rounded(px(2.0));
    swatch.bg(fill(series, p))
}

fn plot_with_axes(
    chart: &Chart,
    trend: &Trend,
    read: Option<usize>,
    focus: &FocusHandle,
    on_read: &OnRead,
    cx: &App,
) -> impl IntoElement {
    let p = colors(cx);
    let step = chart.ticks[1];
    let amounts = chart.ticks.iter().map(|tick| {
        let label = div().absolute().right(px(8.0)).mb(px(-8.0));
        label
            .bottom(percent(tick / chart.top * 100.0))
            .text_size(px(11.0))
            .line_height(px(16.0))
            .whitespace_nowrap()
            .text_color(rgba(p.text_secondary))
            .child(fmt_tick(*tick, step))
    });
    let axis = div().relative().flex_none().w(AXIS_WIDTH).h_full();
    let note = div().text_size(px(11.0)).text_color(rgba(p.text_dimmed));
    column()
        .child(
            div()
                .flex()
                .h(PLOT_HEIGHT)
                // The times are below it.
                .mb(px(22.0))
                .child(axis.children(amounts))
                .child(plot(chart, trend, read, focus, on_read, cx)),
        )
        .child(note.ml(AXIS_WIDTH).child(UTC_NOTE))
}

/// The bars. It is a slider over time for screen readers, which then read out
/// the part that the arrow keys move to.
fn plot(
    chart: &Chart,
    trend: &Trend,
    read: Option<usize>,
    focus: &FocusHandle,
    on_read: &OnRead,
    cx: &App,
) -> impl IntoElement {
    let p = colors(cx);
    let count = chart.columns.len();
    // A refresh can bring fewer parts than were there before.
    let read = read.filter(|index| *index < count);
    let readout = read.map(|index| (index, chart.readout(trend, index)));
    let grid = chart.ticks.iter().map(|tick| {
        let line = div().absolute().left_0().right_0().h(px(1.0));
        line.bottom(percent(tick / chart.top * 100.0))
            .bg(rgba(p.border))
    });
    let slots = trend.buckets.iter().enumerate().map(|(index, bucket)| {
        let time = (index % chart.label_every == 0)
            .then(|| time_label(bucket_tick(bucket.started_at, &trend.step), p));
        let is_read = read == Some(index);
        let on_enter = on_read.clone();
        div()
            .id(("slot", index))
            .test_support()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .when(is_read, |this| this.bg(rgba(p.hover)))
            // Keys read values too, wherever the pointer rests.
            .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
            .on_hover(move |is_over, window, cx| {
                if *is_over {
                    on_enter(Some(index), window, cx);
                }
            })
            .child(bar(chart, index, is_read, p))
            .children(time)
    });
    let (on_key, on_leave) = (on_read.clone(), on_read.clone());
    div()
        .id("cost-plot")
        .test_support()
        .role(Role::Slider)
        .aria_label(chart_label(chart))
        .aria_min_numeric_value(1.0)
        .aria_max_numeric_value(count as f64)
        .aria_numeric_value((read.unwrap_or(count - 1) + 1) as f64)
        .when_some(readout.as_ref(), |this, (_, readout)| {
            this.aria_value(readout.text())
        })
        .track_focus(focus)
        .focus_visible(|style| style.shadow(focus_line(p)))
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .rounded(cx.theme().radius)
        .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
        .on_hover(move |is_over, window, cx| {
            if !is_over {
                on_leave(None, window, cx);
            }
        })
        .on_key_down(move |event, window, cx| {
            let key = key_of(&event.keystroke.key);
            if let Some(to) = key.and_then(|key| moved(read, &key, count)) {
                cx.stop_propagation();
                on_key(to, window, cx);
            }
        })
        .children(grid)
        .child(div().absolute().inset_0().flex().children(slots))
        .children(readout.map(|(index, readout)| tooltip(&readout, index, count, cx)))
}

/// The costs of one part of the period, on top of each other.
fn bar(chart: &Chart, index: usize, is_read: bool, p: &Palette) -> impl IntoElement {
    let segments = stack(&chart.columns[index], chart.top);
    let highest = segments.len().saturating_sub(1);
    let behind = if is_read { p.hover } else { p.bg_main };
    let segments = segments.into_iter().enumerate().map(|(place, segment)| {
        let Segment {
            entry,
            bottom,
            height,
        } = segment;
        let part = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(percent(bottom))
            .h(percent(height))
            .bg(fill(chart.entries[entry].series, p));
        match place == highest {
            true => part.min_h(px(1.0)).rounded_t(px(4.0)),
            // The border keeps the parts of a bar apart.
            false => part.border_t_2().border_color(rgba(behind)),
        }
    });
    let bar = div().relative().h_full().flex_1().max_w(BAR_WIDTH);
    let place = div().absolute().inset_0().flex().justify_center();
    place.px(px(1.0)).child(bar.children(segments))
}

/// When a part of the period starts, below its bar.
fn time_label(text: String, p: &Palette) -> impl IntoElement {
    div()
        .absolute()
        .top_full()
        .left(relative(0.5))
        .ml(px(-50.0))
        .w(px(100.0))
        .mt(px(5.0))
        .text_center()
        .text_size(px(11.0))
        .line_height(px(16.0))
        .whitespace_nowrap()
        .text_color(rgba(p.text_secondary))
        .child(text)
}

/// The exact costs, beside the bar on the side that has room. The slider has
/// the same as its value.
fn tooltip(readout: &Readout, index: usize, count: usize, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let share = |parts: usize| relative(parts as f32 / count as f32);
    let amount = |cost: f64| {
        let amount = div().flex_none().min_w(px(58.0)).text_right();
        amount
            .font_weight(FontWeight::BOLD)
            .text_color(rgba(p.text_accent))
            .child(fmt_usd(cost))
    };
    let line = || row().gap(px(8.0)).py(px(2.0));
    let costs = readout.costs.iter().map(|(series, label, cost)| {
        line()
            .child(swatch(*series, p))
            .child(amount(*cost))
            .child(div().min_w_0().truncate().child(label.clone()))
    });
    let total = line()
        .mt(px(4.0))
        .pt(px(5.0))
        .border_t_1()
        .border_color(rgba(p.border))
        .child(div().flex_none().w(px(10.0)))
        .child(amount(readout.total))
        .child("Total");
    let period = div().mb(px(4.0)).whitespace_nowrap();
    let tip = column()
        .id("costs-read")
        .test_support()
        .absolute()
        .top_0()
        .mx(px(8.0))
        .min_w(px(180.0))
        .max_w(px(320.0))
        .px(px(12.0))
        .py(px(8.0))
        .bg(rgba(p.bg_primary))
        .border_1()
        .border_color(rgba(p.border_faint))
        .rounded(cx.theme().radius)
        .shadow_lg()
        .text_size(px(12.0))
        .child(
            period
                .text_color(rgba(p.text_secondary))
                .child(readout.period.clone()),
        );
    let tip = match index * 2 < count {
        true => tip.left(share(index + 1)),
        false => tip.right(share(count - index)),
    };
    match readout.has_data {
        true => tip.children(costs).child(total),
        false => tip.child(div().text_color(rgba(p.text_dimmed)).child(NO_DATA)),
    }
}

/// What each color stands for, with the costs of the whole period.
fn legend(entries: &[Entry], cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let number = |width: f32| {
        let number = div().flex_none().w(px(width)).text_right();
        number.whitespace_nowrap()
    };
    let [name, cost, share, used] = LEGEND;
    let head = row()
        .id("legend-head")
        .role(Role::Row)
        .pb(px(6.0))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgba(p.text_secondary))
        .child(div().flex_1().child(name))
        .child(number(90.0).child(cost))
        .child(number(60.0).child(share))
        .child(number(80.0).child(used));
    let rows = entries.iter().enumerate().map(|(place, entry)| {
        let namespace = entry.namespace.as_ref();
        let detail = namespace.map(|n| efficiency_detail(n.cpu_efficiency, n.ram_efficiency));
        let share = entry.share.map_or("—".to_string(), fmt_percent);
        let cost = fmt_usd(entry.cost);
        row()
            .id(("legend", place))
            .test_support()
            .role(Role::Row)
            .aria_label(format!("{}: {cost}, {share}", entry.label))
            .py(px(5.0))
            .border_t_1()
            .border_color(rgba(p.row_border))
            .child(
                row()
                    .id("name")
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.0))
                    .tooltip(hint(entry.label.clone()))
                    .child(swatch(entry.series, p))
                    .child(div().min_w_0().truncate().child(entry.label.clone())),
            )
            .child(number(90.0).child(cost))
            .child(number(60.0).child(share))
            .child(
                number(80.0)
                    .id("efficiency")
                    .when_some(detail, |this, detail| this.tooltip(hint(detail)))
                    .child(efficiency(namespace.and_then(|n| n.efficiency), cx)),
            )
    });
    column()
        .id("legend-table")
        .role(Role::Table)
        .flex_grow(0.0)
        .flex_shrink(1.0)
        .flex_basis(px(380.0))
        .min_w(px(300.0))
        .text_size(px(12.5))
        .child(head)
        .children(rows)
}
