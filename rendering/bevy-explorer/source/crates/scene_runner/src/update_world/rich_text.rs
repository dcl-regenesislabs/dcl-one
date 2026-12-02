//! The rich text tags of `TextShape` and `UiText`. A known tag hides; an unknown one, or one
//! whose value is refused, stays in the text as written (`a <3 b` keeps its `<3`). The explorer
//! draws bold, italic, strikethrough, underline, mark, color, alpha, size, link, the case tags,
//! nobr and noparse, and the characters `<br>`, `<nbsp>`, `<zwsp>`, `<zwj>` and `<shy>` stand
//! for; the other known tags hide without an effect. `decisions.md` records where this differs
//! from the reference client.

use bevy::color::{Color, Srgba};
use unicode_segmentation::UnicodeSegmentation;

/// A tag has fewer than this many characters between `<` and `>`.
const MAX_TAG_CHARS: usize = 128;

/// What a tag at the start of `text` (which begins with `<`) does.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Markup {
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
    /// `<alpha=#80>`: the opacity of the text's current colour, until the colour changes
    Alpha(f32),
    /// `<uppercase>` (or `<allcaps>`), `<lowercase>` and `<smallcaps>`, opening or closing
    Case(Case, bool),
    /// `<nobr>` and `</nobr>`: spaces between them don't break the line
    NoBreak(bool),
    /// `<noparse>`: the text up to `</noparse>` is drawn as written, tags included
    NoParse,
    EndNoParse,
    /// a known tag the explorer doesn't draw: hidden, without an effect
    Unsupported(String),
}

/// A case tag. When several are open, uppercase wins over lowercase, and lowercase over small caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Case {
    Upper,
    Lower,
    /// lowercase letters drawn as capitals at 80% of the size
    SmallCaps,
}

/// A small capital is drawn at this share of the text's size.
pub(crate) const SMALL_CAPS_SCALE: f32 = 0.8;

/// A `<size>` value, in the text's own font size units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum FontSize {
    /// `<size=20>` or `<size=20px>`
    Absolute(f32),
    /// `<size=+5>` and `<size=-5>`: added to the text's font size
    Offset(f32),
    /// `<size=2em>` and `<size=200%>` (as 2.0): times the text's font size
    Scale(f32),
}

impl FontSize {
    /// The size this value gives a text whose font size is `base`.
    pub(crate) fn resolve(self, base: f32) -> f32 {
        match self {
            FontSize::Absolute(size) => size,
            FontSize::Offset(offset) => base + offset,
            FontSize::Scale(scale) => base * scale,
        }
    }
}

/// The tag at the start of `text`, and its length in bytes (`<` and `>` included). None when
/// `text` doesn't start with a tag: no `>` before the next `<` or within the length limit, an
/// unknown name, or a refused value. Such text is drawn as written.
pub(crate) fn read_tag(text: &str) -> Option<(Markup, usize)> {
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

/// The markup of a tag's content (between `<` and `>`), or None when the tag is drawn as text.
fn parse_tag(raw: &str) -> Option<Markup> {
    // only spaces are trimmed: a line break or other space a character tag put here keeps the
    // tag from being read
    let tag = raw.trim_matches(' ');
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
        "alpha" => Markup::Alpha(alpha_value(value?)?),
        "uppercase" | "allcaps" => Markup::Case(Case::Upper, true),
        "/uppercase" | "/allcaps" => Markup::Case(Case::Upper, false),
        "lowercase" => Markup::Case(Case::Lower, true),
        "/lowercase" => Markup::Case(Case::Lower, false),
        "smallcaps" => Markup::Case(Case::SmallCaps, true),
        "/smallcaps" => Markup::Case(Case::SmallCaps, false),
        "nobr" => Markup::NoBreak(true),
        "/nobr" => Markup::NoBreak(false),
        "noparse" => Markup::NoParse,
        "/noparse" => Markup::EndNoParse,
        // the explorer's fonts have no weight variants: a weight draws nothing, but it needs a
        // number
        "font-weight" => {
            value?.trim().parse::<f32>().ok()?;
            Markup::Unsupported("font-weight".to_owned())
        }
        other if KNOWN_UNSUPPORTED.contains(&other) => Markup::Unsupported(other.to_owned()),
        other
            if other
                .strip_prefix('/')
                .is_some_and(|tag| KNOWN_UNSUPPORTED_CLOSING.contains(&tag)) =>
        {
            Markup::Unsupported(other.to_owned())
        }
        _ => return None,
    })
}

/// The other known tags: hidden, drawn by neither the explorer nor as text.
const KNOWN_UNSUPPORTED: &[&str] = &[
    "a",
    "action",
    "align",
    "cspace",
    "font",
    "gradient",
    "indent",
    "line-height",
    "line-indent",
    "margin",
    "margin-left",
    "margin-right",
    "material",
    "mspace",
    "page",
    "pos",
    "rotate",
    "scale",
    "space",
    "sprite",
    "style",
    "sub",
    "sup",
    "voffset",
    "width",
];

/// Those of them that also close (`</align>`); any other closing tag, like `</page>` or
/// `</alpha>`, stays in the text.
const KNOWN_UNSUPPORTED_CLOSING: &[&str] = &[
    "a",
    "action",
    "align",
    "cspace",
    "font",
    "font-weight",
    "gradient",
    "indent",
    "line-height",
    "line-indent",
    "margin",
    "material",
    "mspace",
    "pos",
    "rotate",
    "scale",
    "style",
    "sub",
    "sup",
    "voffset",
    "width",
];

/// The tags replaced with a character before the others are read, and that character. The tag
/// must be written exactly (in any case), and `<noparse>` keeps them.
const CHARACTER_TAGS: &[(&str, char)] = &[
    ("<br>", '\n'),
    ("<cr>", '\r'),
    ("<nbsp>", '\u{A0}'),
    ("<zwsp>", '\u{200B}'),
    ("<zwj>", '\u{200D}'),
    ("<shy>", '\u{AD}'),
];

/// `text` with `<br>`, `<cr>`, `<nbsp>`, `<zwsp>`, `<zwj>` and `<shy>` replaced by the characters
/// they stand for, outside `<noparse>`; done before the other tags are read.
pub(crate) fn replace_character_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut no_parse = false;
    let mut rest = text;
    while let Some(ix) = rest.find('<') {
        out.push_str(&rest[..ix]);
        rest = &rest[ix..];
        let name = tag_name(rest);
        if name.eq_ignore_ascii_case("noparse") {
            no_parse = true;
        } else if name.eq_ignore_ascii_case("/noparse") {
            no_parse = false;
        } else if !no_parse {
            let replaced = CHARACTER_TAGS.iter().find(|(tag, _)| {
                rest.get(..tag.len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(tag))
            });
            if let Some((tag, c)) = replaced {
                out.push(*c);
                rest = &rest[tag.len()..];
                continue;
            }
        }
        out.push('<');
        rest = &rest[1..];
    }
    out.push_str(rest);
    out
}

/// The name of the tag `text` starts with (after its `<`), up to a `>`, `=` or space.
fn tag_name(text: &str) -> &str {
    let body = &text[1..];
    let end = body.find(['>', '=', ' ']).unwrap_or(body.len());
    &body[..end]
}

/// `text` as `<nobr>` draws it: a space doesn't break the line, and neither does anything else,
/// so a word joiner goes between each two characters (`-` and `/` would otherwise break).
pub(crate) fn no_break(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for (ix, grapheme) in text.grapheme_indices(true) {
        if ix > 0 {
            out.push('\u{2060}');
        }
        if grapheme == " " {
            out.push('\u{A0}');
        } else {
            out.push_str(grapheme);
        }
    }
    out
}

/// `text` as the open case tags draw it, in pieces of normal and small-capital size (true).
pub(crate) fn apply_case(
    text: &str,
    upper: bool,
    lower: bool,
    small_caps: bool,
) -> Vec<(String, bool)> {
    // a letter changes only where it has a one-letter counterpart (`ß` stays `ß`)
    let to_upper = |c: char| {
        let mut up = c.to_uppercase();
        match (up.next(), up.next()) {
            (Some(u), None) => u,
            _ => c,
        }
    };
    let to_lower = |c: char| {
        let mut low = c.to_lowercase();
        match (low.next(), low.next()) {
            (Some(l), None) => l,
            _ => c,
        }
    };
    let mut pieces: Vec<(String, bool)> = Vec::new();
    for c in text.chars() {
        let (c, small) = if upper {
            (if c.is_lowercase() { to_upper(c) } else { c }, false)
        } else if lower {
            (if c.is_uppercase() { to_lower(c) } else { c }, false)
        } else if small_caps && c.is_lowercase() {
            (to_upper(c), true)
        } else {
            (c, false)
        };
        match pieces.last_mut() {
            Some((piece, piece_small)) if *piece_small == small => piece.push(c),
            _ => pieces.push((c.to_string(), small)),
        }
    }
    pieces
}

/// An `<alpha=…>` value: three characters, the last two hex digits (`#80`). The first isn't
/// checked, and a digit that isn't hex counts as F.
fn alpha_value(value: &str) -> Option<f32> {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() != 3 {
        return None;
    }
    let hex = |c: char| c.to_digit(16).unwrap_or(15);
    Some((hex(chars[1]) * 16 + hex(chars[2])) as f32 / 255.0)
}

/// A `<color=…>` value: `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, or one of the named colours,
/// which may be quoted. A quoted hex value is refused.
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

/// Hex digits in one of the four colour lengths.
fn hex_color(hex: &str) -> Option<Color> {
    if !matches!(hex.len(), 3 | 4 | 6 | 8) || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Srgba::hex(hex).ok().map(Color::from)
}

/// The named colours.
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
        // yellow is (1, 0.92, 0.016), not pure yellow
        "yellow" => Some(Color::from(Srgba::new(1.0, 0.92, 0.016, 1.0))),
        _ => None,
    }
}

/// A `<size=…>` value: a number, optionally signed, then a unit (`px`, `em` or `%`; none is
/// px). Only the unit's first letter counts, and a sign makes a px value relative to the
/// text's font size. A value that isn't a finite number is refused.
fn size_value(value: &str) -> Option<FontSize> {
    let value = value.trim();
    let number_end = value
        .char_indices()
        .find(|(ix, c)| {
            !(c.is_ascii_digit() || *c == '.' || (*ix == 0 && (*c == '+' || *c == '-')))
        })
        .map(|(ix, _)| ix)
        .unwrap_or(value.len());
    let number: f32 = value[..number_end]
        .parse()
        .ok()
        .filter(|n: &f32| n.is_finite())?;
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
    fn refuses_values_it_cannot_read() {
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
        assert_eq!(
            parse_tag("size=99999"),
            Some(Markup::Size(FontSize::Absolute(99999.0)))
        );
        assert_eq!(parse_tag(&format!("size={}", "9".repeat(40))), None);
        assert_eq!(
            parse_tag("size=0"),
            Some(Markup::Size(FontSize::Absolute(0.0)))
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
    fn reads_alpha_case_nobr_and_noparse() {
        assert_eq!(parse_tag("alpha=#80"), Some(Markup::Alpha(128.0 / 255.0)));
        assert_eq!(parse_tag("alpha=#FF"), Some(Markup::Alpha(1.0)));
        // the first character isn't checked, and a digit that isn't hex counts as F
        assert_eq!(parse_tag("alpha=x0Z"), Some(Markup::Alpha(15.0 / 255.0)));
        assert_eq!(parse_tag("alpha=#8"), None);
        assert_eq!(parse_tag("alpha=#8080"), None);
        assert_eq!(parse_tag("ALLCAPS"), Some(Markup::Case(Case::Upper, true)));
        assert_eq!(
            parse_tag("/uppercase"),
            Some(Markup::Case(Case::Upper, false))
        );
        assert_eq!(
            parse_tag("smallcaps"),
            Some(Markup::Case(Case::SmallCaps, true))
        );
        assert_eq!(
            parse_tag("/lowercase"),
            Some(Markup::Case(Case::Lower, false))
        );
        assert_eq!(parse_tag("nobr"), Some(Markup::NoBreak(true)));
        assert_eq!(parse_tag("noparse"), Some(Markup::NoParse));
        assert_eq!(parse_tag("/noparse"), Some(Markup::EndNoParse));
    }

    #[test]
    fn a_weight_needs_a_number_and_draws_nothing() {
        assert_eq!(
            parse_tag("font-weight=700"),
            Some(Markup::Unsupported("font-weight".into()))
        );
        assert_eq!(parse_tag("font-weight=bold"), None);
        assert_eq!(parse_tag("font-weight"), None);
        assert_eq!(
            parse_tag("/font-weight"),
            Some(Markup::Unsupported("/font-weight".into()))
        );
    }

    #[test]
    fn closes_only_the_tags_that_close() {
        assert_eq!(
            parse_tag("/align"),
            Some(Markup::Unsupported("/align".into()))
        );
        assert_eq!(parse_tag("/alpha"), None);
        assert_eq!(parse_tag("/page"), None);
        assert_eq!(parse_tag("/br"), None);
        assert_eq!(parse_tag("/margin-left"), None);
        // tags that are read and always refused, so they show as written
        assert_eq!(parse_tag("class=x"), None);
    }

    #[test]
    fn replaces_the_character_tags() {
        assert_eq!(replace_character_tags("a<br>b<BR>c"), "a\nb\nc");
        assert_eq!(
            replace_character_tags("<nbsp><zwsp><zwj><shy><cr>"),
            "\u{A0}\u{200B}\u{200D}\u{AD}\r"
        );
        // only the exact tag
        assert_eq!(replace_character_tags("<br/> <br =1>"), "<br/> <br =1>");
        // kept inside noparse, which itself stays for the tag reader
        assert_eq!(
            replace_character_tags("<noparse><br></noparse><br>"),
            "<noparse><br></noparse>\n"
        );
    }

    #[test]
    fn a_character_tag_never_makes_a_tag() {
        let text = replace_character_tags("<<br>b>x");
        assert_eq!(text, "<\nb>x");
        assert_eq!(read_tag(&text), None);
        assert_eq!(read_tag("< b >"), Some((Markup::Bold(true), 5)));
    }

    #[test]
    fn nothing_breaks_inside_nobr() {
        assert_eq!(
            no_break("a b-c"),
            "a\u{2060}\u{A0}\u{2060}b\u{2060}-\u{2060}c"
        );
        assert_eq!(no_break(""), "");
    }

    #[test]
    fn applies_the_case_tags() {
        assert_eq!(
            apply_case("Hello ß", true, false, false),
            vec![("HELLO ß".to_owned(), false)]
        );
        assert_eq!(
            apply_case("Hello", false, true, false),
            vec![("hello".to_owned(), false)]
        );
        assert_eq!(
            apply_case("Hello", false, false, true),
            vec![("H".to_owned(), false), ("ELLO".to_owned(), true)]
        );
        // uppercase wins
        assert_eq!(
            apply_case("Hi", true, true, true),
            vec![("HI".to_owned(), false)]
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
