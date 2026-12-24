//! The details of one Helm release, in the panel at the side of the table.

use std::rc::Rc;

use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::ActiveTheme;
use gpui_kit::*;
use podscope_core::helm_releases::{HelmMessage as M, HelmReleases, ReleaseDetails, Revision};
use podscope_core::helm_view::{self as text, HelmTab, ReleaseCommand, ReleaseText};
use podscope_core::k8s::ClusterConn;
use podscope_core::object_menu::ToolIcon;
use podscope_integrations::helm::{self, Release, ReleaseResource};
use podscope_kube::summary::Field;

use crate::object_details::{
    badge, card_box, dimmed, field_list, link, plain_value, problem, section, state_band,
    table_line,
};
use crate::object_menu::{more_mark, tool_button, tool_row};
use crate::part::Part;
use crate::side_panel::{self, Close, SidePanel};
use crate::theme::colors;
use crate::widgets::{button, class_color, column, dot, hint, loading, row, selectable};
use crate::yaml;

type Releases = Entity<Part<HelmReleases>>;

/// For one revision of a release.
pub struct HelmDetails {
    page: Releases,
    details: Entity<Part<ReleaseDetails>>,
    side: Entity<SidePanel>,
    /// Is there when the values are.
    values: Option<Entity<EditorState>>,
    _details: Subscription,
}

/// One entry for each text of a release that can be copied.
pub fn copy_items(menu: PopupMenu, page: &Releases, release: &Release) -> PopupMenu {
    ReleaseText::ALL.into_iter().fold(menu, |menu, what| {
        let (page, release) = (page.clone(), release.clone());
        let item = PopupMenuItem::new(what.label());
        menu.item(item.on_click(move |_, _, cx| {
            let message = M::Copy(release.clone(), what);
            page.update(cx, |page, cx| page.send(message, cx));
        }))
    })
}

impl HelmDetails {
    pub fn new(
        conn: ClusterConn,
        release: Release,
        page: Releases,
        side: Entity<SidePanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let details = ReleaseDetails::new(conn, release);
        let details = cx.new(|cx| Part::new(details, |_, (), _| {}, cx));
        Self {
            _details: cx.observe_in(&details, window, |this, details, window, cx| {
                let values = details.read(cx).model().values.as_ref();
                let text = values.and_then(|values| values.as_ref().ok());
                if let Some(text) = text.filter(|_| this.values.is_none()) {
                    let text = text.trim_end().to_string();
                    this.values = Some(yaml::editor(text, true, window, cx));
                }
                cx.notify();
            }),
            page,
            details,
            side,
            values: None,
        }
    }

    #[cfg(test)]
    pub fn details(&self) -> Entity<Part<ReleaseDetails>> {
        self.details.clone()
    }

    fn send(&self, message: M, cx: &mut Context<Self>) {
        self.page.update(cx, |page, cx| page.send(message, cx));
    }

    fn tool(&self, command: ReleaseCommand, release: &Release, cx: &Context<Self>) -> AnyElement {
        let (icon, label) = (ToolIcon::Named(command.icon()), command.tool_label());
        let (tip, danger) = (command.tool_tip(), command.is_danger());
        let button = tool_button(icon, label, tip, danger, cx);
        let release = release.clone();
        match command {
            ReleaseCommand::Copy => {
                let page = self.page.clone();
                button
                    .child(more_mark(cx))
                    .dropdown_menu(move |menu, _, _| copy_items(menu, &page, &release))
                    .into_any_element()
            }
            ReleaseCommand::Upgrade | ReleaseCommand::RollBack | ReleaseCommand::Uninstall => {
                let run = cx.listener(move |this, _, _, cx| {
                    this.send(M::Run(release.clone(), command), cx);
                });
                button.on_click(run).into_any_element()
            }
        }
    }

    fn summary(&self, details: &ReleaseDetails, cx: &Context<Self>) -> AnyElement {
        let release = &details.release;
        let tone = helm::status_dot(&release.status);
        let status = text::status_text(&release.status);
        let state = state_band("state", tone, status, release.description.clone(), cx);
        let cannot_change = (!release.can_change()).then(|| {
            let (title, reason) = (text::CANNOT_CHANGE, text::cannot_change_reason(release));
            state_band("cannot-change", "warning", title.into(), reason, cx)
        });
        let about = fields("release", text::release_fields(release), cx);
        let resources = match &details.resources {
            None => loading(text::CHECKING_RESOURCES, cx).into_any_element(),
            Some(Err(e)) => {
                let text = text::resources_problem(e);
                problem("resources-error", text, cx).into_any_element()
            }
            Some(Ok(all)) => self.resources(details, all, cx),
        };
        column()
            .child(state)
            .children(cannot_change)
            .child(section("Release", cx).child(about))
            .child(resources)
            .into_any_element()
    }

    fn resources(
        &self,
        details: &ReleaseDetails,
        resources: &[ReleaseResource],
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = colors(cx);
        let part = section(&text::resources_title(resources), cx);
        if resources.is_empty() {
            let nothing = div().text_color(rgba(p.text_dimmed));
            return part
                .child(nothing.child(text::NO_RESOURCES))
                .into_any_element();
        }
        let (tone, summed_up) = text::health_badge(resources);
        let color = match tone {
            "error" => rgba(p.error_text),
            _ => class_color(tone, p).unwrap_or(rgba(p.text_secondary)),
        };
        let names = text::RESOURCE_COLUMNS.map(|name| cell().child(name));
        let head = table_line(cx).text_color(rgba(p.text_secondary));
        let lines = resources.iter();
        let lines = lines.map(|resource| self.resource(details, resource, cx));
        let table = column()
            .id("resources")
            .text_size(px(12.5))
            .child(head.children(names))
            .children(lines);
        part.child(row().mb(px(6.0)).child(badge(summed_up, color)))
            .child(table)
            .into_any_element()
    }

    fn resource(
        &self,
        details: &ReleaseDetails,
        resource: &ReleaseResource,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = colors(cx);
        let ReleaseResource {
            api_version,
            kind,
            namespace,
            name,
            ..
        } = resource;
        let jump = text::resource_jump(resource, &details.conn().discovery);
        let shown = match jump {
            None => div().child(name.clone()).into_any_element(),
            Some(jump) => {
                let tip = text::open_resource(resource);
                link("open", name.clone(), tip, cx)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send(M::Jump(jump.clone()), cx);
                    }))
                    .into_any_element()
            }
        };
        let elsewhere = text::is_elsewhere(resource, &details.release.namespace).then(|| {
            let place = div().text_color(rgba(p.text_dimmed));
            place.child(text::elsewhere_text(resource))
        });
        let (tone, state, _) = text::health(&resource.health);
        let state = row().gap(px(8.0)).child(dot(tone, p)).child(state);
        table_line(cx)
            .id(SharedString::from(format!(
                "{api_version}/{kind}/{namespace}/{name}"
            )))
            .text_color(rgba(p.text_accent))
            .child(cell().child(shown).children(elsewhere))
            .child(cell().child(kind.clone()))
            .child(cell().child(state))
    }

    /// The values that the user gave. They can hold passwords, so they are
    /// shown only when asked for.
    fn values(&self, details: &ReleaseDetails, shown: bool, cx: &Context<Self>) -> AnyElement {
        let values = match &details.values {
            None => return loading(text::LOADING_VALUES, cx).into_any_element(),
            Some(Err(e)) => return problem("values-error", e.clone(), cx).into_any_element(),
            Some(Ok(values)) => values,
        };
        if values.trim().is_empty() {
            return dimmed(text::NO_VALUES, cx).into_any_element();
        }
        match self.values.as_ref().filter(|_| shown) {
            Some(editor) => Editor::new(editor)
                .readonly(true)
                .aria_label("YAML")
                .h(relative(1.0))
                .bg(rgba(colors(cx).bg_code))
                .into_any_element(),
            None => {
                let show = button("show-values", text::SHOW_VALUES)
                    .secondary()
                    .on_click(cx.listener(|this, _, _, cx| this.send(M::ShowValues, cx)));
                column()
                    .items_center()
                    .child(dimmed(text::VALUES_HIDDEN, cx))
                    .child(show)
                    .into_any_element()
            }
        }
    }

    fn notes(details: &ReleaseDetails, cx: &App) -> AnyElement {
        let p = colors(cx);
        div()
            .p(px(12.0))
            .bg(rgba(p.bg_code))
            .border_1()
            .border_color(rgba(p.border))
            .rounded(cx.theme().radius)
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(px(12.0))
            .child(selectable("notes", details.notes().to_string()))
            .into_any_element()
    }
}

fn cell() -> Div {
    div().flex_1().min_w_0()
}

fn fields(id: impl Into<ElementId>, fields: Vec<Field>, cx: &App) -> Stateful<Div> {
    let fields = fields.into_iter().enumerate();
    let fields = fields.map(|(place, field)| (field.label.clone(), plain_value(place, field)));
    field_list(id, fields, cx)
}

fn history(details: &ReleaseDetails, cx: &App) -> AnyElement {
    match details.revisions() {
        None => loading(text::LOADING_HISTORY, cx).into_any_element(),
        Some(Err(e)) => problem("history-error", e, cx).into_any_element(),
        Some(Ok(revisions)) if revisions.is_empty() => {
            dimmed(text::NO_HISTORY, cx).into_any_element()
        }
        Some(Ok(revisions)) => {
            let revisions = revisions.iter().map(|revision| card(revision, cx));
            column().gap(px(8.0)).children(revisions).into_any_element()
        }
    }
}

fn card(revision: &Revision, cx: &App) -> impl IntoElement {
    let p = colors(cx);
    let entry = &revision.entry;
    let dim = || div().text_color(rgba(p.text_dimmed));
    let title = row()
        .flex_1()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgba(p.text_accent))
        .child(revision.title())
        .children(revision.current.then(|| dim().child(text::IS_CURRENT)));
    let updated = dim()
        .id("updated")
        .tooltip(hint(entry.updated.clone()))
        .child(helm::when(&entry.updated));
    card_box(("revision", entry.revision as usize), p.border, cx)
        .child(
            row()
                .gap(px(10.0))
                .mb(px(7.0))
                .child(dot(helm::status_dot(&entry.status), p))
                .child(title)
                .child(updated),
        )
        .child(fields("fields", text::revision_fields(entry), cx))
}

impl Render for HelmDetails {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.page.read(cx).model();
        let details = self.details.read(cx).model();
        let release = &details.release;
        let (tabs, shown) = details.tabs(page.tab);
        let close: Close = {
            let page = self.page.clone();
            Rc::new(move |cx| page.update(cx, |page, cx| page.send(M::CloseDetails, cx)))
        };
        let tools = text::release_tools(text::can_change(release)).into_iter();
        let tools = tools.map(|command| Some(self.tool(command?, release, cx)));
        let (name, namespace) = (release.name.clone(), release.namespace.clone());
        let header = side_panel::header(
            text::RELEASE_KIND,
            name.clone(),
            namespace,
            close.clone(),
            tool_row(tools, cx),
            cx,
        );
        let tabs = tabs.into_iter().map(|(tab, label)| {
            let select = cx.listener(move |this, _, _, cx| this.send(M::SelectTab(tab), cx));
            side_panel::tab(label, tab == shown, cx).on_click(select)
        });
        let body = match shown {
            HelmTab::Summary => self.summary(details, cx),
            HelmTab::Values => self.values(details, page.values_shown, cx),
            HelmTab::History => history(details, cx),
            HelmTab::Notes => Self::notes(details, cx),
        };
        let content = vec![
            header.into_any_element(),
            side_panel::tab_bar(tabs.collect(), cx).into_any_element(),
            side_panel::tab_body(shown as usize, body).into_any_element(),
        ];
        side_panel::draw(&self.side, name, content, close, cx)
    }
}
