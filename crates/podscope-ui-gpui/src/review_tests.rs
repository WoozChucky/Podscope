//! Edits an object in a window without a screen, with a server that has only
//! this one.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::component::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{px, size, AppContext, ElementId, Role, TestAppContext, WindowHandle};
use podscope_core::object_menu::Place;
use podscope_core::page::Page;
use podscope_core::resource_table::{ResourceTable, TableMessage};
use podscope_core::review::Row;
use podscope_core::review_dialog::{Found, Reviewing};
use podscope_core::rows::RowView;
use podscope_core::test_support::{conn_to_one, OneObject};
use podscope_core::watch::RowDelta;
use serde_json::{json, Value};

use crate::object_menu::Table;
use crate::page_tests::{act, choose, click, is_there};
use crate::part::Part;
use crate::resource_list::ResourceList;
use crate::tests::{init, open_window};

struct Edit {
    window: WindowHandle<Root>,
    table: Table,
    cluster: Arc<Mutex<OneObject>>,
}

fn map() -> Value {
    let values = (0..40).map(|n| (format!("key-{n:02}"), Value::from("old")));
    json!({
        "apiVersion": "v1",
        "kind": "ConfigMap",
        "metadata": {"name": "web", "namespace": "shop", "resourceVersion": "1"},
        "data": values.collect::<serde_json::Map<_, _>>(),
    })
}

/// Opens the editor in a window of this width.
fn edit(cx: &mut TestAppContext, width: f32) -> Edit {
    init(cx);
    let (conn, cluster) = conn_to_one(map());
    let table = cx.new(|cx| {
        let place = Place::native(true);
        let model = ResourceTable::new(conn.clone(), Page::ConfigMaps, Vec::new(), place);
        let mut table = Part::new(model, |_, _, _| {}, cx);
        let row = RowView {
            namespace: "shop".into(),
            name: "web".into(),
            cells: Vec::new(),
            object: map(),
            ts: 0,
        };
        table.send(TableMessage::Rows(RowDelta::Replace(vec![row])), cx);
        table
    });
    let shown = table.clone();
    let window = open_window(cx, size(px(width), px(800.0)), |window, cx| {
        let list = cx.new(|cx| ResourceList::new(conn, shown, window, cx));
        Root::new(list, window, cx)
    });
    let edit = Edit {
        window,
        table,
        cluster,
    };
    choose(window, cx, "shop/web", "Edit YAML…");
    edit.wait(cx, |table| table.panel.editing.is_some());
    // Draws the editor, which then has the focus.
    assert!(is_there(window, cx, "edit-yaml"));
    edit
}

impl Edit {
    fn wait(&self, cx: &mut TestAppContext, is_so: impl Fn(&ResourceTable) -> bool) {
        let start = Instant::now();
        while !cx.update(|cx| is_so(self.table.read(cx).model())) {
            assert!(start.elapsed() < Duration::from_secs(20), "it never came");
            std::thread::yield_now();
            cx.run_until_parked();
        }
    }

    /// Writes in front of the text, or where the cursor is.
    fn write(&self, cx: &mut TestAppContext, text: &str) {
        act(self.window, cx, |window, cx| window.input(text, cx));
    }

    fn review(&self, cx: &mut TestAppContext) {
        click(self.window, cx, "apply");
        self.wait(cx, |table| shown(table).is_some());
        assert!(!is_there(self.window, cx, "edit-yaml"));
    }

    fn error(&self, cx: &mut TestAppContext) -> Option<String> {
        cx.update(|cx| {
            let editing = self.table.read(cx).model().panel.editing.as_ref();
            editing.unwrap().error.clone()
        })
    }

    fn texts(&self, cx: &mut TestAppContext) -> Vec<String> {
        cx.update(|cx| {
            let rows = shown(self.table.read(cx).model()).unwrap().rows();
            rows.iter().map(Row::in_words).collect()
        })
    }

    fn height_of_row(&self, cx: &mut TestAppContext, at: usize) -> f32 {
        act(self.window, cx, |window, _| {
            let row = window.find(ElementId::from(("review-row", at)));
            row.bounds().size.height.as_f32()
        })
    }
}

fn shown(table: &ResourceTable) -> Option<&Found> {
    table.panel.review.as_ref().and_then(Reviewing::shown)
}

#[gpui_kit::test]
fn a_change_is_saved_from_its_review(cx: &mut TestAppContext) {
    let edit = edit(cx, 1200.0);
    let window = edit.window;
    // The first keys go into the editor.
    edit.write(cx, "immutable");
    click(window, cx, "apply");
    let is_open = |table: &ResourceTable| table.panel.review.is_none();
    edit.wait(cx, is_open);
    let error = edit.error(cx).unwrap();
    assert!(error.contains("`apiVersion`"), "{error}");
    assert!(edit.cluster.lock().unwrap().changes.is_empty());

    // The text and the cursor are still where they were.
    edit.write(cx, ": false\n");
    edit.review(cx);
    let added = "Added: immutable: false".to_string();
    assert!(edit.texts(cx).contains(&added));
    act(window, cx, |window, cx| window.press("escape", cx));
    assert!(is_there(window, cx, "edit-yaml"));
    edit.write(cx, "x: 1\n");
    edit.review(cx);
    let texts = edit.texts(cx);
    assert!(texts.contains(&added), "{texts:?}");
    assert!(texts.contains(&"Added: x: 1".to_string()), "{texts:?}");
    assert_eq!(edit.cluster.lock().unwrap().object, map());

    click(window, cx, "save");
    edit.wait(cx, |table| table.panel.editing.is_none());
    assert!(!is_there(window, cx, "review-dialog"));
    assert_eq!(edit.cluster.lock().unwrap().object["x"], 1);
}

#[gpui_kit::test]
fn equal_lines_are_opened_with_a_click(cx: &mut TestAppContext) {
    let edit = edit(cx, 1200.0);
    edit.write(cx, "x: 1\n");
    edit.review(cx);
    let is_folded = |text: &String| text.ends_with("lines the same");
    let texts = edit.texts(cx);
    let at = texts.iter().position(is_folded).unwrap();
    let row = ElementId::from(("review-row", at));
    act(edit.window, cx, |window, cx| {
        let list = window.find("review-lines");
        assert_eq!(list.role(), Some(Role::List));
        window.within(row).click("open", cx);
    });
    let opened = edit.texts(cx);
    assert!(opened.len() > 40 && !opened.iter().any(is_folded));
    assert_eq!(opened[..at], texts[..at]);
    // The keys still scroll.
    act(edit.window, cx, |window, cx| window.press("end", cx));
    let last = ElementId::from(("review-row", opened.len() - 1));
    act(edit.window, cx, |window, _| {
        assert!(window.try_find(last).is_some());
    });
}

#[gpui_kit::test]
fn a_narrow_window_has_one_column(cx: &mut TestAppContext) {
    for (width, height) in [(1200.0, 20.0), (900.0, 40.0)] {
        let edit = edit(cx, width);
        edit.cluster.lock().unwrap().object["data"]["key-00"] = "new".into();
        edit.review(cx);
        let texts = edit.texts(cx);
        let is_changed = |text: &String| text.starts_with("Changed: key-00");
        let at = texts.iter().position(is_changed).unwrap();
        assert_eq!(edit.height_of_row(cx, at), height);
    }
}

#[gpui_kit::test]
fn what_somebody_else_changed_can_only_be_loaded_again(cx: &mut TestAppContext) {
    let edit = edit(cx, 1200.0);
    edit.cluster.lock().unwrap().object["data"]["key-00"] = "new".into();
    edit.write(cx, "x: 1\n");
    edit.review(cx);
    let window = edit.window;
    assert!(!is_there(window, cx, "save"));
    assert!(is_there(window, cx, "copy-text") && is_there(window, cx, "back"));
    click(window, cx, "load-again");
    edit.wait(cx, |table| !table.panel.editing.as_ref().unwrap().busy);
    // The new text is in the editor, which has the focus.
    assert!(is_there(window, cx, "edit-yaml"));
    edit.write(cx, "y: 1\n");
    edit.review(cx);
    let texts = edit.texts(cx);
    assert!(texts.contains(&"Added: y: 1".to_string()), "{texts:?}");
    assert!(!texts.iter().any(|text| text.contains("x: 1")), "{texts:?}");
}
