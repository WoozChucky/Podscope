//! The page with the CPU and memory of all nodes and pods, drawn from
//! [`podscope_core::metrics_page`].

use gpui_kit::base::TestSupportExt;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::charts::{Note, UsageRow};
use podscope_core::k8s::ClusterConn;
use podscope_core::metrics_page::{
    MetricsMessage, MetricsPage as Model, UsageTable, HINT, SOURCE_TEXT,
};
use podscope_core::object_metrics::LineColor;

use crate::charts::spark;
use crate::overview::{page_toolbar, section_title};
use crate::part::Part;
use crate::theme::colors;
use crate::widgets::{column, loading, outcome, row};

const ROW_HEIGHT: Pixels = px(35.0);

/// One line of the page. Only those in view are drawn, because a cluster can
/// have thousands of pods.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Line {
    Hint,
    /// The title of a table and what is said instead of its rows.
    Title(Table),
    Header(Table),
    Row(Table, usize),
    /// What is below the rows.
    End(Table),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Table {
    Nodes,
    Pods,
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
            _ if place < pods => in_table(Table::Nodes, place - 1, self.nodes),
            _ => in_table(Table::Pods, place - pods, self.pods),
        }
    }
}

fn rows(page: &Model) -> Rows {
    Rows {
        nodes: page.nodes().rows.len(),
        pods: page.pods().rows.len(),
    }
}

pub struct MetricsPage {
    page: Entity<Part<Model>>,
    lines: ListState,
    _page: Subscription,
}

impl MetricsPage {
    pub fn new(conn: ClusterConn, namespaces: Vec<String>, cx: &mut Context<Self>) -> Self {
        let model = Model::new(conn.client, namespaces);
        let page = cx.new(|cx| Part::new(model, |_, (), _| {}, cx));
        let lines = ListState::new(NO_ROWS.line_count(), ListAlignment::Top, px(200.0));
        Self {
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

    fn table<'a>(&self, table: Table, cx: &'a App) -> UsageTable<'a> {
        let model = self.page.read(cx).model();
        match table {
            Table::Nodes => model.nodes(),
            Table::Pods => model.pods(),
        }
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
            Line::Header(table) => header(table, &self.table(table, cx), cx).into_any_element(),
            Line::Row(table, index) => match self.table(table, cx).rows.get(index) {
                Some(row) => self.row(index, row, cx).into_any_element(),
                None => div().into_any_element(),
            },
            Line::End(table) => self.end(table, cx),
        }
    }

    fn title(&self, table: Table, cx: &App) -> impl IntoElement {
        let id = match table {
            Table::Nodes => "nodes-note",
            Table::Pods => "pods-note",
        };
        let content = self.table(table, cx);
        let note = content.note.map(|note| self::note(id, note, cx));
        column()
            .child(section_title(content.title, cx))
            .children(note)
            .children(content.loading.map(|text| loading(text, cx)))
    }

    /// Says that a table has no rows.
    fn end(&self, table: Table, cx: &App) -> AnyElement {
        let empty = self.table(table, cx).empty;
        let empty = empty.map(|text| nothing(text, None, cx));
        div().children(empty).into_any_element()
    }

    fn row(&self, place: usize, usage: &UsageRow, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let (cpu, memory) = self.page.read(cx).model().trends(usage);
        let is_pod = !usage.namespace.is_empty();
        let namespace = is_pod.then(|| {
            let namespace = cell(Width::Namespace).text_color(rgba(p.text_dimmed));
            namespace.child(usage.namespace.clone())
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
            .children(namespace)
            .child(cell(Width::Name).child(usage.name.clone()))
            .child(cell(Width::Number).child(usage.cpu()))
            .child(cell(Width::Number).child(usage.memory()))
            .child(cell(Width::Trend).child(spark(&cpu, LineColor::Accent, cx)))
            .child(cell(Width::Trend).child(spark(&memory, LineColor::Green, cx)))
    }

    /// The header of the table that is scrolled through, which stays in view.
    fn sticky_header(&self, cx: &App) -> Option<impl IntoElement> {
        let top = self.lines.logical_scroll_top();
        let table = match rows(self.page.read(cx).model()).line(top.item_ix) {
            Line::Header(table) if top.offset_in_item > px(0.0) => table,
            Line::Row(table, _) => table,
            Line::Hint | Line::Title(_) | Line::Header(_) | Line::End(_) => return None,
        };
        let header = header(table, &self.table(table, cx), cx);
        Some(div().absolute().top_0().left_0().right_0().child(header))
    }
}

/// How much room a column gets.
#[derive(Clone, Copy)]
enum Width {
    Namespace,
    Name,
    Number,
    Trend,
}

fn cell(width: Width) -> Div {
    let cell = div().px(px(12.0)).truncate();
    match width {
        Width::Namespace => cell.flex_1().min_w_0(),
        Width::Name => cell.flex_1().flex_grow(2.0).min_w_0(),
        Width::Number => cell.flex_none().w(px(92.0)),
        Width::Trend => cell.flex_none().w(px(144.0)),
    }
}

fn header(table: Table, content: &UsageTable, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let trends = [Width::Number, Width::Number, Width::Trend, Width::Trend];
    let first: &[Width] = match table {
        Table::Nodes => &[Width::Name],
        Table::Pods => &[Width::Namespace, Width::Name],
    };
    let widths = first.iter().chain(&trends);
    let cells = content.columns.iter().zip(widths).map(|(name, width)| {
        let cell = cell(*width).id(*name).role(Role::ColumnHeader);
        cell.child(name.to_uppercase())
    });
    row()
        .id(SharedString::from(format!("header-{}", content.title)))
        .role(Role::Row)
        .w_full()
        .h(px(34.0))
        .bg(rgba(p.bg_primary))
        .border_b_1()
        .border_color(rgba(p.border))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgba(p.text_secondary))
        .children(cells)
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
                .child(Scrollbar::vertical(&self.lines)),
        )
    }
}

#[cfg(test)]
mod tests {
    // Not all of it, because GPUI has a `test` of its own.
    use super::{Line, Rows, Table};

    #[test]
    fn every_line_has_its_place() {
        use Table::{Nodes, Pods};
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
