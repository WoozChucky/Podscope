//! The symbols of the pages as lines, so that they look alike in both
//! interfaces. The characters for them come in many styles, and some are drawn
//! as small coloured pictures.

const CIRCLE: &str = "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17z";
const CUBE: &str = "M12 3l8 4.5v9L12 21l-8-4.5v-9z";

/// A lock, for clusters that are read-only.
pub const LOCK: &[&str] = &["M6 11h12v9H6z", "M8.5 11V8a3.5 3.5 0 0 1 7 0v3"];
pub const OPEN_LOCK: &[&str] = &["M6 11h12v9H6z", "M8.5 11V7a3.5 3.5 0 0 1 6.9-.8"];

/// Strokes on a 24 by 24 grid. A plugin can have a symbol that is not known
/// here, which is then shown as the text that it is.
pub fn strokes(symbol: &str) -> Option<&'static [&'static str]> {
    Some(match symbol {
        // The arrows of what opens and closes.
        "▸" => &["M9 6l6 6-6 6"],
        "▾" => &["M6 9l6 6 6-6"],
        // A gauge.
        "◎" => &["M4.6 18a9 9 0 1 1 14.8 0", "M12 14l4-5.5"],
        // Servers.
        "⌧" => &["M4 4h16v6.5H4z", "M4 13.5h16V20H4z", "M8 7.2h.01M8 16.8h.01"],
        // What is inside of a frame.
        "▣" => &[
            "M4 8V4h4M16 4h4v4M20 16v4h-4M8 20H4v-4",
            "M9 9h6v6H9z",
        ],
        "≔" => &["M9 6h11M9 12h11M9 18h11", "M4.5 6h.01M4.5 12h.01M4.5 18h.01"],
        "∿" => &["M3 12h4l3-7 4 14 3-7h4"],
        // A coin.
        "$" => &[
            CIRCLE,
            "M14.8 9.4c-.5-1-1.5-1.5-2.8-1.5-1.6 0-2.7.8-2.7 2 0 2.8 5.5 1.4 5.5 4.2 0 1.2-1.2 2-2.8 2-1.3 0-2.4-.5-2.9-1.5",
            "M12 6.3v1.6M12 16.1v1.6",
        ],
        "⬢" => &[CUBE, "M4 7.5l8 4.5 8-4.5", "M12 12v9"],
        "⬡" => &[CUBE],
        "◇" => &["M12 4l8 8-8 8-8-8z"],
        // Sliders.
        "⚙" => &[
            "M4 7h8M18 7h2M4 17h2M12 17h8",
            "M15 4.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5z",
            "M9 14.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5z",
        ],
        // One that is connected to two.
        "⛯" => &[
            "M9 3h6v5H9zM3 16h6v5H3zM15 16h6v5h-6z",
            "M12 8v4M6 16v-4h12v4",
        ],
        // A disk.
        "⬒" | "⛁" => &[
            "M12 3c4.4 0 8 1.3 8 3s-3.6 3-8 3-8-1.3-8-3 3.6-3 8-3z",
            "M4 6v12c0 1.7 3.6 3 8 3s8-1.3 8-3V6",
            "M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3",
        ],
        // Scales.
        "⚖" => &["M12 4v16M8 20h8M5 7h14", "M5 7l-2.5 6h5zM19 7l-2.5 6h5z"],
        // A shield.
        "⛨" => &["M12 3l8 3v6c0 4.5-3.2 7.6-8 9-4.8-1.4-8-4.5-8-9V6z", "M9 12l2 2 4-4"],
        // A chip.
        "▦" => &[
            "M6 6h12v12H6z",
            "M10 10h4v4h-4z",
            "M9 6V3M15 6V3M9 21v-3M15 21v-3M6 9H3M6 15H3M21 9h-3M21 15h-3",
        ],
        // A screen.
        "⚒" => &["M3 4h18v12H3z", "M9 20h6M12 16v4"],
        // A wheel.
        "⎈" => &[
            "M12 6a6 6 0 1 0 0 12 6 6 0 0 0 0-12z",
            "M12 2.5V9.5M12 14.5v7M2.5 12h7M14.5 12h7",
            "M5.3 5.3l4.9 4.9M13.8 13.8l4.9 4.9M18.7 5.3l-4.9 4.9M10.2 13.8l-4.9 4.9",
        ],
        // Branches.
        "⧉" => &[
            "M6 8.5v7M18 11c0 4-7 2.5-11 5.5",
            "M6 3.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5z",
            "M6 15.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5z",
            "M18 6a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5z",
        ],
        // Layers.
        "⌗" => &["M12 4l9 4.5-9 4.5-9-4.5z", "M3 13.5l9 4.5 9-4.5"],
        // A picture.
        "◫" => &["M4 4h16v16H4z", "M4 16l5-5 5 5 2.5-2.5L20 17", "M15.5 8.5h.01"],
        // A bell.
        "✉" => &["M6 17v-6a6 6 0 0 1 12 0v6l1.5 1.5h-15z", "M10 21h4"],
        // A key.
        "☁" => &["M8 11a4.5 4.5 0 1 0 0 9 4.5 4.5 0 0 0 0-9z", "M11.2 12.3L20 3.5M16 7.5l3 3"],
        "⋯" => &["M5 12h.01M12 12h.01M19 12h.01"],
        "↕" => &["M12 3v18", "M8 7l4-4 4 4M8 17l4 4 4-4"],
        "⇆" => &["M3 8h14M13.5 4.5L17 8l-3.5 3.5", "M21 16H7M10.5 12.5L7 16l3.5 3.5"],
        // Those of the search.
        "⌾" => &[CIRCLE, "M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6z"],
        "◐" => &[CIRCLE, "M12 3.5v17"],
        "◧" => &["M3.5 5h17v14h-17z", "M9.5 5v14"],
        "✦" => &["M12 3l2.2 6.8L21 12l-6.8 2.2L12 21l-2.2-6.8L3 12l6.8-2.2z"],
        "↗" => &["M7 17L17 7M9 7h8v8"],
        "?" => &[CIRCLE, "M9.5 9.5a2.5 2.5 0 1 1 3.7 2.2c-.8.4-1.2 1-1.2 1.8M12 16.5h.01"],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::navigation::{nav_rows, nav_sections};
    use crate::palette::PAGES;

    #[test]
    fn all_pages_have_a_symbol_that_can_be_drawn() {
        for (_, symbol, name) in PAGES {
            assert!(strokes(symbol).is_some(), "{name}: {symbol}");
        }
        let open = ["Flux", "Sources", "Image Automation", "Notifications"].map(String::from);
        let rows = nav_rows(&nav_sections(&[], false, &[]), &open);
        assert!(rows.len() > 25, "{}", rows.len());
        for row in rows {
            let symbol = row.icon.as_deref();
            let is_known = symbol.is_none_or(|symbol| strokes(symbol).is_some());
            assert!(is_known, "{}", row.label);
        }
    }
}
