//! The page with the CPU and memory of all nodes and pods, drawn from
//! [`podscope_core::metrics_page`].

use gpui_kit::base::{ElementExt, TestSupportExt};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::charts::{Note, UsageRow};
use podscope_core::grid::Cell;
use podscope_core::k8s::ClusterConn;
use podscope_core::metrics_page::{
    MetricsMessage, MetricsPage as Model, UsageOf, UsageTable, CPU_TREND, HINT, MEMORY_TREND,
    SOURCE_TEXT,
};
use podscope_core::object_metrics::LineColor;

use crate::charts::spark;
use crate::columns::{self, Columns};
use crate::overview::{page_toolbar, section_title, SIDE};
use crate::part::Part;
use crate::table;
use crate::theme::colors;
use crate::widgets::{column, loading, outcome, row};

const ROW_HEIGHT: Pixels = px(35.0);

/// One line of the page. Only those in view are drawn, because a cluster can
/// have thousands of pods.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Line {
    Hint,
    /// The title of a table and what is said instead of its rows.
    Title(UsageOf),
    Header(UsageOf),
    Row(UsageOf, usize),
    /// What is below the rows.
    End(UsageOf),
}

const NO_ROWS: Rows = Rows { nodes: 0, pods: 0 };

/// How many rows the two tables have.
#[derive(Clone, Copy, Debug)]
struct Rows {
    nodes: usize,
    pods: usize,
}

/// The lines of a table besides its rows: a title, a header and an end.
const AROUND_ROWS: usize = 3;

impl Rows {
    fn line_count(self) -> usize {
        1 + (self.nodes + AROUND_ROWS) + (self.pods + AROUND_ROWS)
    }

    /// Which line is at a place of the page.
    fn line(self, place: usize) -> Line {
        let in_table = |table, place: usize, rows: usize| match place {
            0 => Line::Title(table),
            1 => Line::Header(table),
            _ if place < rows + 2 => Line::Row(table, place - 2),
            _ => Line::End(table),
        };
        let pods = 1 + self.nodes + AROUND_ROWS;
        match place {
            0 => Line::Hint,
            _ if place < pods => in_table(UsageOf::Nodes, place - 1, self.nodes),
            _ => in_table(UsageOf::Pods, place - pods, self.pods),
        }
    }
}

fn rows(page: &Model) -> Rows {
    Rows {
        nodes: page.table(UsageOf::Nodes).sheet.len(),
        pods: page.table(UsageOf::Pods).sheet.len(),
    }
}

pub struct MetricsPage {
    page: Entity<Part<Model>>,
    lines: ListState,
    /// Of the nodes and of the pods.
    columns: [Columns; 2],
    _page: Subscription,
}

impl MetricsPage {
    pub fn new(conn: ClusterConn, namespaces: Vec<String>, cx: &mut Context<Self>) -> Self {
        let model = Model::new(conn.client, namespaces);
        let page = cx.new(|cx| Part::new(model, |_, (), _| {}, cx));
        let lines = ListState::new(NO_ROWS.line_count(), ListAlignment::Top, px(200.0));
        let columns = [UsageOf::Nodes, UsageOf::Pods].map(|of| {
            let page = page.clone();
            let send = move |message, cx: &mut App| {
                page.update(cx, |page, cx| {
                    page.send(MetricsMessage::Grid(of, message), cx)
                });
            };
            Columns::new(send, cx)
        });
        Self {
            columns,
            _page: cx.observe(&page, Self::page_changed),
            page,
            lines,
        }
    }

    pub fn show_namespaces(&self, namespaces: Vec<String>, cx: &mut Context<Self>) {
        self.page.update(cx, |page, cx| {
            page.send(MetricsMessage::Namespaces(namespaces), cx);
        });
    }

    #[cfg(test)]
    pub fn page(&self) -> Entity<Part<Model>> {
        self.page.clone()
    }

    fn page_changed(&mut self, page: Entity<Part<Model>>, cx: &mut Context<Self>) {
        let count = rows(page.read(cx).model()).line_count();
        if count != self.lines.item_count() {
            let top = self.lines.logical_scroll_top();
            self.lines.reset_with_uniform_height(count, ROW_HEIGHT);
            self.lines.scroll_to(top);
        }
        cx.notify();
    }

    fn table<'a>(&self, table: UsageOf, cx: &'a App) -> UsageTable<'a> {
        self.page.read(cx).model().table(table)
    }

    fn columns(&self, table: UsageOf) -> &Columns {
        let [nodes, pods] = &self.columns;
        match table {
            UsageOf::Nodes => nodes,
            UsageOf::Pods => pods,
        }
    }

    fn header(&self, table: UsageOf, cx: &App) -> impl IntoElement {
        let columns = self.columns(table);
        let shown = columns.layout_fitted(&self.table(table, cx).sheet.grid);
        table::head(cx)
            .id(("header", table as usize))
            .children(columns.heads(&shown, |_| None, cx))
    }

    fn line(&self, place: usize, cx: &App) -> AnyElement {
        match rows(self.page.read(cx).model()).line(place) {
            Line::Hint => div()
                .px(px(16.0))
                .pt(px(4.0))
                .text_size(px(11.0))
                .text_color(rgba(colors(cx).text_dimmed))
                .child(HINT)
                .into_any_element(),
            Line::Title(table) => self.title(table, cx).into_any_element(),
            Line::Header(table) => self.header(table, cx).into_any_element(),
            Line::Row(table, index) => match self.table(table, cx).sheet.row(index) {
                Some((usage, cells)) => self.row(table, index, usage, cells, cx).into_any_element(),
                None => div().into_any_element(),
            },
            Line::End(table) => self.end(table, cx),
        }
    }

    fn title(&self, table: UsageOf, cx: &App) -> impl IntoElement {
        let id = match table {
            UsageOf::Nodes => "nodes-note",
            UsageOf::Pods => "pods-note",
        };
        let content = self.table(table, cx);
        let page = self.page.clone();
        let choices = move |cx: &App| page.read(cx).model().table(table).sheet.grid.choices();
        let note = content.note.map(|note| self::note(id, note, cx));
        column()
            .w_full()
            .child(
                row()
                    .w_full()
                    .pr(px(SIDE))
                    .child(div().flex_1().child(section_title(content.title, cx)))
                    .child(
                        self.columns(table)
                            .chooser(("columns", table as usize), choices),
                    ),
            )
            .children(note)
            .children(content.loading.map(|text| loading(text, cx)))
    }

    /// Says that a table has no rows.
    fn end(&self, table: UsageOf, cx: &App) -> AnyElement {
        let empty = self.table(table, cx).empty;
        let empty = empty.map(|text| nothing(text, None, cx));
        div().children(empty).into_any_element()
    }

    fn row(
        &self,
        table: UsageOf,
        place: usize,
        usage: &UsageRow,
        cells: &[Cell],
        cx: &App,
    ) -> impl IntoElement {
        let p = colors(cx);
        let (cpu, memory) = self.page.read(cx).model().trends(usage);
        let sheet = self.table(table, cx).sheet;
        let shown = self.columns(table).layout_fitted(&sheet.grid);
        let cells = shown.iter().filter_map(|shown| {
            let line = |samples: &[f64], color| {
                let line = div().overflow_hidden().child(spark(samples, color, cx));
                columns::place(shown, line)
            };
            Some(match shown.name.as_str() {
                CPU_TREND => line(&cpu, LineColor::Accent),
                MEMORY_TREND => line(&memory, LineColor::Green),
                _ => columns::text(shown, &cells.get(shown.index)?.view, cx),
            })
        });
        row()
            .id(SharedString::from(usage.key.clone()))
            .test_support()
            .role(Role::Row)
            .aria_label(format!(
                "{}: CPU {}, memory {}",
                usage.name,
                usage.cpu(),
                usage.memory()
            ))
            .aria_row_index(place)
            .w_full()
            .h(ROW_HEIGHT)
            .border_b_1()
            .border_color(rgba(p.row_border))
            .when(place % 2 == 1, |this| this.bg(rgba(p.stripe)))
            .hover(|style| style.bg(rgba(p.hover)))
            .text_size(px(13.0))
            .pl(table::START)
            .children(cells)
    }

    /// The header of the table that is scrolled through, which stays in view.
    fn sticky_header(&self, cx: &App) -> Option<impl IntoElement> {
        let top = self.lines.logical_scroll_top();
        let table = match rows(self.page.read(cx).model()).line(top.item_ix) {
            Line::Header(table) if top.offset_in_item > px(0.0) => table,
            Line::Row(table, _) => table,
            Line::Hint | Line::Title(_) | Line::Header(_) | Line::End(_) => return None,
        };
        let header = self.header(table, cx);
        Some(div().absolute().top_0().left_0().right_0().child(header))
    }
}

/// Red is for errors only.
fn note(id: &'static str, note: Note, cx: &App) -> impl IntoElement {
    let place = div().px(px(16.0)).pb(px(12.0));
    if note.is_error {
        return place.child(outcome(id, false, note.text, cx));
    }
    let quiet = div()
        .id(id)
        .role(Role::Status)
        .aria_label(note.text.clone())
        .text_size(px(11.0))
        .text_color(rgba(colors(cx).text_dimmed));
    place.child(quiet.child(note.text))
}

/// Says in the middle that there is nothing.
fn nothing(
    text: impl Into<SharedString>,
    more: Option<&'static str>,
    cx: &App,
) -> impl IntoElement {
    let text = text.into();
    column()
        .id("nothing")
        .test_support()
        .role(Role::Status)
        .aria_label(text.clone())
        .items_center()
        .p(px(40.0))
        .text_center()
        .text_color(rgba(colors(cx).text_dimmed))
        .child(div().text_size(px(34.0)).mb(px(12.0)).child("∿"))
        .child(text)
        .children(more)
}

impl Render for MetricsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let model = self.page.read(cx).model();
        let page = column().id("page").size_full();
        if let Some((text, more)) = model.nothing_text() {
            let nothing = nothing(text, Some(more), cx);
            return page.child(page_toolbar("Metrics", cx)).child(nothing);
        }
        let source = div()
            .text_size(px(12.5))
            .text_color(rgba(p.text_dimmed))
            .child(SOURCE_TEXT);
        let toolbar = page_toolbar("Metrics", cx)
            .child(div().flex_1())
            .child(source);
        let lines = list(
            self.lines.clone(),
            cx.processor(|this, place, _, cx| this.line(place, cx)),
        );
        page.child(toolbar).child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(lines.size_full())
                .children(self.sticky_header(cx))
                .child(Scrollbar::vertical(&self.lines))
                .children(self.columns.iter().map(Columns::overlay))
                .on_prepaint({
                    let [nodes, pods] = &self.columns;
                    let (nodes, pods) = (nodes.measured(), pods.measured());
                    move |bounds, window, cx| {
                        nodes(bounds, window, cx);
                        pods(bounds, window, cx);
                    }
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    // Not all of it, because GPUI has a `test` of its own.
    use super::{Line, Rows, UsageOf};

    #[test]
    fn every_line_has_its_place() {
        use UsageOf::{Nodes, Pods};
        let rows = Rows { nodes: 2, pods: 1 };
        let lines: Vec<_> = (0..rows.line_count()).map(|at| rows.line(at)).collect();
        assert_eq!(
            lines,
            [
                Line::Hint,
                Line::Title(Nodes),
                Line::Header(Nodes),
                Line::Row(Nodes, 0),
                Line::Row(Nodes, 1),
                Line::End(Nodes),
                Line::Title(Pods),
                Line::Header(Pods),
                Line::Row(Pods, 0),
                Line::End(Pods),
            ]
        );
    }
}
