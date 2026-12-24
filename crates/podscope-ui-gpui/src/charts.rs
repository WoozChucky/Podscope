//! Lines over time and bars, scaled by [`podscope_core::charts`] and
//! [`podscope_core::capacity_view`].

use std::rc::Rc;

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::capacity_view::{Bar, Mark, TimeChart, Tone};
use podscope_core::charts::{sparkline_heights, Key, WAITING};
use podscope_core::object_metrics::{HistoryChart, LineColor};

use crate::theme::colors;
use crate::widgets::{column, focus_line, hint, row};

/// The line of the memory of a pod, in both themes.
const PURPLE: u32 = 0xc93dceff;
/// The height of a chart with an axis.
const PLOT_HEIGHT: Pixels = px(104.0);
/// The room for the amounts beside the chart.
const AXIS_WIDTH: Pixels = px(52.0);
/// The size of a small line in a table.
const SPARK_SIZE: (Pixels, Pixels) = (px(120.0), px(26.0));

pub fn line_color(color: LineColor, cx: &App) -> u32 {
    let p = colors(cx);
    match color {
        LineColor::Accent => p.accent,
        LineColor::Green => p.ok,
        LineColor::Purple => PURPLE,
    }
}

// -------------------------------------------------------------- lines ---

/// The points of a line from 0 to 1, with 0 at the left and at the top.
type Line = Vec<(f32, f32)>;

fn place(bounds: Bounds<Pixels>, (x, y): (f32, f32)) -> Point<Pixels> {
    let offset = point(bounds.size.width * x, bounds.size.height * y);
    bounds.origin + offset
}

fn paint_line(line: &Line, bounds: Bounds<Pixels>, width: f32, color: u32, window: &mut Window) {
    let mut path = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
        line_width: width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..StrokeOptions::default()
    }));
    let points: Vec<_> = line.iter().map(|at| place(bounds, *at)).collect();
    path.add_polygon(&points, false);
    if let Ok(path) = path.build() {
        window.paint_path(path, rgba(color));
    }
}

/// Fills what is below a line.
fn paint_area(line: &Line, bounds: Bounds<Pixels>, color: Rgba, window: &mut Window) {
    let (Some(first), Some(last)) = (line.first(), line.last()) else {
        return;
    };
    let corners = [(last.0, 1.0), (first.0, 1.0)];
    let points = line.iter().chain(&corners);
    let points: Vec<_> = points.map(|at| place(bounds, *at)).collect();
    let mut path = PathBuilder::fill();
    path.add_polygon(&points, true);
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn lines(lines: Vec<Line>, width: f32, color: u32) -> Canvas<()> {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            for line in &lines {
                paint_line(line, bounds, width, color, window);
            }
        },
    )
}

/// The samples as a line up to their own highest value, or a dash until there
/// are two. It leaves some room for its own width at the edges.
fn sparkline(samples: &[f64], height: Pixels, width: f32, color: u32) -> Option<Canvas<()>> {
    let heights = sparkline_heights(samples)?;
    let last = heights.len().saturating_sub(1).max(1) as f32;
    let edge = 1.0 / f32::from(height);
    let points = heights.iter().enumerate().map(|(index, height)| {
        let y = 1.0 - edge - *height as f32 * (1.0 - 2.0 * edge);
        (index as f32 / last, y)
    });
    Some(lines(vec![points.collect()], width, color))
}

fn waiting(cx: &App) -> Stateful<Div> {
    let dash = div().id("waiting").tooltip(hint(WAITING));
    dash.text_color(rgba(colors(cx).text_dimmed)).child("—")
}

/// A small line for a cell of a table.
pub fn spark(samples: &[f64], color: LineColor, cx: &App) -> AnyElement {
    let (width, height) = SPARK_SIZE;
    match sparkline(samples, height, 1.5, line_color(color, cx)) {
        Some(line) => line.w(width).h(height).into_any_element(),
        None => waiting(cx).into_any_element(),
    }
}

/// A line as wide as its place, in a frame.
pub fn wide_spark(samples: &[f64], color: LineColor, cx: &App) -> AnyElement {
    let p = colors(cx);
    let height = px(44.0);
    let Some(line) = sparkline(samples, height, 2.0, line_color(color, cx)) else {
        return waiting(cx).into_any_element();
    };
    div()
        .h(height)
        .bg(rgba(p.bg_code))
        .border_1()
        .border_color(rgba(p.border))
        .rounded(cx.theme().radius)
        .child(line.size_full())
        .into_any_element()
}

/// The last hour of a pod or node.
pub fn history_chart(chart: HistoryChart, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let color = line_color(chart.color, cx);
    let small = || {
        let small = row().justify_between().text_size(px(11.0));
        small.text_color(rgba(p.text_dimmed))
    };
    let last = chart.last.map(|last| format!("Last: {last}"));
    let head = small()
        .child(metric_label(chart.label, cx))
        .children(last.map(|last| div().child(last)));
    let place = column().flex_none().child(head);
    if chart.segments.is_empty() {
        let empty = div().text_size(px(13.0)).text_color(rgba(p.text_dimmed));
        return place.child(empty.child(HistoryChart::EMPTY));
    }
    let as_line = |segment: Vec<(f64, f64)>| -> Line {
        let points = segment.into_iter();
        let points = points.map(|(x, y)| (x as f32, 1.0 - y as f32 * 0.95));
        points.collect()
    };
    let segments = chart.segments.into_iter().map(as_line).collect();
    place
        .child(
            div()
                .id(SharedString::from(format!("history-{}", chart.label)))
                .role(Role::Image)
                .aria_label(format!("{} history, last hour", chart.label))
                .h(px(110.0))
                .mt(px(8.0))
                .border_b_1()
                .border_color(rgba(p.border_faint))
                .child(lines(segments, 2.0, color).size_full()),
        )
        .child(small().child("Range start").child("Range end"))
        .child(
            small()
                .child("Scale: 0")
                .children(chart.peak.map(|peak| format!("Peak: {peak}"))),
        )
}

/// The name of what a line or number is about, in small capitals.
pub fn metric_label(label: &str, cx: &App) -> Div {
    div()
        .flex_none()
        .w(px(56.0))
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgba(colors(cx).text_dimmed))
        .child(label.to_uppercase())
}

// -------------------------------------------------- chart with an axis ---

/// Tells which moment of the charts the user reads.
pub type OnSelect = Rc<dyn Fn(Option<i64>, &mut Window, &mut App)>;

/// The key of the core that a key of GPUI stands for, among those that move
/// through a chart.
pub fn key_of(key: &str) -> Option<Key> {
    Some(match key {
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        "home" => Key::Home,
        "end" => Key::End,
        "escape" => Key::Escape,
        _ => return None,
    })
}

pub fn percent(value: f64) -> DefiniteLength {
    relative(value as f32 / 100.0)
}

/// The name of a resource with an amount after it.
pub fn resource_head(name: &str, amount: Option<String>, cx: &App) -> Div {
    let p = colors(cx);
    let amount = amount.map(|amount| {
        let line = div().text_size(px(12.5)).text_color(rgba(p.text_secondary));
        line.child(amount)
    });
    row()
        .gap(px(8.0))
        .mb(px(6.0))
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgba(p.text_accent))
                .child(name.to_string()),
        )
        .children(amount)
}

/// The use of a resource over time. The same `selected` moment is marked in all
/// charts of a page.
pub fn time_chart(
    chart: &TimeChart,
    selected: Option<i64>,
    focus: &FocusHandle,
    on_select: OnSelect,
    cx: &App,
) -> AnyElement {
    let p = colors(cx);
    let note = |text| {
        let note = div().py(px(6.0)).text_size(px(12.5));
        note.text_color(rgba(p.text_dimmed)).child(text)
    };
    if let Some(text) = chart.note() {
        let head = resource_head(chart.label, None, cx);
        return column().child(head).child(note(text)).into_any_element();
    }
    let small = || {
        let small = div().absolute().text_size(px(11.0)).line_height(px(16.0));
        small.text_color(rgba(p.text_dimmed)).whitespace_nowrap()
    };
    let amounts = chart.plot.ticks.iter().map(|tick| {
        let label = small().right(px(8.0)).top(percent(tick.y)).mt(px(-8.0));
        label.child(tick.label.clone())
    });
    let grid = chart.plot.ticks.iter().map(|tick| {
        let line = div().absolute().left_0().right_0().h(px(1.0));
        line.top(percent(tick.y))
            .bg(rgba(p.border_faint))
            .opacity(0.8)
    });
    let times = chart.frame.ticks().into_iter().map(|(x, text)| {
        let label = small().left(percent(x)).ml(px(-50.0)).w(px(100.0));
        label.text_center().child(text)
    });
    let (keyed, on_key, on_leave) = (chart.clone(), on_select.clone(), on_select.clone());
    let plot = div()
        .id(SharedString::from(format!("plot-{}", chart.label)))
        .test_support()
        .role(Role::Image)
        .aria_label(chart.plot.summary.clone())
        .track_focus(focus)
        .focus_visible(|style| style.shadow(focus_line(p)))
        .relative()
        .flex_1()
        .h_full()
        // Keys read values too, wherever the pointer rests.
        .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
        .on_hover(move |is_over, window, cx| {
            if !is_over {
                on_leave(None, window, cx);
            }
        })
        .on_key_down(move |event, window, cx| {
            let key = key_of(&event.keystroke.key);
            if let Some(to) = key.and_then(|key| keyed.moved(selected, &key)) {
                cx.stop_propagation();
                on_key(to, window, cx);
            }
        })
        .children(grid)
        .child(plot_lines(chart, on_select, cx))
        .children(selected.and_then(|at| chart.mark(at)).map(|mark| {
            let mark = cursor(mark, cx);
            div().absolute().inset_0().children(mark)
        }));
    column()
        .child(resource_head(chart.label, chart.plot.last.clone(), cx))
        .child(
            div()
                .flex()
                .h(PLOT_HEIGHT)
                .mt(px(8.0))
                .child(div().relative().flex_none().w(AXIS_WIDTH).children(amounts))
                .child(plot),
        )
        .child(
            div()
                .relative()
                .h(px(16.0))
                .mt(px(5.0))
                .ml(AXIS_WIDTH)
                .children(times),
        )
        .into_any_element()
}

/// The lines, which also follow the pointer.
fn plot_lines(chart: &TimeChart, on_select: OnSelect, cx: &App) -> impl IntoElement {
    let color = colors(cx).accent;
    let as_line = |run: &Vec<(f64, f64)>| -> Line {
        let points = run.iter();
        let points = points.map(|(x, y)| (*x as f32 / 100.0, *y as f32 / 100.0));
        points.collect()
    };
    let runs: Vec<Line> = chart.plot.runs.iter().map(as_line).collect();
    let chart = chart.clone();
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            for run in &runs {
                paint_area(run, bounds, rgba(color).opacity(0.12), window);
                paint_line(run, bounds, 2.0, color, window);
            }
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                    return;
                }
                let x = (event.position.x - bounds.left()) / bounds.size.width;
                let at = chart.spot_at(f64::from(x) * 100.0);
                // Between two points the last one stays.
                if at.is_some() {
                    on_select(at, window, cx);
                }
            });
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

/// The line through the selected moment, its point, and what it says.
fn cursor(mark: Mark, cx: &App) -> [AnyElement; 3] {
    let p = colors(cx);
    let Mark { x, y, value, time } = mark;
    let is_left = x > 50.0;
    let line = div()
        .id("cursor")
        .absolute()
        .top_0()
        .bottom_0()
        .w(px(1.0))
        .left(percent(x))
        .bg(rgba(p.text_dimmed));
    // The ring keeps the point apart from the line.
    let dot = div()
        .id("point")
        .absolute()
        .size(px(12.0))
        .left(percent(x))
        .top(percent(y))
        .ml(px(-6.0))
        .mt(px(-6.0))
        .rounded_full()
        .border_2()
        .border_color(rgba(p.bg_main))
        .bg(rgba(p.accent));
    let text = format!("{value}, {time}");
    let tip = column()
        .id("reading")
        .test_support()
        .role(Role::Status)
        .aria_label(text)
        .absolute()
        .top(px(4.0))
        .map(|tip| match is_left {
            true => tip.right(percent(100.0 - x)).mr(px(10.0)),
            false => tip.left(percent(x)).ml(px(10.0)),
        })
        .px(px(8.0))
        .py(px(4.0))
        .border_1()
        .border_color(rgba(p.border))
        .rounded(cx.theme().radius)
        .bg(rgba(p.bg_primary))
        .text_size(px(11.5))
        .whitespace_nowrap()
        .child(
            div()
                .font_weight(FontWeight::BOLD)
                .text_color(rgba(p.text_accent))
                .child(value),
        )
        .child(div().text_color(rgba(p.text_secondary)).child(time));
    [
        line.into_any_element(),
        dot.into_any_element(),
        tip.into_any_element(),
    ]
}

// --------------------------------------------------------------- bars ---

/// One bar with its name, amount and share.
pub fn meter(bar: &Bar, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let share = bar.percent();
    let number = |width: f32, color: u32, text: String| {
        let number = div().flex_none().w(px(width)).text_right();
        number
            .whitespace_nowrap()
            .text_color(rgba(color))
            .child(text)
    };
    row()
        .id(bar.label)
        .role(Role::Meter)
        .aria_label(format!("{}: {} {share}", bar.label, bar.text))
        .aria_numeric_value(bar.fill())
        .aria_min_numeric_value(0.0)
        .aria_max_numeric_value(1.0)
        .tooltip(hint(bar.hint))
        .gap(px(10.0))
        .py(px(4.0))
        .text_size(px(12.5))
        .child(
            div()
                .flex_none()
                .w(px(76.0))
                .text_color(rgba(p.text_secondary))
                .child(bar.label),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(40.0))
                .h(px(8.0))
                .rounded(px(4.0))
                .bg(rgba(p.accent).opacity(0.16))
                .children((bar.fill() > 0.0).then(|| fill(bar, cx))),
        )
        .child(number(88.0, p.text_accent, bar.text.clone()))
        .child(number(44.0, p.text_dimmed, share))
}

/// The filled part. More than the whole has a broken end.
fn fill(bar: &Bar, cx: &App) -> Div {
    let p = colors(cx);
    let color = match bar.tone {
        Tone::Normal => p.accent,
        Tone::Warning | Tone::Over => p.warning,
        Tone::Error => p.error,
    };
    let whole = div().h_full().min_w(px(2.0)).w(relative(bar.fill() as f32));
    if bar.tone != Tone::Over {
        return whole.rounded(px(4.0)).bg(rgba(color));
    }
    let part = |share: f32| div().h_full().w(relative(share)).bg(rgba(color));
    let gap = || div().w(relative(0.02));
    whole
        .flex()
        .child(part(0.88).rounded_l(px(4.0)))
        .child(gap())
        .child(part(0.04))
        .child(gap())
        .child(part(0.04).rounded_r(px(4.0)))
}
