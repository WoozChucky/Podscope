//! The icons of buttons: plain strokes on a 24 by 24 grid, drawn for
//! this app.

use dioxus::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IconName {
    Browser,
    Copy,
    Cordon,
    Delete,
    Drain,
    Edit,
    Evict,
    ForceDelete,
    Forward,
    Layers,
    Logs,
    NewWindow,
    Only,
    Pause,
    Play,
    Pods,
    Refresh,
    Restart,
    RollBack,
    Scale,
    Split,
    Terminal,
    Uncordon,
    Upgrade,
    Values,
}

impl IconName {
    fn strokes(self) -> &'static [&'static str] {
        const CIRCLE: &str = "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17z";
        const FUNNEL: &str = "M4 5h16l-6 7.5V18l-4 2v-7.5z";
        match self {
            Self::Browser => &[
                CIRCLE,
                "M3.5 12h17",
                "M12 3.5c3.4 2.6 3.4 14.4 0 17",
                "M12 3.5c-3.4 2.6-3.4 14.4 0 17",
            ],
            Self::Copy => &["M9 8h11v13H9z", "M15 8V3H4v13h5"],
            Self::Cordon => &[CIRCLE, "M6 6l12 12"],
            Self::Delete => &[
                "M4 7h16",
                "M9 7V4h6v3",
                "M6 7l1 13h10l1-13",
                "M10 11v5.5M14 11v5.5",
            ],
            Self::Drain => &["M4 4h16v7H4z", "M12 11v9", "M8 16.5l4 4 4-4"],
            Self::Edit => &["M4 20l1-4.5L16.5 4 20 7.5 8.5 19z", "M14 6.5l3.5 3.5"],
            Self::Evict => &["M11 4H5v16h6", "M10 12h11", "M17.5 8.5L21 12l-3.5 3.5"],
            Self::ForceDelete => &["M13 3L5 14h6l-1 7 9-12h-6z"],
            Self::Forward => &[
                "M3 8h14",
                "M13.5 4.5L17 8l-3.5 3.5",
                "M21 16H7",
                "M10.5 12.5L7 16l3.5 3.5",
            ],
            Self::Layers => &["M12 4l9 4.5-9 4.5-9-4.5z", "M3 13.5l9 4.5 9-4.5"],
            Self::Logs => &["M6 3h9l4 4v14H6z", "M9 11h7M9 14.5h7M9 18h4"],
            Self::NewWindow => &["M11 5H4v15h15v-7", "M14 4h6v6", "M20 4l-8.5 8.5"],
            Self::Only => &[FUNNEL],
            Self::Pause => &["M8.5 5v14M15.5 5v14"],
            Self::Play => &["M7 4.5v15l12-7.5z"],
            Self::Pods => &[
                "M12 3l8 4.5v9L12 21l-8-4.5v-9z",
                "M4 7.5l8 4.5 8-4.5",
                "M12 12v9",
            ],
            Self::Refresh => &[
                "M5 10a7.5 7.5 0 0 1 13-3.5l2 2",
                "M20 4v4.5h-4.5",
                "M19 14a7.5 7.5 0 0 1-13 3.5l-2-2",
                "M4 20v-4.5h4.5",
            ],
            Self::Restart => &["M19.5 12a7.5 7.5 0 1 1-2.2-5.3L20 9.4", "M20 4.5v4.9h-4.9"],
            Self::RollBack => &["M4 9.5h10a5.5 5.5 0 0 1 0 11H9", "M8 5.5l-4 4 4 4"],
            Self::Scale => &["M12 3v18", "M8 7l4-4 4 4", "M8 17l4 4 4-4", "M5 12h14"],
            Self::Split => &["M3.5 5h17v14h-17z", "M12 5v14"],
            Self::Terminal => &["M3 5h18v14H3z", "M7 9.5l3 2.5-3 2.5", "M12.5 15H17"],
            Self::Uncordon => &[CIRCLE, "M8 12.5l3 3 5-6.5"],
            Self::Upgrade => &["M12 16V4", "M6.5 9.5L12 4l5.5 5.5", "M5 20h14"],
            Self::Values => &[
                "M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z",
                "M12 9.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5z",
            ],
        }
    }
}

#[component]
pub fn Icon(name: IconName) -> Element {
    rsx! {
        svg {
            width: "16",
            height: "16",
            view_box: "0 0 24 24",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "1.8",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            "aria-hidden": "true",
            for d in name.strokes() {
                path { d: "{d}" }
            }
        }
    }
}
