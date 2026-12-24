//! The colours of both themes, by the names they have in the style sheet of the
//! web front end. Which text goes on which background was chosen there for a
//! contrast of at least 4.5:1.

use podscope_settings::Theme;

macro_rules! palettes {
    ($($name:ident: $dark:literal, $light:literal;)+) => {
        /// Colours as `0xRRGGBBAA`.
        #[derive(Debug, PartialEq)]
        pub struct Palette {
            $(pub $name: u32,)+
        }

        const DARK: Palette = Palette { $($name: $dark,)+ };
        const LIGHT: Palette = Palette { $($name: $light,)+ };

        #[cfg(test)]
        const TOKENS: &[(&str, u32, u32)] = &[$((stringify!($name), $dark, $light),)+];
    };
}

palettes! {
    bg_main: 0x12161cff, 0xeef2f6ff;
    bg_primary: 0x1a2029ff, 0xffffffff;
    bg_secondary: 0x12161cff, 0xeef2f6ff;
    bg_sidebar: 0x171d25ff, 0xf7f9fbff;
    bg_logo: 0x2b3543ff, 0xdfe6eeff;
    bg_tabs: 0x161b23ff, 0xe6ecf2ff;
    border: 0x2a3340ff, 0xc9d3deff;
    border_faint: 0x323d4cff, 0xdde4ecff;
    text_primary: 0xc3ccd8ff, 0x2c3848ff;
    text_secondary: 0x9aa6b5ff, 0x4f5d70ff;
    text_accent: 0xf2f5f9ff, 0x121a24ff;
    text_dimmed: 0x98a5b6ff, 0x586679ff;
    accent: 0x4cc2b4ff, 0x0b6f66ff;
    accent_hover: 0x6fd3c7ff, 0x095a53ff;
    on_accent: 0x08201dff, 0xffffffff;
    ok: 0x5fc98aff, 0x1c7442ff;
    warning: 0xe8a33dff, 0x8a5200ff;
    error: 0xf47c7cff, 0xb3261eff;
    on_error: 0x240808ff, 0xffffffff;
    error_text: 0xf58f8fff, 0xb3261eff;
    notice: 0xf2d27aff, 0x755800ff;
    unknown: 0x3c4757ff, 0xc5cfdaff;
    stripe: 0x1d242eff, 0xf4f7faff;
    selected: 0x1f3237ff, 0xd5e8e6ff;
    hover: 0x252e3aff, 0xe9eff4ff;
    btn_default: 0x2f3a48ff, 0x4f5d70ff;
    btn_hover: 0x3c495aff, 0x3d495aff;
    btn_text: 0xf2f5f9ff, 0xffffffff;
    active_bg: 0x4cc2b424, 0x0b6f661f;
    bg_code: 0x0d1015ff, 0xf7f9fbff;
    text_code: 0xd5dce6ff, 0x1f2937ff;
    yaml_key: 0x5ecbbeff, 0x0b6f66ff;
    yaml_text: 0xd9c79aff, 0x6b5200ff;
    yaml_number: 0xf0a070ff, 0xa63c06ff;
    yaml_word: 0x9db8ffff, 0x2f4fc0ff;
    yaml_dim: 0x8592a3ff, 0x5c6a7cff;
    yaml_selection: 0x4cc2b455, 0x0b6f6640;
    logs_bg: 0x0d1015ff, 0xffffffff;
    logs_fg: 0xe4e9f0ff, 0x1f2937ff;
    logs_hover: 0x1c232dff, 0xe4eef0ff;
    logs_match: 0x4cc2b4ff, 0x0b6f66ff;
    row_border: 0x2a334080, 0xc9d3de80;
    bg_ok_tint: 0x15271eff, 0xe3f4eaff;
    bg_err_tint: 0x2c191bff, 0xfbe9e8ff;
    bg_warn_tint: 0x2b2314ff, 0xfbf0dcff;
    cost_1: 0x4153e1ff, 0x3441cbff;
    cost_2: 0xf34d00ff, 0xf35417ff;
    cost_3: 0x1a9a5fff, 0x039e5fff;
    cost_4: 0xc371f6ff, 0xb06adcff;
    cost_5: 0x96497eff, 0x773963ff;
    cost_rest: 0x8a96a6ff, 0x6f7b8bff;
    shadow: 0x00000066, 0x1a24332e;
    shadow_strong: 0x000000a6, 0x1a24334d;
    scrollbar: 0x3c4757ff, 0xb4c0cdff;
    scrollbar_hover: 0x55637aff, 0x93a2b3ff;
}

pub fn palette(theme: Theme) -> &'static Palette {
    match theme {
        Theme::Dark => &DARK,
        Theme::Light => &LIGHT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The colours in the rule that starts with `selector`, by name.
    fn colours(selector: &str) -> Vec<(String, u32)> {
        let css = include_str!("../../podscope-ui-dioxus/assets/main.css");
        let (_, rule) = css.split_once(selector).expect("the rule is there");
        let (rule, _) = rule.split_once('}').unwrap();
        let colour = |line: &str| {
            let (name, value) = line.trim().strip_prefix("--")?.split_once(": #")?;
            let value = format!("{:f<8}", value.strip_suffix(';')?);
            Some((
                name.replace('-', "_"),
                u32::from_str_radix(&value, 16).ok()?,
            ))
        };
        let mut colours: Vec<_> = rule.lines().filter_map(colour).collect();
        colours.sort();
        colours
    }

    #[test]
    fn both_front_ends_use_the_same_colours() {
        let sorted = |pick: fn(&(&str, u32, u32)) -> u32| {
            let named = TOKENS.iter().map(|t| (t.0.to_string(), pick(t)));
            let mut colours: Vec<_> = named.collect();
            colours.sort();
            colours
        };
        assert_eq!(sorted(|t| t.1), colours(":root {"));
        assert_eq!(
            sorted(|t| t.2),
            colours("html:has([data-theme=\"light\"]) {")
        );
    }
}
