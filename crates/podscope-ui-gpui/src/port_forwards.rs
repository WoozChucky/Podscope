//! The page with the port forwards of all clusters, drawn from
//! [`podscope_core::port_forward_view`].

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::ActiveTheme;
use gpui_kit::*;
use podscope_core::clipboard::copy;
use podscope_core::k8s::ClusterConn;
use podscope_core::page::Page;
use podscope_core::port_forward_view::{
    local_address, ForwardCommand, ForwardsMessage as M, ForwardsRequest, PortForwards, ADD_HINT,
    COLUMNS, NOTHING_FORWARDED, NOTHING_FORWARDED_HINT, STOP_HINT,
};
use podscope_kube::portforward::ForwardInfo;

use crate::dialogs::{self, FocusBefore, ForwardFields};
use crate::integration_list::notice;
use crate::part::Part;
use crate::table::{self, Columns, Rows};
use crate::theme::colors;
use crate::widgets::{button, column, meta, outcome, title, toolbar};

pub type Forwards = Entity<Part<PortForwards>>;

pub struct ForwardsPage {
    forwards: Forwards,
    rows: Rows,
    columns: Columns,
    before_dialog: FocusBefore,
    _forwards: Subscription,
}

/// The forwards, with work that ends with the page.
pub fn open(conn: ClusterConn, namespaces: Vec<String>, cx: &mut App) -> Forwards {
    let on_request = |page: &mut Part<PortForwards>, request, cx: &mut Context<_>| match request {
        ForwardsRequest::OpenUrl(url) => cx.open_url(&url),
        ForwardsRequest::Copy(text) => {
            if let Err(e) = copy(text, false) {
                page.send(M::Status(Some((false, e))), cx);
            }
        }
    };
    cx.new(|cx| Part::new(PortForwards::new(conn, namespaces), on_request, cx))
}

impl ForwardsPage {
    pub fn new(forwards: Forwards, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            _forwards: cx.observe_in(&forwards, window, |this, forwards, window, cx| {
                let model = forwards.read(cx).model();
                this.columns = columns(model);
                let is_adding = model.adding;
                this.before_dialog.follow(is_adding, window, cx);
                cx.notify();
            }),
            columns: columns(forwards.read(cx).model()),
            forwards,
            rows: Rows::new(cx),
            before_dialog: FocusBefore::default(),
        }
    }

    pub fn send(&self, message: M, cx: &mut Context<Self>) {
        self.forwards.update(cx, |page, cx| page.send(message, cx));
    }

    fn visible_rows(&self, places: Range<usize>, cx: &Context<Self>) -> Vec<AnyElement> {
        let forwards = self.forwards.read(cx).model().forwards();
        let rows = places.filter_map(|place| Some(self.row(place, forwards.get(place)?, cx)));
        rows.collect()
    }

    fn row(&self, place: usize, forward: &ForwardInfo, cx: &Context<Self>) -> AnyElement {
        let p = colors(cx);
        let mono = cx.theme().mono_font_family.clone();
        let text = |text: String| div().truncate().child(text);
        let stopped = forward.clone();
        let stop = button("stop", ForwardCommand::Stop.label())
            .danger()
            .outline()
            .tooltip(STOP_HINT)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.send(M::Run(stopped.clone(), ForwardCommand::Stop), cx);
            }));
        let cells = [
            text(forward.cluster.clone()),
            text(forward.namespace.clone()).text_color(rgba(p.text_dimmed)),
            text(forward.pod.clone()),
            text(local_address(forward))
                .font_family(mono)
                .text_size(px(12.0)),
            text(forward.pod_port.to_string()),
            div().child(stop),
        ];
        let (page, target) = (self.forwards.clone(), forward.clone());
        let line = self
            .rows
            .line(row_id(forward), forward.pod.clone(), place, false, cx)
            .on_key_down(cx.listener(move |this, event, window, cx| {
                this.walk(place, event, window, cx);
            }))
            .children(self.columns.cells(cells));
        self.rows
            .with_menu(line, place, move |menu, _, _| {
                let commands = ForwardCommand::MENU.into_iter();
                commands.fold(menu, |menu, command| {
                    let Some(command) = command else {
                        return menu.separator();
                    };
                    let (page, target) = (page.clone(), target.clone());
                    let item = PopupMenuItem::new(command.label());
                    menu.item(item.on_click(move |_, _, cx| {
                        let message = M::Run(target.clone(), command);
                        page.update(cx, |page, cx| page.send(message, cx));
                    }))
                })
            })
            .into_any_element()
    }

    /// Goes to another row with the keys.
    fn walk(
        &mut self,
        place: usize,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let forwards = self.forwards.read(cx).model().forwards();
        let next = self.rows.next(event, place, forwards.len());
        if let Some((next, row)) = next.and_then(|next| Some((next, forwards.get(next)?))) {
            let id = row_id(row);
            self.rows.go_to(next, id, window, cx);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn form(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let model = self.forwards.read(cx).model();
        if !model.adding {
            return None;
        }
        let initial = ForwardFields {
            namespace: model.first_namespace(),
            ..ForwardFields::default()
        };
        let sends = |cx: &mut App, page: &Forwards, message| {
            page.update(cx, |page, cx| page.send(message, cx));
        };
        let page = self.forwards.clone();
        let start = move |request, cx: &mut App| sends(cx, &page, M::Start(request));
        let page = self.forwards.clone();
        let cancel = Rc::new(move |cx: &mut App| sends(cx, &page, M::CloseForm));
        Some(dialogs::port_forward(initial, start, cancel, window, cx))
    }
}

fn row_id(forward: &ForwardInfo) -> SharedString {
    format!("forward-{}", forward.id).into()
}

fn columns(model: &PortForwards) -> Columns {
    let rows: Vec<_> = model
        .forwards()
        .iter()
        .map(|forward| {
            [
                forward.cluster.clone(),
                forward.namespace.clone(),
                forward.pod.clone(),
                local_address(forward),
            ]
        })
        .collect();
    let rows = rows.iter().map(|row| row.iter().map(String::as_str));
    // The last one has the button.
    Columns::fit(&COLUMNS, &["      "], rows)
}

impl Render for ForwardsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.forwards.read(cx).model();
        let name = Page::PortForwards.title();
        let bar = toolbar(cx)
            .child(title(name.clone(), cx))
            .child(meta(model.count_text(), cx))
            .child(div().flex_1())
            .child(
                button("add", "+ Add")
                    .primary()
                    .tooltip(ADD_HINT)
                    .on_click(cx.listener(|this, _, _, cx| this.send(M::OpenForm, cx))),
            );
        let status = model.status.clone();
        let status = status.map(|(ok, text)| outcome("status", ok, text, cx));
        let count = model.forwards().len();
        let content = match count {
            0 => notice("⇆", NOTHING_FORWARDED, NOTHING_FORWARDED_HINT, cx).into_any_element(),
            _ => {
                let rows = cx.processor(|this, range, _, cx| this.visible_rows(range, cx));
                let list = uniform_list("rows", count, rows);
                let head = table::head(cx).children(self.columns.heads());
                let width = self.columns.width();
                let table = self.rows.draw(name, width, head, count, list, None);
                table.into_any_element()
            }
        };
        column()
            .id("page")
            .relative()
            .size_full()
            .child(bar)
            .children(table::bands(status.into_iter().collect()))
            .child(content)
            .children(self.form(window, cx))
    }
}
