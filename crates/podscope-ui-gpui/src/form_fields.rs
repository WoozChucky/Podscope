//! The fields of a form whose content is in a model. What the user does goes to
//! the model at once, and what the model changes by itself comes back.

use std::rc::Rc;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::*;
use podscope_core::model::Model;

use crate::part::Part;
use crate::theme::colors;
use crate::widgets::{column, row};

/// Gives the model what the user typed or chose.
type OnChange = Rc<dyn Fn(String, &mut App)>;

/// A field for one line of text.
pub struct TextField {
    input: Entity<InputState>,
    _typed: Subscription,
}

impl TextField {
    pub fn new(
        placeholder: &'static str,
        initial: String,
        on_type: impl Fn(String, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(initial)
        });
        let _typed = cx.subscribe(&input, move |input, event, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                on_type(text, cx);
            }
        });
        Self { input, _typed }
    }

    /// Shows the text of the model, if that is not what is typed already.
    pub fn follow(&self, text: &str, window: &mut Window, cx: &mut App) {
        if self.input.read(cx).value() != text {
            self.input.update(cx, |input, cx| {
                input.set_value(text.to_string(), window, cx);
            });
        }
    }

    pub fn draw(&self, id: &'static str, label: &'static str, disabled: bool) -> impl IntoElement {
        Input::new(&self.input)
            .small()
            .id(id)
            .aria_label(label)
            .disabled(disabled)
    }
}

/// One entry of a [`DropDown`].
#[derive(Clone)]
struct Choice {
    value: String,
    label: SharedString,
}

impl SelectItem for Choice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &String {
        &self.value
    }
}

/// A list to choose one from, in which one can search.
pub struct DropDown {
    select: Entity<SelectState<SearchableVec<Choice>>>,
    /// Values with their labels.
    options: Vec<(String, String)>,
    chosen: String,
    _chosen: Subscription,
}

impl DropDown {
    pub fn new(
        on_choose: impl Fn(String, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let on_choose: OnChange = Rc::new(on_choose);
        let select = cx.new(|cx| {
            let nothing = SearchableVec::new(Vec::<Choice>::new());
            SelectState::new(nothing, None, window, cx).searchable(true)
        });
        let _chosen = cx.subscribe(&select, move |_, event, cx| match event {
            SelectEvent::Confirm(Some(value)) => on_choose(value.clone(), cx),
            SelectEvent::Confirm(None) => {}
        });
        Self {
            select,
            options: Vec::new(),
            chosen: String::new(),
            _chosen,
        }
    }

    /// Shows the options and the choice of the model.
    pub fn follow(
        &mut self,
        options: Vec<(String, String)>,
        chosen: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.options == options && self.chosen == chosen {
            return;
        }
        let has_others = self.options != options;
        self.options = options;
        self.chosen = chosen.to_string();
        self.select.update(cx, |select, cx| {
            if has_others {
                let choices = self.options.iter().map(|(value, label)| Choice {
                    value: value.clone(),
                    label: label.clone().into(),
                });
                select.set_items(SearchableVec::new(choices.collect::<Vec<_>>()), window, cx);
            }
            select.set_selected_value(&self.chosen, window, cx);
        });
    }

    /// `nothing` is shown while nothing is chosen.
    pub fn draw(
        &self,
        id: &'static str,
        label: &'static str,
        nothing: &'static str,
        disabled: bool,
    ) -> impl IntoElement {
        // What is chosen does not have to be one of the options.
        let shown = match self.chosen.is_empty() {
            true => SharedString::from(nothing),
            false => self.chosen.clone().into(),
        };
        Select::new(&self.select)
            .small()
            .id(id)
            .accessibility_label(label)
            .placeholder(shown)
            .disabled(disabled || self.options.is_empty())
    }
}

/// Options whose labels are their values.
pub fn plain(names: Vec<String>) -> Vec<(String, String)> {
    let names = names.into_iter();
    names.map(|name| (name.clone(), name)).collect()
}

/// A field below its label.
pub fn below(label: &'static str, field: impl IntoElement, cx: &App) -> Div {
    column()
        .min_w_0()
        .gap(px(4.0))
        .child(field_label(label, cx))
        .child(field)
}

pub fn field_label(label: &'static str, cx: &App) -> Div {
    div()
        .text_size(px(12.0))
        .text_color(rgba(colors(cx).text_secondary))
        .child(label)
}

/// Sends what is typed, chosen or ticked to a form.
pub fn gives<T: Model, V: 'static>(
    form: &Entity<Part<T>>,
    message: fn(V) -> T::Message,
) -> impl Fn(V, &mut App) + 'static {
    let form = form.clone();
    move |value, cx| form.update(cx, |form, cx| form.send(message(value), cx))
}

pub fn tick_box(
    id: &'static str,
    label: &'static str,
    checked: bool,
    disabled: bool,
    on_change: impl Fn(bool, &mut App) + 'static,
) -> impl IntoElement {
    Checkbox::new(id)
        .small()
        .label(label)
        .checked(checked)
        .disabled(disabled)
        .on_change(move |checked, _, cx| on_change(*checked, cx))
}

/// What is certain, above the fields.
pub fn facts(
    facts: impl IntoIterator<Item = (&'static str, String)>,
    cx: &App,
) -> impl IntoElement {
    let p = colors(cx);
    let facts = facts.into_iter().map(|(label, value)| {
        let name = div().w(px(110.0)).flex_none();
        row()
            .items_start()
            .gap(px(8.0))
            .child(name.text_color(rgba(p.text_secondary)).child(label))
            .child(div().flex_1().min_w_0().child(value))
    });
    column().mt(px(8.0)).gap(px(8.0)).children(facts)
}
