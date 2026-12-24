//! Draws only the rows of a long table that are in view, with spare ones around
//! them. The page would need hundreds of megabytes for thousands of rows.
//!
//! Empty rows as high as those that are left out take their place, so the page
//! scrolls as if all were there.

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};

use dioxus::prelude::*;

/// Tables up to this size have all their rows.
const FEW: usize = 200;
/// How many rows are drawn above and below those in view, so that fast
/// scrolling finds them there.
const SPARE: usize = 40;
/// How many rows are always there at both ends, where Tab enters the table, and
/// around the row with the focus, which must not lose it.
const NEAR: usize = 8;

/// Tells which row is the first in view, how many fit, and how high they are.
/// The first one is rounded, so that not every step of scrolling draws rows.
const WATCH: &str = r#"
    const [id, step] = await dioxus.recv();
    const rows = document.getElementById(id);
    const box = rows?.closest(".page-body");
    if (!box) return;
    let height = 0;
    let told = "";
    let isAsked = false;
    const measure = () => {
        const drawn = [...rows.children].filter((row) => !row.classList.contains("row-space"));
        const heights = drawn.map((row) => row.getBoundingClientRect().height);
        // Those beside left out rows are half a pixel lower.
        const now = heights.sort((a, b) => a - b)[heights.length >> 1];
        if (now > 0) height = now;
    };
    const look = () => {
        isAsked = false;
        if (!rows.isConnected) {
            box.removeEventListener("scroll", ask);
            sizes.disconnect();
            return;
        }
        if (!height) return;
        const view = box.getBoundingClientRect();
        const above = view.top - rows.getBoundingClientRect().top;
        const first = Math.max(0, Math.floor(above / height / step) * step);
        const count = Math.ceil(view.height / height) + step;
        const news = [first, count, height];
        if (told === String(news)) return;
        told = String(news);
        dioxus.send(news);
    };
    const ask = () => {
        if (isAsked) return;
        isAsked = true;
        requestAnimationFrame(look);
    };
    const sizes = new ResizeObserver(() => { measure(); ask(); });
    sizes.observe(box);
    sizes.observe(rows.parentElement);
    box.addEventListener("scroll", ask, { passive: true });
    await new Promise(() => {});
"#;

/// The rows in view, as the page told them last.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Seen {
    first: usize,
    count: usize,
    /// How high a row is.
    height: f64,
}

/// A piece of the table from top to bottom.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Rows(Range<usize>),
    /// Rows that are left out.
    Space(Range<usize>),
}

#[derive(Clone, Copy)]
pub struct TableView {
    id: usize,
    seen: Signal<Seen>,
    /// Drawing does not depend on it: what gets the focus is there already.
    focused: CopyValue<Option<usize>>,
}

pub fn use_table_view() -> TableView {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    use_hook(|| TableView {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        // Close to what the page tells once it is there.
        seen: Signal::new(Seen {
            first: 0,
            count: 40,
            height: 32.0,
        }),
        focused: CopyValue::new(None),
    })
}

impl TableView {
    /// The id for the `tbody` with the rows.
    pub fn id(self) -> String {
        format!("table-rows-{}", self.id)
    }

    /// Follows what is in view, once the `tbody` is there.
    pub fn watch(mut self) {
        let mut eval = document::eval(WATCH);
        let _ = eval.send((self.id(), NEAR));
        spawn(async move {
            while let Ok((first, count, height)) = eval.recv().await {
                let seen = Seen {
                    first,
                    count,
                    height,
                };
                if *self.seen.peek() != seen {
                    self.seen.set(seen);
                }
            }
        });
    }

    /// Keeps the row at this place, which got the focus.
    pub fn focus(mut self, place: usize) {
        self.focused.set(Some(place));
    }

    /// What to draw of a table with this many rows. `keep` are places that are
    /// always drawn.
    pub fn pieces(self, len: usize, keep: &[usize]) -> Vec<Piece> {
        pieces(len, *self.seen.read(), *self.focused.peek(), keep)
    }

    /// An empty row in the place of those that are left out. Its stripes let it
    /// look like them when the page is faster than the rows.
    pub fn space(self, places: &Range<usize>, columns: usize) -> Element {
        let height = self.seen.read().height;
        let all = height * places.len() as f64;
        let class = match places.start % 2 {
            0 => "row-space",
            _ => "row-space odd",
        };
        rsx! {
            tr {
                key: "space-{places.start}",
                class,
                style: "height: {all}px; --row-height: {height}px;",
                aria_hidden: "true",
                td { colspan: columns as i64 }
            }
        }
    }
}

fn pieces(len: usize, seen: Seen, focused: Option<usize>, keep: &[usize]) -> Vec<Piece> {
    if len <= FEW {
        return vec![Piece::Rows(0..len)];
    }
    let around = |place: usize, spare: usize| place.saturating_sub(spare)..place + spare + 1;
    // The table can have become shorter than what was in view.
    let first = seen.first.min(len);
    let in_view = first.saturating_sub(SPARE)..first + seen.count + SPARE;
    let mut wanted = vec![0..NEAR, in_view, len - NEAR..len];
    wanted.extend(focused.map(|place| around(place, NEAR)));
    wanted.extend(keep.iter().map(|place| around(*place, 0)));
    wanted.sort_by_key(|places| places.start);

    let mut pieces = Vec::new();
    let mut rows = 0..0;
    for places in wanted {
        let (start, end) = (places.start.min(len), places.end.min(len));
        if start > rows.end {
            pieces.push(Piece::Rows(rows.clone()));
            pieces.push(Piece::Space(rows.end..start));
            rows = start..end;
        } else {
            rows.end = rows.end.max(end);
        }
    }
    pieces.push(Piece::Rows(rows));
    pieces
}

/// The class of the row at this place. Rows that are left out would confuse
/// `nth-child`.
pub fn row_class(place: usize, is_selected: bool) -> &'static str {
    match (is_selected, place % 2 == 1) {
        (true, _) => "selected",
        (false, true) => "stripe",
        (false, false) => "",
    }
}

/// The places of the texts that need the most room, a few for each column. They
/// decide how wide the columns of a table without fixed widths are.
pub fn widest<'a>(rows: impl Iterator<Item = Vec<&'a str>>) -> Vec<usize> {
    const FOR_EACH: usize = 2;
    let mut columns: Vec<Vec<(usize, usize)>> = Vec::new();
    for (place, texts) in rows.enumerate() {
        columns.resize(columns.len().max(texts.len()), Vec::new());
        for (widest, text) in columns.iter_mut().zip(texts) {
            let width = rough_width(text);
            let before = widest.iter().take_while(|(other, _)| *other >= width);
            let at = before.count();
            if at < FOR_EACH {
                widest.insert(at, (width, place));
                widest.truncate(FOR_EACH);
            }
        }
    }
    let mut places: Vec<_> = columns.into_iter().flatten().map(|(_, p)| p).collect();
    places.sort_unstable();
    places.dedup();
    places
}

/// How wide a text is compared with others. Letters differ a lot in that.
fn rough_width(text: &str) -> usize {
    let width = |letter| match letter {
        'i' | 'j' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '|' => 2,
        'f' | 'r' | 't' | ' ' | '-' | '/' | '(' | ')' => 3,
        'm' | 'w' | 'M' | 'W' | '@' | '%' => 7,
        'A'..='Z' => 6,
        _ => 5,
    };
    text.chars().map(width).sum()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    fn seen(first: usize) -> Seen {
        Seen {
            first,
            count: 30,
            height: 32.0,
        }
    }

    fn drawn(pieces: &[Piece]) -> usize {
        let rows = pieces.iter().map(|piece| match piece {
            Piece::Rows(places) => places.len(),
            Piece::Space(_) => 0,
        });
        rows.sum()
    }

    #[test]
    fn a_short_table_has_all_its_rows() {
        assert_eq!(pieces(0, seen(0), None, &[]), [Piece::Rows(0..0)]);
        let all = pieces(FEW, seen(100), Some(3), &[7]);
        assert_eq!(all, [Piece::Rows(0..FEW)]);
    }

    #[test]
    fn a_long_table_has_the_rows_in_view_and_its_ends() {
        assert_eq!(
            pieces(5000, seen(0), None, &[]),
            [
                Piece::Rows(0..70),
                Piece::Space(70..4992),
                Piece::Rows(4992..5000)
            ]
        );
        assert_eq!(
            pieces(5000, seen(1000), None, &[]),
            [
                Piece::Rows(0..8),
                Piece::Space(8..960),
                Piece::Rows(960..1070),
                Piece::Space(1070..4992),
                Piece::Rows(4992..5000)
            ]
        );
        assert_eq!(
            pieces(5000, seen(4970), None, &[]),
            [
                Piece::Rows(0..8),
                Piece::Space(8..4930),
                Piece::Rows(4930..5000)
            ]
        );
    }

    #[test]
    fn the_focus_and_the_widest_texts_stay() {
        let pieces = pieces(5000, seen(1000), Some(2000), &[3, 500]);
        assert!(pieces.contains(&Piece::Rows(1992..2009)));
        assert!(pieces.contains(&Piece::Rows(500..501)));
        assert_eq!(drawn(&pieces), 8 + 1 + 110 + 17 + 8);
    }

    #[test]
    fn every_place_is_there_once_and_in_order() {
        for len in [201, 250, 5000] {
            for first in [0, 8, 48, 160, 240, 4999, 9000] {
                for focused in [None, Some(0), Some(100), Some(6000)] {
                    let mut next = 0;
                    for piece in pieces(len, seen(first), focused, &[0, 150, 7000]) {
                        let (Piece::Rows(places) | Piece::Space(places)) = piece;
                        assert_eq!(places.start, next);
                        assert!(places.end > next);
                        next = places.end;
                    }
                    assert_eq!(next, len);
                }
            }
        }
    }

    /// Rows can go while the page still tells what was in view before.
    #[test]
    fn a_table_that_became_shorter_shows_its_end() {
        let pieces = pieces(300, seen(4000), None, &[]);
        assert_eq!(pieces.last(), Some(&Piece::Rows(260..300)));
    }

    /// Dioxus checks the keys of the rows itself when it draws them again.
    #[test]
    fn only_the_rows_that_came_into_view_are_made() {
        use dioxus::core::{Mutation, Mutations};

        fn table(shared: Rc<Cell<Option<TableView>>>) -> Element {
            let view = use_table_view();
            shared.set(Some(view));
            let rows = view.pieces(5000, &[]).into_iter();
            let rows = rows.flat_map(|piece| match piece {
                Piece::Space(places) => vec![view.space(&places, 1)],
                Piece::Rows(places) => places
                    .map(|place| rsx! { tr { key: "{place}", td { "{place}" } } })
                    .collect(),
            });
            rsx! { tbody { {rows} } }
        }
        let made = |edits: &Mutations| {
            let made = |edit: &&Mutation| matches!(edit, Mutation::LoadTemplate { .. });
            edits.edits.iter().filter(made).count()
        };

        let shared = Rc::new(Cell::new(None));
        let mut dom = VirtualDom::new_with_props(table, shared.clone());
        // The table, the rows, and the space.
        assert_eq!(made(&dom.rebuild_to_vec()), 1 + 80 + 8 + 1);
        let mut view = shared.get().unwrap();
        let look = |first| Seen {
            first,
            count: 40,
            height: 32.0,
        };
        dom.in_runtime(|| view.seen.set(look(8)));
        // Eight rows further down, and the space below them.
        assert_eq!(made(&dom.render_immediate_to_vec()), 8 + 1);
        dom.in_runtime(|| view.seen.set(look(3000)));
        assert_eq!(made(&dom.render_immediate_to_vec()), 120 + 2);
        dom.in_runtime(|| view.seen.set(look(0)));
        assert_eq!(made(&dom.render_immediate_to_vec()), 72 + 1);
    }

    #[test]
    fn stripes_follow_the_place() {
        assert_eq!(row_class(0, false), "");
        assert_eq!(row_class(1, false), "stripe");
        assert_eq!(row_class(1, true), "selected");
    }

    #[test]
    fn the_widest_texts_are_found_for_each_column() {
        let rows = [
            vec!["a", "Ready"],
            vec!["mmmm", "Not ready"],
            vec!["iiiiii", "Ready"],
            vec!["a-long-name", "Ready"],
            vec!["b", ""],
        ];
        // The two widest names, and the two widest states.
        assert_eq!(widest(rows.into_iter()), [0, 1, 3]);
        assert!(widest(std::iter::empty()).is_empty());
    }
}
