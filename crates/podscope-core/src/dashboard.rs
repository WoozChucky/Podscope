//! What the dashboards of Flux and External Secrets have in common: warnings,
//! cards with numbers, and tables of what there is to look at.

use crate::grid::{Cell, Column, Grid, GridMessage, Sheet};
use crate::model::{Context, Model};
use crate::object_menu::{DetailTab, Jump, JumpTo};
use crate::page::Page;

/// A number that leads to a page.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub count: String,
    pub label: &'static str,
    /// What the number is made of.
    pub detail: String,
    /// The class of a dot, if the number tells how things are.
    pub state: Option<&'static str>,
    pub page: Page,
}

/// A table with its heading.
pub struct Section {
    pub title: &'static str,
    /// How many things there are to look at.
    pub badge: usize,
    /// Above the table, or instead of it.
    pub note: Option<String>,
    /// Each row leads to the object that it is about.
    pub sheet: Sheet<Jump>,
    /// Below the table.
    pub more: Option<String>,
}

impl Section {
    /// `key` is where the columns are kept in the settings.
    pub(crate) fn new(title: &'static str, key: &str, columns: &[&'static str]) -> Self {
        let columns = columns.iter().map(|name| {
            let column = Column::new(*name);
            Column {
                // Every table here has a message or a list of names at its end,
                // which can take all there is.
                takes_rest: matches!(*name, "Message" | "External secret" | "Provider"),
                high_first: matches!(*name, "Count" | "External secrets"),
                is_needed: matches!(*name, "Name" | "Object" | "Secret"),
                ..column
            }
        });
        Self {
            title,
            badge: 0,
            note: None,
            sheet: Sheet::new(Grid::load(key, columns.collect())),
            more: None,
        }
    }
}

/// The page from top to bottom.
#[derive(Default)]
pub struct Board {
    pub warning: Option<String>,
    pub cards: Vec<Card>,
    pub sections: Vec<Section>,
}

impl Board {
    pub(crate) fn update<T: Model>(
        &mut self,
        section: usize,
        message: GridMessage,
        cx: &mut Context<T>,
    ) {
        if let Some(section) = self.sections.get_mut(section) {
            section.sheet.update(message, cx);
        }
    }

    pub(crate) fn fill(
        &mut self,
        section: usize,
        note: Option<String>,
        rows: impl IntoIterator<Item = (Jump, Vec<Cell>)>,
    ) {
        let section = &mut self.sections[section];
        section.note = note;
        section.sheet.set_rows(rows.into_iter().collect());
    }
}

/// To the details of an object on this page.
pub(crate) fn jump(page: Page, kind: &str, namespace: &str, name: &str, tab: DetailTab) -> Jump {
    let to = JumpTo::Object {
        kind: kind.to_string(),
        namespace: namespace.to_string(),
        name: name.to_string(),
        tab,
    };
    Jump { page, to }
}
