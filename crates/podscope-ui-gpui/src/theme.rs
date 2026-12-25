//! Gives the components of GPUI Kit the colours of Podscope.

use std::rc::Rc;

use gpui_kit::component::scroll::ScrollbarMode;
use gpui_kit::component::{ActiveTheme, Theme as KitTheme, ThemeConfig, ThemeMode};
use gpui_kit::{px, App, SharedString};
use podscope_core::theme::{palette, Palette};
use podscope_settings::Theme;
use serde_json::json;

pub fn current(cx: &App) -> Theme {
    match cx.theme().is_dark() {
        true => Theme::Dark,
        false => Theme::Light,
    }
}

/// The colours to draw with. `rgba` makes a colour of GPUI from each.
pub fn colors(cx: &App) -> &'static Palette {
    palette(current(cx))
}

pub fn apply(theme: Theme, cx: &mut App) {
    let p = palette(theme);
    let hex = |color: u32| format!("#{color:08x}");
    let mut config = ThemeConfig::default();
    config.name = "Podscope".into();
    config.mode = match theme {
        Theme::Dark => ThemeMode::Dark,
        Theme::Light => ThemeMode::Light,
    };
    config.font_size = Some(14.0);
    config.font_family = Some("Segoe UI".into());
    // Windows 10 does not come with the first one.
    let fonts = cx.text_system().all_font_names();
    let mut mono = ["Cascadia Code", "Consolas"].into_iter();
    config.mono_font_family = mono
        .find(|name| fonts.iter().any(|font| font == name))
        .map(SharedString::from);
    config.mono_font_size = Some(12.0);
    config.radius = Some(3);
    config.radius_lg = Some(3);

    let c = &mut config.colors;
    let some = |color: u32| Some(SharedString::from(hex(color)));
    c.background = some(p.bg_main);
    c.foreground = some(p.text_primary);
    c.muted_foreground = some(p.text_dimmed);
    c.border = some(p.border);
    c.input = some(p.border);
    c.ring = some(p.accent);
    c.caret = some(p.text_code);
    c.selection = some(p.yaml_selection);
    c.accent = some(p.hover);
    c.accent_foreground = some(p.text_accent);
    c.popover = some(p.bg_primary);
    c.popover_foreground = some(p.text_primary);
    c.primary = some(p.accent);
    c.primary_foreground = some(p.on_accent);
    c.primary_hover = some(p.accent_hover);
    c.primary_active = some(p.accent_hover);
    c.secondary = some(p.bg_primary);
    c.secondary_foreground = some(p.text_primary);
    c.secondary_hover = some(p.hover);
    c.secondary_active = some(p.hover);
    c.button_secondary = some(p.btn_default);
    c.button_secondary_foreground = some(p.btn_text);
    c.button_secondary_hover = some(p.btn_hover);
    c.button_secondary_active = some(p.btn_hover);
    c.danger = some(p.error);
    c.danger_foreground = some(p.on_error);
    c.link = some(p.accent);
    c.link_hover = some(p.accent_hover);
    c.link_active = some(p.accent_hover);
    // What is below it can be seen, such as the marks of rows.
    c.scrollbar = some(0x00000000);
    c.scrollbar_thumb = some(p.scrollbar);
    c.scrollbar_thumb_hover = some(p.scrollbar_hover);
    c.title_bar = some(p.bg_main);
    c.title_bar_border = some(p.border);

    // The names are those of `yaml::style_name`.
    let color = |color: u32| json!({ "color": hex(color) });
    config.highlight = serde_json::from_value(json!({
        "editor.background": hex(p.bg_code),
        "editor.foreground": hex(p.text_code),
        "editor.line_number": hex(p.text_dimmed),
        "editor.active_line_number": hex(p.text_dimmed),
        "syntax": {
            "property": color(p.yaml_key),
            "string": color(p.yaml_text),
            "number": color(p.yaml_number),
            "boolean": color(p.yaml_word),
            "comment": { "color": hex(p.yaml_dim), "font_style": "italic" },
            "punctuation": color(p.yaml_dim),
        }
    }))
    .ok();
    KitTheme::update(cx, |kit| {
        kit.scrollbar_mode = ScrollbarMode::Always;
        // Clear of the title bar and the status bar. Messages slide in from 96
        // pixels above their place and take the clicks on what they pass.
        kit.notification.margins.top = px(136.0);
        kit.notification.margins.bottom = px(36.0);
        kit.apply_config(&Rc::new(config));
    });
}
