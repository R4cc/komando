//! Source exports plus individually tuned native palettes; conversion happens once.

use std::{collections::BTreeMap, sync::LazyLock};
use serde::Deserialize;
use super::{ThemeColors, ThemeSpec};

#[derive(Deserialize)]
struct Source<'a> {
    id: &'a str,
    name: &'a str,
    source: &'a str,
    #[serde(borrow)]
    styles: BTreeMap<&'a str, BTreeMap<&'a str, &'a str>>,
}

static SOURCES: LazyLock<Vec<Source<'static>>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../assets/themes/catalog.json")).expect("bundled theme catalog")
});

type Refinements<'a> = BTreeMap<&'a str, BTreeMap<&'a str, BTreeMap<&'a str, &'a str>>>;
static REFINEMENTS: LazyLock<Refinements<'static>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../assets/themes/refinements.json")).expect("bundled theme refinements")
});

pub(super) fn load(dark: bool) -> Vec<ThemeSpec> {
    let mode = if dark { "dark" } else { "light" };
    SOURCES.iter().map(|source| {
        let base = &source.styles[mode];
        let overrides = &REFINEMENTS[source.id][mode];
        let color = |key: &str| {
            let value = overrides.get(key).or_else(|| base.get(key)).unwrap_or_else(|| panic!("{} missing {key}", source.name));
            parse_color(value).unwrap_or_else(|e| panic!("{} {key}: {e}", source.name))
        };
        ThemeSpec {
            id: source.id, name: source.name, source: source.source, dark,
            colors: ThemeColors::read(&color),
        }
    }).collect()
}

pub(super) fn parse_color(value: &str) -> Result<u32, String> {
    let value = value.trim();
    let hsla = if let Some(hex) = value.strip_prefix('#') {
        let expanded;
        let hex = if hex.len() == 3 || hex.len() == 4 {
            expanded = hex.chars().flat_map(|c| [c, c]).collect::<String>();
            expanded.as_str()
        } else { hex };
        if hex.len() != 6 && hex.len() != 8 { return Err(format!("invalid hex {value}")); }
        let rgb = u32::from_str_radix(&hex[..6], 16).map_err(|e| e.to_string())?;
        if hex.len() == 8 && &hex[6..] != "ff" && &hex[6..] != "FF" { return Err(format!("non-opaque token {value}")); }
        return Ok(rgb);
    } else if let Some(args) = value.strip_prefix("oklch(").and_then(|s| s.strip_suffix(')')) {
        let mut parts = args.split_whitespace();
        let mut next = || -> Result<f32, String> {
            parts.next().ok_or_else(|| format!("invalid OKLCH {value}"))?.parse().map_err(|e: std::num::ParseFloatError| e.to_string())
        };
        let (l, c, h) = (next()?, next()?, next()?);
        if parts.next().is_some() || !l.is_finite() || !c.is_finite() || !h.is_finite() {
            return Err(format!("invalid OKLCH {value}"));
        }
        gpui_component::oklch(l, c, h)
    } else if value == "hsl(0 0% 0%)" {
        return Ok(0);
    } else { return Err(format!("unsupported bundled color {value}")); };
    let rgba: gpui::Rgba = hsla.into();
    let channel = |v: f32| (v.clamp(0., 1.) * 255.).round() as u32;
    Ok((channel(rgba.r) << 16) | (channel(rgba.g) << 8) | channel(rgba.b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn komando_default_keeps_the_supplied_colors() {
        let source = SOURCES.iter().find(|s| s.id == crate::theme::DEFAULT_THEME).unwrap();
        for dark in [false, true] {
            let styles = &source.styles[if dark { "dark" } else { "light" }];
            let expected = ThemeColors::read(&|key| parse_color(&styles[key]).unwrap());
            let resolved = load(dark).into_iter().find(|t| t.id == crate::theme::DEFAULT_THEME).unwrap();
            assert_eq!(resolved.colors, expected, "the supplied default must not inherit palette refinements");
            assert_eq!(resolved.colors.background == 0, dark);
        }
    }

    #[test]
    fn css_tokens_preserve_hex_and_convert_oklch() {
        assert_eq!(parse_color("#FFF").unwrap(), 0xffffff);
        assert_eq!(parse_color("#FFFF").unwrap(), 0xffffff);
        assert_eq!(parse_color("#c96442").unwrap(), 0xc96442);
        assert_eq!(parse_color("oklch(0 0 0)").unwrap(), 0);
        assert_eq!(parse_color("oklch(1 0 0)").unwrap(), 0xffffff);
        assert_eq!(parse_color("oklch(0.985 0 0)").unwrap(), 0xfafafa);
        assert!(parse_color("oklch(NaN 0 0)").is_err());
        assert!(parse_color("#12345").is_err());
    }
}
