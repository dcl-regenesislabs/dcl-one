//! The rich text tags of `TextShape` and `UiText`, read as unity-explorer's TextMeshPro reads
//! them. A tag TextMeshPro knows hides; one that it doesn't, or one whose value it refuses,
//! stays in the text as written (`a <3 b` keeps its `<3`). Of the tags TextMeshPro knows, the
//! explorer draws bold, italic, strikethrough, underline, mark, color, size and link; the
//! others hide without an effect.

use bevy::color::{Color, Srgba};

/// TextMeshPro reads at most this many characters between `<` and `>` as a tag.
const MAX_TAG_CHARS: usize = 128;

/// What a tag at the start of `text` (which begins with `<`) does.
#[derive(Debug, Clone, PartialEq)]
pub enum Markup {
    Bold(bool),
    Italic(bool),
    Strike(bool),
    Underline(bool),
    /// `<mark>`, with its colour when it names a valid one
    Mark(Option<Color>),
    EndMark,
    Color(Color),
    EndColor,
    Size(FontSize),
    EndSize,
    /// `<link=label>`, None when it has no label
    Link(Option<String>),
    EndLink,
    /// a tag TextMeshPro knows that the explorer doesn't draw: hidden, without an effect
    Unsupported(String),
}

/// A `<size>` value, in the text's own font size units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FontSize {
    /// `<size=20>` or `<size=20px>`
    Absolute(f32),
    /// `<size=+5>` and `<size=-5>`: added to the text's font size
    Offset(f32),
    /// `<size=2em>` and `<size=200%>` (as 2.0): times the text's font size
    Scale(f32),
}

impl FontSize {
    /// The size this value gives a text whose font size is `base`.
    pub fn resolve(self, base: f32) -> f32 {
        match self {
            FontSize::Absolute(size) => size,
            FontSize::Offset(offset) => base + offset,
            FontSize::Scale(scale) => base * scale,
        }
    }
}

/// The tag at the start of `text`, and its length in bytes (`<` and `>` included). None when
/// `text` doesn't start with a tag TextMeshPro would read: no `>` before the next `<` or within
/// its length limit, an unknown name, or a value it refuses. Such text is drawn as written.
pub fn read_tag(text: &str) -> Option<(Markup, usize)> {
    let rest = text.strip_prefix('<')?;
    let mut close = None;
    for (count, (ix, c)) in rest.char_indices().enumerate() {
        if count >= MAX_TAG_CHARS || c == '<' {
            return None;
        }
        if c == '>' {
            close = Some(ix);
            break;
        }
    }
    let close = close?;
    let markup = parse_tag(&rest[..close])?;
    Some((markup, close + 2))
}

/// The markup of a tag's content (between `<` and `>`), or None when TextMeshPro would draw
/// the tag as text.
pub fn parse_tag(raw: &str) -> Option<Markup> {
    let tag = raw.trim();
    // the short color form, `<#FF8000>`
    if let Some(hex) = tag.strip_prefix('#') {
        return hex_color(hex).map(Markup::Color);
    }
    // the name ends at the first `=` or space; a value follows only an `=` right after it
    let name_end = tag.find(['=', ' ']).unwrap_or(tag.len());
    let name = &tag[..name_end];
    let value = tag[name_end..].strip_prefix('=');
    let name = name.to_ascii_lowercase();
    Some(match name.as_str() {
        "b" => Markup::Bold(true),
        "/b" => Markup::Bold(false),
        "i" => Markup::Italic(true),
        "/i" => Markup::Italic(false),
        "s" => Markup::Strike(true),
        "/s" => Markup::Strike(false),
        "u" => Markup::Underline(true),
        "/u" => Markup::Underline(false),
        "mark" => Markup::Mark(value.and_then(|value| hex_color(value.strip_prefix('#')?))),
        "/mark" => Markup::EndMark,
        "color" => Markup::Color(color_value(value?)?),
        "/color" => Markup::EndColor,
        "size" => Markup::Size(size_value(value?)?),
        "/size" => Markup::EndSize,
        "link" => Markup::Link(value.map(|label| label.trim_matches('"').to_owned())),
        "/link" => Markup::EndLink,
        other if KNOWN_UNSUPPORTED.contains(&other.trim_start_matches('/')) => {
            Markup::Unsupported(other.to_owned())
        }
        _ => return None,
    })
}

/// The other tags TextMeshPro reads, and the characters it replaces:
/// hidden here, drawn by neither the explorer nor as text.
const KNOWN_UNSUPPORTED: &[&str] = &[
    "a",
    "action",
    "align",
    "allcaps",
    "alpha",
    "br",
    "class",
    "cr",
    "cspace",
    "font",
    "font-weight",
    "gradient",
    "indent",
    "line-height",
    "line-indent",
    "lowercase",
    "margin",
    "margin-left",
    "margin-right",
    "material",
    "mspace",
    "nbsp",
    "nobr",
    "noparse",
    "page",
    "pos",
    "rotate",
    "scale",
    "smallcaps",
    "space",
    "sprite",
    "style",
    "sub",
    "sup",
    "uppercase",
    "voffset",
    "width",
    "zwj",
    "zwsp",
];

/// A `<color=…>` value: `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, or one of TextMeshPro's
/// names, which may be quoted. A quoted hex value is refused, as TextMeshPro refuses it.
fn color_value(value: &str) -> Option<Color> {
    if let Some(hex) = value.strip_prefix('#') {
        return hex_color(hex);
    }
    let name = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value);
    named_color(&name.to_ascii_lowercase())
}

/// Hex digits in one of TextMeshPro's four lengths.
fn hex_color(hex: &str) -> Option<Color> {
    if !matches!(hex.len(), 3 | 4 | 6 | 8) || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Srgba::hex(hex).ok().map(Color::from)
}

/// TextMeshPro's named colours.
fn named_color(name: &str) -> Option<Color> {
    let rgb = |r: u8, g: u8, b: u8| Some(Color::from(Srgba::rgb_u8(r, g, b)));
    match name {
        "red" => rgb(255, 0, 0),
        "lightblue" => rgb(173, 216, 230),
        "blue" => rgb(0, 0, 255),
        "grey" => rgb(128, 128, 128),
        "black" => rgb(0, 0, 0),
        "green" => rgb(0, 255, 0),
        "white" => rgb(255, 255, 255),
        "orange" => rgb(255, 128, 0),
        "purple" => rgb(160, 32, 240),
        // Unity's Color.yellow is (1, 0.92, 0.016)
        "yellow" => Some(Color::from(Srgba::new(1.0, 0.92, 0.016, 1.0))),
        _ => None,
    }
}

/// A `<size=…>` value: a number, optionally signed, then a unit (`px`, `em` or `%`; none is
/// px). As in TextMeshPro only the unit's first letter counts, and a sign makes a px value
/// relative to the text's font size.
fn size_value(value: &str) -> Option<FontSize> {
    let value = value.trim();
    let number_end = value
        .char_indices()
        .find(|(ix, c)| {
            !(c.is_ascii_digit() || *c == '.' || (*ix == 0 && (*c == '+' || *c == '-')))
        })
        .map(|(ix, _)| ix)
        .unwrap_or(value.len());
    let number: f32 = value[..number_end].parse().ok()?;
    let signed = value.starts_with('+') || value.starts_with('-');
    match value[number_end..].chars().next() {
        None | Some('p') if signed => Some(FontSize::Offset(number)),
        None | Some('p') => Some(FontSize::Absolute(number)),
        Some('e') => Some(FontSize::Scale(number)),
        Some('%') => Some(FontSize::Scale(number / 100.0)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn color(r: u8, g: u8, b: u8, a: u8) -> Color {
        Color::from(Srgba::rgba_u8(r, g, b, a))
    }

    #[test]
    fn reads_the_drawn_tags() {
        assert_eq!(parse_tag("b"), Some(Markup::Bold(true)));
        assert_eq!(parse_tag("/B"), Some(Markup::Bold(false)));
        assert_eq!(parse_tag("/color"), Some(Markup::EndColor));
        assert_eq!(
            parse_tag("link=\"shop\""),
            Some(Markup::Link(Some("shop".into())))
        );
        assert_eq!(
            parse_tag("mark=#ff000080"),
            Some(Markup::Mark(Some(color(255, 0, 0, 128))))
        );
    }

    #[test]
    fn reads_every_color_form() {
        assert_eq!(
            parse_tag("color=#F80"),
            Some(Markup::Color(color(255, 136, 0, 255)))
        );
        assert_eq!(
            parse_tag("color=#F808"),
            Some(Markup::Color(color(255, 136, 0, 136)))
        );
        assert_eq!(
            parse_tag("color=#FF8000"),
            Some(Markup::Color(color(255, 128, 0, 255)))
        );
        assert_eq!(
            parse_tag("color=#FF800080"),
            Some(Markup::Color(color(255, 128, 0, 128)))
        );
        assert_eq!(
            parse_tag("#FF8000"),
            Some(Markup::Color(color(255, 128, 0, 255)))
        );
        assert_eq!(
            parse_tag("color=red"),
            Some(Markup::Color(color(255, 0, 0, 255)))
        );
        assert_eq!(
            parse_tag("color=\"Orange\""),
            Some(Markup::Color(color(255, 128, 0, 255)))
        );
    }

    #[test]
    fn refuses_what_textmeshpro_refuses() {
        // these stay in the text as written
        assert_eq!(parse_tag("color=#FF800"), None);
        assert_eq!(parse_tag("color=\"#FF8000\""), None);
        assert_eq!(parse_tag("color=pink"), None);
        assert_eq!(parse_tag("color"), None);
        assert_eq!(parse_tag("#GG0000"), None);
        assert_eq!(parse_tag("3"), None);
        assert_eq!(parse_tag("colorful"), None);
        assert_eq!(parse_tag("size=big"), None);
        assert_eq!(parse_tag("table"), None);
    }

    #[test]
    fn reads_every_size_form() {
        assert_eq!(
            parse_tag("size=20"),
            Some(Markup::Size(FontSize::Absolute(20.0)))
        );
        assert_eq!(
            parse_tag("size=20px"),
            Some(Markup::Size(FontSize::Absolute(20.0)))
        );
        assert_eq!(
            parse_tag("size=+5"),
            Some(Markup::Size(FontSize::Offset(5.0)))
        );
        assert_eq!(
            parse_tag("size=-2.5"),
            Some(Markup::Size(FontSize::Offset(-2.5)))
        );
        assert_eq!(
            parse_tag("size=2em"),
            Some(Markup::Size(FontSize::Scale(2.0)))
        );
        assert_eq!(
            parse_tag("size=50%"),
            Some(Markup::Size(FontSize::Scale(0.5)))
        );
        assert_eq!(FontSize::Offset(-2.0).resolve(10.0), 8.0);
        assert_eq!(FontSize::Scale(1.5).resolve(10.0), 15.0);
    }

    #[test]
    fn hides_the_tags_it_does_not_draw() {
        assert_eq!(
            parse_tag("align=center"),
            Some(Markup::Unsupported("align".into()))
        );
        assert_eq!(parse_tag("/sup"), Some(Markup::Unsupported("/sup".into())));
        assert_eq!(
            parse_tag("sprite name=\"x\""),
            Some(Markup::Unsupported("sprite".into()))
        );
    }

    #[test]
    fn a_tag_ends_at_its_own_close() {
        assert_eq!(read_tag("<b>bold"), Some((Markup::Bold(true), 3)));
        // a `<` before the `>` makes the first `<` text
        assert_eq!(read_tag("<3 and <b>"), None);
        assert_eq!(read_tag("< 3"), None);
        assert_eq!(read_tag(&format!("<{}>", "x".repeat(MAX_TAG_CHARS))), None);
    }
}
