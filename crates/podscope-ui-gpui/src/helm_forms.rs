//! The dialogs that install, upgrade, roll back and uninstall a Helm release,
//! and the one for the chart repositories, drawn from
//! [`podscope_core::helm_forms`].

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::Disableable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use podscope_core::helm_forms::{
    ChartForm, ChartMessage as C, FormRequest, ReposChanged, ReposMessage, Repositories,
    RollbackForm, RollbackMessage, UninstallForm, UninstallMessage,
};
use podscope_core::helm_releases::{HelmDialog, HelmMessage, HelmReleases};
use podscope_core::helm_view as text;
use podscope_core::k8s::ClusterConn;
use podscope_core::model::Model;

use crate::dialogs::{self, FocusBefore, Modal};
use crate::form_fields::{below, facts, field_label, plain, tick_box, DropDown, TextField};
use crate::part::Part;
use crate::theme::colors;
use crate::widgets::{button, column, hint, row, unless, Secondary};
use crate::yaml;

type Releases = Entity<Part<HelmReleases>>;
type Click = Rc<dyn Fn(&mut App)>;

/// The dialog of the page that is open.
pub fn open(
    dialog: HelmDialog,
    conn: ClusterConn,
    page: &Releases,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    match dialog {
        HelmDialog::Install(namespace) => {
            let form = part(ChartForm::install(conn, namespace), page, cx);
            cx.new(|cx| ChartDialog::new(form, window, cx)).into()
        }
        HelmDialog::Upgrade(release) => {
            let form = part(ChartForm::upgrade(conn, release), page, cx);
            cx.new(|cx| ChartDialog::new(form, window, cx)).into()
        }
        HelmDialog::RollBack(release) => {
            let form = part(RollbackForm::new(conn, release), page, cx);
            cx.new(|cx| RollbackDialog::new(form, window, cx)).into()
        }
        HelmDialog::Uninstall(release) => {
            let form = part(UninstallForm::new(conn, release), page, cx);
            cx.new(|cx| UninstallDialog::new(form, cx)).into()
        }
    }
}

/// The form with its work, which ends with the dialog. A change to the cluster
/// goes on.
fn part<T: Model<Request = FormRequest>>(
    form: T,
    page: &Releases,
    cx: &mut App,
) -> Entity<Part<T>> {
    let page = page.clone();
    let ask = move |_: &mut Part<T>, request, cx: &mut Context<Part<T>>| {
        let message = match request {
            FormRequest::Close => HelmMessage::CloseDialog,
            FormRequest::Done => HelmMessage::Changed,
        };
        page.update(cx, |page, cx| page.send(message, cx));
    };
    cx.new(|cx| Part::new(form, ask, cx))
}

/// Sends a message to a form when something is clicked.
fn sends<T: Model>(form: &Entity<Part<T>>, message: impl Fn() -> T::Message + 'static) -> Click {
    let form = form.clone();
    Rc::new(move |cx| form.update(cx, |form, cx| form.send(message(), cx)))
}

/// Sends what is typed, chosen or ticked to a form.
fn gives<T: Model, V>(
    form: &Entity<Part<T>>,
    message: fn(V) -> T::Message,
) -> impl Fn(V, &mut App) + 'static
where
    V: 'static,
{
    let form = form.clone();
    move |value, cx| form.update(cx, |form, cx| form.send(message(value), cx))
}

fn click(does: Click) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_, _, cx| does(cx)
}

/// The dialog has to stay while helm runs, to show the outcome.
fn cancel_button(cancel: &Click, disabled: bool) -> AnyElement {
    button("cancel", "Cancel")
        .secondary_if(!disabled)
        .on_click(click(cancel.clone()))
        .into_any_element()
}

/// The last button, which does what the dialog is for.
fn apply_button(
    label: &'static str,
    enabled: bool,
    blocked: Option<String>,
    apply: Click,
) -> AnyElement {
    let button = button("apply", label)
        .primary()
        .disabled(!enabled)
        .on_click(click(apply));
    unless(button, blocked).into_any_element()
}

// ------------------------------------------------ install and upgrade ---

/// The form for the chart, its version and its values.
pub struct ChartDialog {
    form: Entity<Part<ChartForm>>,
    repo: DropDown,
    chart: DropDown,
    version: DropDown,
    release: TextField,
    namespace: DropDown,
    /// Used while the namespaces are not known.
    typed_namespace: TextField,
    values: Entity<EditorState>,
    /// The editor with the dry run, and its text.
    preview: Option<(String, Entity<EditorState>)>,
    /// The dialog above this one.
    repos: Option<Entity<ReposDialog>>,
    before_repos: FocusBefore,
    scroll: ScrollHandle,
    _subscriptions: [Subscription; 2],
}

impl ChartDialog {
    fn new(form: Entity<Part<ChartForm>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = form.read(cx).model();
        let (request, placeholder) = (model.request.clone(), model.values_placeholder());
        let values = yaml::editor(request.values, false, window, cx);
        values.update(cx, |values, cx| {
            values.set_placeholder(placeholder, window, cx);
        });
        let give_values = gives(&form, C::TypeValues);
        let _subscriptions = [
            cx.observe_in(&form, window, |this, _, window, cx| this.follow(window, cx)),
            cx.subscribe(&values, move |_, values, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = values.read(cx).value().to_string();
                    give_values(text, cx);
                }
            }),
        ];
        let mut dialog = Self {
            repo: DropDown::new(gives(&form, C::PickRepo), window, cx),
            chart: DropDown::new(gives(&form, C::PickChart), window, cx),
            version: DropDown::new(gives(&form, C::PickVersion), window, cx),
            release: TextField::new(
                text::RELEASE_NAME_EXAMPLE,
                request.release,
                gives(&form, C::TypeRelease),
                window,
                cx,
            ),
            namespace: DropDown::new(gives(&form, C::PickNamespace), window, cx),
            typed_namespace: TextField::new(
                "",
                request.namespace,
                gives(&form, C::PickNamespace),
                window,
                cx,
            ),
            values,
            preview: None,
            repos: None,
            before_repos: FocusBefore::default(),
            scroll: ScrollHandle::new(),
            form,
            _subscriptions,
        };
        dialog.follow(window, cx);
        dialog
    }

    #[cfg(test)]
    pub fn form(&self) -> Entity<Part<ChartForm>> {
        self.form.clone()
    }

    #[cfg(test)]
    pub fn repositories(&self, cx: &App) -> Option<Entity<Part<Repositories>>> {
        self.repos
            .as_ref()
            .map(|dialog| dialog.read(cx).repos.clone())
    }

    /// Brings the fields up to date with the form.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.form.read(cx).model();
        let request = form.request.clone();
        let (repos, charts) = (plain(form.repo_names()), plain(form.chart_names()));
        let (versions, namespaces) = (plain(form.versions()), plain(form.namespaces.clone()));
        let (preview, managing) = (form.preview.clone(), form.managing_repos);
        self.repo.follow(repos, &request.repo, window, cx);
        self.chart.follow(charts, &request.chart, window, cx);
        self.version.follow(versions, &request.version, window, cx);
        self.namespace
            .follow(namespaces, &request.namespace, window, cx);
        self.release.follow(&request.release, window, cx);
        self.typed_namespace.follow(&request.namespace, window, cx);
        if self.values.read(cx).value() != request.values {
            self.values.update(cx, |values, cx| {
                values.set_value(request.values, window, cx);
            });
        }
        if self.preview.as_ref().map(|(text, _)| text) != preview.as_ref() {
            self.preview = preview.map(|text| {
                // It comes last, which can be out of view.
                self.scroll.scroll_to_bottom();
                (text.clone(), yaml::editor(text, true, window, cx))
            });
        }
        self.before_repos.follow(managing, window, cx);
        if managing != self.repos.is_some() {
            let form = self.form.clone();
            self.repos = managing.then(|| cx.new(|cx| ReposDialog::new(form, window, cx)));
        }
        cx.notify();
    }

    /// The fields in two columns.
    fn fields(&self, form: &ChartForm, cx: &App) -> impl IntoElement {
        let busy = form.busy;
        let picker = |list: &DropDown, id, label| {
            let list = list.draw(id, label, text::SELECT, busy);
            below(label, list, cx).into_any_element()
        };
        let mut fields = vec![
            picker(&self.repo, "repository", text::REPOSITORY),
            picker(&self.chart, "chart", text::CHART),
            picker(&self.version, "version", text::VERSION),
        ];
        if !form.is_upgrade() {
            let release = self.release.draw("release", text::RELEASE_NAME, busy);
            fields.push(below(text::RELEASE_NAME, release, cx).into_any_element());
            fields.push(match form.namespaces.is_empty() {
                true => {
                    let field = &self.typed_namespace;
                    let field = field.draw("typed-namespace", text::NAMESPACE, busy);
                    below(text::NAMESPACE, field, cx).into_any_element()
                }
                false => picker(&self.namespace, "namespace", text::NAMESPACE),
            });
        }
        let fields = div().grid().grid_cols(2).mt(px(12.0)).children(fields);
        fields.gap_x(px(14.0)).gap_y(px(10.0))
    }

    fn values(&self, form: &ChartForm, cx: &App) -> impl IntoElement {
        let p = colors(cx);
        let load = button("load-values", text::LOAD_CHART_VALUES)
            .link()
            .disabled(!form.can_load_chart_values())
            .on_click(click(sends(&self.form, || C::LoadChartValues)));
        let head = row().gap(px(10.0)).child(field_label(text::VALUES, cx));
        let small = div().text_size(px(11.5)).text_color(rgba(p.text_dimmed));
        column()
            .mt(px(12.0))
            .gap(px(4.0))
            .child(head.child(load))
            .child(
                Editor::new(&self.values)
                    .aria_label(text::VALUES)
                    .disabled(!form.can_edit_values())
                    .h(px(160.0))
                    .bg(rgba(p.bg_code)),
            )
            .child(small.child(form.values_hint()))
    }

    fn preview(&self, cx: &App) -> Option<impl IntoElement> {
        let (_, editor) = self.preview.as_ref()?;
        let editor = Editor::new(editor)
            .readonly(true)
            .aria_label(text::PREVIEW_TITLE)
            .h(px(220.0))
            .bg(rgba(colors(cx).bg_code));
        Some(below(text::PREVIEW_TITLE, editor, cx).mt(px(12.0)))
    }

    /// Says that a repository is needed, with a link to add one.
    fn first_repo(&self, cx: &App) -> impl IntoElement {
        let [before, add, after] = text::ADD_FIRST_REPOSITORY;
        let link = button("add-first-repository", add)
            .link()
            .on_click(click(sends(&self.form, || C::ManageRepos(true))));
        let words = |words: &'static str| div().child(words.trim());
        row()
            .flex_wrap()
            .gap_x(px(4.0))
            .mt(px(8.0))
            .text_color(rgba(colors(cx).text_secondary))
            .child(words(before))
            .child(link)
            .child(words(after))
    }

    fn body(&self, form: &ChartForm, window: &Window, cx: &App) -> impl IntoElement {
        let (request, busy) = (&form.request, form.busy);
        let wait = tick_box(
            "wait",
            text::WAIT_LABEL,
            request.wait,
            busy,
            gives(&self.form, C::Wait),
        );
        let roll_back = tick_box(
            "roll-back",
            text::ROLL_BACK_LABEL,
            request.rollback_on_failure,
            busy,
            gives(&self.form, C::RollBackOnFailure),
        );
        let content = column()
            .child(facts(form.facts(), cx))
            .when(form.needs_repo(), |this| this.child(self.first_repo(cx)))
            .child(self.fields(form, cx))
            .child(self.values(form, cx))
            .child(div().mt(px(12.0)).child(wait))
            .child(div().mt(px(8.0)).child(roll_back))
            .children(self.preview(cx));
        // The title, the error and the buttons stay in view in a small window.
        let height =
            window.viewport_size().height - px(if form.error.is_some() { 330.0 } else { 180.0 });
        let scrolled = div()
            .id("form")
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .max_h(height)
            .child(content);
        let error = form.error.clone().map(|text| dialogs::error(text, cx));
        column().child(scrolled).children(error)
    }

    fn buttons(&self, form: &ChartForm, cancel: &Click) -> Vec<AnyElement> {
        let mut buttons = Vec::new();
        if !form.is_upgrade() {
            let manage = button("manage-repositories", text::MANAGE_REPOSITORIES)
                .link()
                .disabled(form.busy)
                .on_click(click(sends(&self.form, || C::ManageRepos(true))));
            buttons.push(manage.into_any_element());
            buttons.push(div().flex_1().into_any_element());
        }
        let preview = button("preview", form.preview_label())
            .secondary_if(form.can_preview())
            .on_click(click(sends(&self.form, || C::Preview)));
        buttons.push(cancel_button(cancel, form.applying));
        buttons.push(preview.into_any_element());
        let apply = sends(&self.form, || C::Apply);
        buttons.push(apply_button(
            form.apply_label(),
            form.can_apply(),
            form.blocked(),
            apply,
        ));
        buttons
    }
}

impl Render for ChartDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form = self.form.read(cx).model();
        let cancel = sends(&self.form, || C::Close);
        let body = self.body(form, window, cx).into_any_element();
        let buttons = self.buttons(form, &cancel);
        let modal = Modal {
            id: "chart-dialog",
            title: form.title().into(),
            width: 760.0,
            cancel,
            focus: None,
        };
        let layer = (0, self.repos.is_none());
        div()
            .child(modal.draw_in_layer(layer, body, buttons, window, cx))
            .children(self.repos.clone())
    }
}

// ------------------------------------------------------- repositories ---

/// Lists the chart repositories, adds and removes them, and loads their indexes
/// again.
pub struct ReposDialog {
    form: Entity<Part<ChartForm>>,
    repos: Entity<Part<Repositories>>,
    name: TextField,
    url: TextField,
    _repos: Subscription,
}

impl ReposDialog {
    fn new(form: Entity<Part<ChartForm>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let charts = form.clone();
        let changed = move |_: &mut Part<_>, ReposChanged, cx: &mut Context<_>| {
            charts.update(cx, |form, cx| form.send(C::ReposChanged, cx));
        };
        let repos = cx.new(|cx| Part::new(Repositories::default(), changed, cx));
        let field = |placeholder, message, window: &mut Window, cx: &mut App| {
            let on_type = gives(&repos, message);
            TextField::new(placeholder, String::new(), on_type, window, cx)
        };
        Self {
            name: field(text::REPOSITORY_NAME, ReposMessage::TypeName, window, cx),
            url: field(
                text::REPOSITORY_URL_EXAMPLE,
                ReposMessage::TypeUrl,
                window,
                cx,
            ),
            _repos: cx.observe_in(&repos, window, |this, repos, window, cx| {
                let model = repos.read(cx).model();
                let (name, url) = (model.name.clone(), model.url.clone());
                this.name.follow(&name, window, cx);
                this.url.follow(&url, window, cx);
                cx.notify();
            }),
            form,
            repos,
        }
    }

    fn list(&self, model: &Repositories, cx: &App) -> AnyElement {
        let p = colors(cx);
        if model.repos.is_empty() {
            let nothing = dialogs::text(text::NO_REPOSITORIES, cx);
            return nothing.text_color(rgba(p.text_dimmed)).into_any_element();
        }
        let lines = model.repos.iter().map(|repo| {
            let name = repo.name.clone();
            let remove = sends(&self.repos, move || ReposMessage::Remove(name.clone()));
            let url = div().id("url").flex_1().min_w_0().truncate();
            row()
                .id(SharedString::from(format!("repository-{}", repo.name)))
                .role(Role::ListItem)
                .aria_label(repo.name.clone())
                .flex_none()
                .gap(px(10.0))
                .child(div().min_w(px(120.0)).child(repo.name.clone()))
                .child(
                    url.text_color(rgba(p.text_dimmed))
                        .tooltip(hint(repo.url.clone()))
                        .child(repo.url.clone()),
                )
                .child(
                    button("remove", "Remove")
                        .danger()
                        .outline()
                        .tooltip(text::REMOVE_REPOSITORY)
                        .disabled(model.busy)
                        .on_click(click(remove)),
                )
        });
        column()
            .id("repositories")
            .role(Role::List)
            .aria_label(text::REPOSITORIES)
            .overflow_y_scroll()
            .max_h(px(220.0))
            .mt(px(10.0))
            .gap(px(6.0))
            .children(lines)
            .into_any_element()
    }
}

impl Render for ReposDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.repos.read(cx).model();
        let busy = model.busy;
        let name = self.name.draw("new-name", text::REPOSITORY_NAME, busy);
        let url = self.url.draw("new-url", "URL", busy);
        let add = button("add-repository", "Add")
            .secondary_if(!busy)
            .on_click(click(sends(&self.repos, || ReposMessage::Add)));
        let new = row()
            .gap(px(8.0))
            .child(div().w(px(140.0)).flex_none().child(name))
            .child(div().flex_1().min_w_0().child(url))
            .child(add);
        let error = model.error.clone().map(|text| dialogs::error(text, cx));
        let body = column()
            .child(self.list(model, cx))
            .child(below(text::ADD_REPOSITORY, new, cx).mt(px(14.0)))
            .children(error);
        let close = sends(&self.form, || C::ManageRepos(false));
        let update = sends(&self.repos, || ReposMessage::UpdateIndexes);
        let buttons = vec![
            button("update-indexes", text::UPDATE_INDEXES)
                .secondary_if(!busy)
                .on_click(click(update))
                .into_any_element(),
            div().flex_1().into_any_element(),
            button("done", "Done")
                .primary()
                .on_click(click(close.clone()))
                .into_any_element(),
        ];
        let modal = Modal {
            id: "repositories-dialog",
            title: text::REPOSITORIES.into(),
            width: 520.0,
            cancel: close,
            focus: None,
        };
        modal.draw_in_layer((1, true), body, buttons, window, cx)
    }
}

// ----------------------------------------------------------- rollback ---

/// Returns a release to an earlier revision.
pub struct RollbackDialog {
    form: Entity<Part<RollbackForm>>,
    revision: DropDown,
    _form: Subscription,
}

impl RollbackDialog {
    fn new(form: Entity<Part<RollbackForm>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            _form: cx.observe_in(&form, window, |this, form, window, cx| {
                let model = form.read(cx).model();
                let revisions = model.revisions().unwrap_or_default();
                let chosen = model.revision.clone();
                this.revision.follow(revisions, &chosen, window, cx);
                cx.notify();
            }),
            revision: DropDown::new(gives(&form, RollbackMessage::Pick), window, cx),
            form,
        }
    }

    #[cfg(test)]
    pub fn form(&self) -> Entity<Part<RollbackForm>> {
        self.form.clone()
    }

    fn fields(&self, form: &RollbackForm, cx: &App) -> Option<AnyElement> {
        if form.revisions()?.is_empty() {
            let nothing = dialogs::text(text::NOTHING_TO_ROLL_BACK, cx);
            return Some(nothing.into_any_element());
        }
        let nothing = text::NO_PREVIOUS_REVISION;
        let list = &self.revision;
        let list = list.draw("revision", text::REVISION, nothing, form.busy);
        let wait = gives(&self.form, RollbackMessage::Wait);
        let wait = tick_box("wait", text::WAIT_LABEL, form.wait, form.busy, wait);
        let fields = column().mt(px(12.0)).gap(px(12.0));
        let fields = fields.child(below(text::REVISION, list, cx)).child(wait);
        Some(fields.into_any_element())
    }
}

impl Render for RollbackDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form = self.form.read(cx).model();
        let spinner = form.is_loading().then(|| {
            let spinner = Spinner::new().color(rgba(colors(cx).accent).into());
            row().justify_center().mt(px(12.0)).child(spinner)
        });
        let body = column()
            .child(facts(form.facts(), cx))
            .children(spinner)
            .children(self.fields(form, cx))
            .children(form.error.clone().map(|text| dialogs::error(text, cx)));
        let cancel = sends(&self.form, || RollbackMessage::Close);
        let apply = sends(&self.form, || RollbackMessage::Apply);
        let buttons = vec![
            cancel_button(&cancel, form.busy),
            apply_button(form.apply_label(), form.can_apply(), form.blocked(), apply),
        ];
        let modal = Modal {
            id: "rollback-dialog",
            title: form.title().into(),
            width: 420.0,
            cancel,
            focus: None,
        };
        modal.draw(body, buttons, window, cx)
    }
}

// ---------------------------------------------------------- uninstall ---

/// Asks before a release is uninstalled.
pub struct UninstallDialog {
    form: Entity<Part<UninstallForm>>,
    _form: Subscription,
}

impl UninstallDialog {
    #[cfg(test)]
    pub fn form(&self) -> Entity<Part<UninstallForm>> {
        self.form.clone()
    }

    fn new(form: Entity<Part<UninstallForm>>, cx: &mut Context<Self>) -> Self {
        Self {
            _form: cx.observe(&form, |_, _, cx| cx.notify()),
            form,
        }
    }
}

/// The question, and where the names in it are.
fn question(form: &UninstallForm) -> (String, Vec<Range<usize>>) {
    let [start, rest @ ..] = text::UNINSTALL_QUESTION;
    let mut question = start.to_string();
    let mut names = Vec::new();
    for (name, after) in form.subject().into_iter().zip(rest) {
        let from = question.len();
        question.push_str(name);
        names.push(from..question.len());
        question.push_str(after);
    }
    (question, names)
}

impl Render for UninstallDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = colors(cx);
        let form = self.form.read(cx).model();
        let (question, names) = question(form);
        let bold = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..HighlightStyle::default()
        };
        let names = names.into_iter().map(|name| (name, bold));
        let body = column()
            .child(
                div()
                    .mt(px(8.0))
                    .text_color(rgba(p.text_secondary))
                    .child(StyledText::new(question).with_highlights(names)),
            )
            .child(dialogs::text(text::UNINSTALL_WARNING, cx).text_color(rgba(p.warning)))
            .children(form.error.clone().map(|text| dialogs::error(text, cx)));
        let cancel = sends(&self.form, || UninstallMessage::Close);
        let apply = sends(&self.form, || UninstallMessage::Apply);
        let buttons = vec![
            cancel_button(&cancel, form.busy),
            unless(
                button("apply", form.apply_label())
                    .danger()
                    .outline()
                    .disabled(form.busy)
                    .on_click(click(apply)),
                form.blocked(),
            )
            .into_any_element(),
        ];
        let modal = Modal {
            id: "uninstall-dialog",
            title: text::UNINSTALL_TITLE.into(),
            width: 420.0,
            cancel,
            focus: None,
        };
        modal.draw(body, buttons, window, cx)
    }
}
