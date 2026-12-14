//! A creator's props for one of the SDK's own UI components, read into the node layer's types
//! (`ui_nodes::props`), in place of calling the component.
//!
//! What is here is what is particular to how a JavaScript creator writes props: a size as a
//! number, `'10px'`, `'50%'`, `'auto'` or `'5vw'`; a margin as `'4px 8px'` or an object with a
//! side or two; a choice as a string (`'flex-start'`); a colour or a texture as an object; a
//! text that may be a number. It reads the keys an object has, so a `uiTransform` of three
//! props costs three. What the props then mean (the SDK's defaults, the scale factor, a
//! button's colours) is the node layer's, and the same for a scene in any language.
//!
//! A prop given as `undefined` is given, as nothing: it takes the place of what the SDK has
//! for a prop that is not there (a button's colour, an opacity of 1), as it does in the SDK's
//! own components, and the field is left to the engine. Where there is no leaving a field
//! out, it is the prop not being given. `null` is read as `undefined` is. Where the SDK's
//! components do otherwise is in `ui-compare/src/cases/differences.tsx`.
//!
//! Not everything is read here. Props with something in them that the SDK's component does
//! not take for what it plainly says are left to the component, which is called for them:
//! one of the `UiTransform` component's own field names (passed on as it is, unscaled), a
//! string that is none of a prop's choices, a border given whole as a string, a `UiEntity`'s
//! text with an empty font or size. `read` answers with nothing for those
//! (`ui-compare/src/cases/sweep-left-to-the-sdk.tsx`).

use std::{cell::Cell, ops::Deref};

use prost_reflect::MessageDescriptor;
use rquickjs::{convert::Coerced, qjs, CString, Ctx, Object, Result, Value};
use ui_nodes::props::*;

use crate::places;

/// The SDK's own components, in the order it hands them over (`start`).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Sdk {
    UiEntity,
    Label,
    Button,
    Input,
    Dropdown,
    ScreenInsetArea,
    InteractableArea,
}

pub(crate) const SDK: [Sdk; 7] = [
    Sdk::UiEntity,
    Sdk::Label,
    Sdk::Button,
    Sdk::Input,
    Sdk::Dropdown,
    Sdk::ScreenInsetArea,
    Sdk::InteractableArea,
];

impl Sdk {
    /// A `UiEntity`, or one of the areas, which are a `UiEntity` placed: the components that
    /// hold children, and take their text, and the engine's own components, as props.
    pub fn is_entity(self) -> bool {
        matches!(
            self,
            Sdk::UiEntity | Sdk::ScreenInsetArea | Sdk::InteractableArea
        )
    }

    fn is_text(self) -> bool {
        matches!(self, Sdk::Label | Sdk::Button)
    }
}

/// A text of the scene's, held for as long as the props that borrow it.
pub(crate) enum Str<'js> {
    Js(CString<'js>),
    Own(String),
}

impl Str<'_> {
    pub fn as_str(&self) -> &str {
        match self {
            Str::Js(text) => text.as_str(),
            Str::Own(text) => text,
        }
    }
}

// The engine's own components given to a `UiEntity` as they are, in this order.
pub(crate) const RAW: [ui_nodes::Part; 3] = [
    ui_nodes::Part::Input,
    ui_nodes::Part::Dropdown,
    ui_nodes::Part::InputBinding,
];

#[derive(Clone, Copy, PartialEq)]
enum Prop {
    Children,
    Transform,
    Background,
    Text,
    // an index into `RAW`
    Raw(usize),
    // 0 `onMouseDown`, 1 `onMouseUp`, 2 `onMouseEnter`, 3 `onMouseLeave`, 4 `onMouseDrag`,
    // 5 `onMouseDragLocked`, 6 `onMouseDragEnd`
    Listener(u8),
    Value,
    Color,
    FontSize,
    Font,
    TextAlign,
    TextWrap,
    FontSrc,
    OutlineWidth,
    OutlineColor,
    Variant,
    Disabled,
    Placeholder,
    PlaceholderColor,
    MultiLine,
    ClearOnSubmit,
    Result,
    Options,
    AcceptEmpty,
    EmptyLabel,
    SelectedIndex,
}

#[derive(Clone, Copy)]
enum Layout {
    Display,
    JustifyContent,
    PositionType,
    AlignItems,
    AlignSelf,
    AlignContent,
    FlexDirection,
    FlexWrap,
    FlexBasis,
    FlexGrow,
    FlexShrink,
    Overflow,
    PointerFilter,
    Position,
    Padding,
    Margin,
    Width,
    Height,
    MinWidth,
    MaxWidth,
    MinHeight,
    MaxHeight,
    BorderColor,
    BorderRadius,
    BorderWidth,
    Opacity,
    ZIndex,
    ElementId,
    ScrollPosition,
    ScrollVisible,
}

#[derive(Clone, Copy)]
enum Behind {
    Color,
    TextureMode,
    TextureSlices,
    Uvs,
    Texture,
    AvatarTexture,
    VideoTexture,
}

type Table<T> = Vec<(qjs::JSAtom, T)>;

fn find<T: Copy>(table: &Table<T>, key: qjs::JSAtom) -> Option<T> {
    table
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, what)| *what)
}

/// The names props are read by, made once per renderer and kept for the life of the interpreter.
pub(crate) struct Keys {
    props: Table<Prop>,
    layout: Table<Layout>,
    behind: Table<Behind>,
    sides: [qjs::JSAtom; 4],
    corners: [qjs::JSAtom; 4],
    channels: [qjs::JSAtom; 4],
    color_places: places::Fields<4>,
    src: qjs::JSAtom,
    user_id: qjs::JSAtom,
    video_player: qjs::JSAtom,
    wrap_mode: qjs::JSAtom,
    filter_mode: qjs::JSAtom,
    value: qjs::JSAtom,
    variant: qjs::JSAtom,
    case: qjs::JSAtom,
    position: qjs::JSAtom,
    reference: qjs::JSAtom,
    x: qjs::JSAtom,
    y: qjs::JSAtom,
    // the `UiTransform` component's own field names that are not also props
    own: Vec<qjs::JSAtom>,
}

struct Reader<'a, 'js> {
    ctx: &'a Ctx<'js>,
    keys: &'a Keys,
    // The props being read have something in them that the SDK's own component does not take
    // for what it plainly says: the component is to be asked instead (`read`).
    strange: Cell<bool>,
    // A text read since this was last cleared is not text (`text`).
    not_text: Cell<bool>,
}

impl Deref for Reader<'_, '_> {
    type Target = Keys;

    fn deref(&self) -> &Self::Target {
        self.keys
    }
}

/// A `uiTransform`, with the texts it borrows.
#[derive(Default)]
pub(crate) struct TransformRead<'js> {
    pub rest: Transform<'static>,
    element_id: Option<Str<'js>>,
    scroll: Option<Scroll<'js>>,
}

enum Scroll<'js> {
    Position { x: f32, y: f32 },
    Reference(Str<'js>),
    Unset,
}

impl TransformRead<'_> {
    pub fn view(&self) -> Transform<'_> {
        Transform {
            element_id: self.element_id.as_ref().map(Str::as_str),
            scroll_position: self.scroll.as_ref().map(|scroll| match scroll {
                Scroll::Position { x, y } => ScrollPosition::Position { x: *x, y: *y },
                Scroll::Reference(reference) => ScrollPosition::Reference(reference.as_str()),
                Scroll::Unset => ScrollPosition::Unset,
            }),
            ..self.rest
        }
    }
}

/// A background's texture: whether it is a player's portrait, what it is of, how it wraps and
/// is filtered.
type TextureRead<'js> = (
    bool,
    Option<Str<'js>>,
    Option<TextureWrap>,
    Option<TextureFilter>,
);

/// A `uiBackground` that is there, with what it borrows.
#[derive(Default)]
pub(crate) struct BackgroundRead<'js> {
    rest: Background<'static>,
    texture: Option<TextureRead<'js>>,
    // what a video player is showing, where it is neither of those: the player's entity
    video: Option<(u32, Option<TextureWrap>, Option<TextureFilter>)>,
    uvs: Vec<f32>,
}

impl BackgroundRead<'_> {
    pub fn view(&self) -> Background<'_> {
        Background {
            texture: self
                .texture
                .as_ref()
                .map(|(avatar, name, wrap, filter)| {
                    let (name, wrap, filter) =
                        (name.as_ref().map_or("", Str::as_str), *wrap, *filter);
                    match avatar {
                        true => Texture::Avatar {
                            user_id: name,
                            wrap,
                            filter,
                        },
                        false => Texture::Image {
                            src: name,
                            wrap,
                            filter,
                        },
                    }
                })
                .or(self.video.map(|(player, wrap, filter)| Texture::Video {
                    player,
                    wrap,
                    filter,
                })),
            uvs: &self.uvs,
            ..self.rest
        }
    }
}

/// What was read of one element's props.
#[derive(Default)]
pub(crate) struct Element<'js> {
    pub transform: TransformRead<'js>,
    pub background: Option<BackgroundRead<'js>>,
    pub children: Option<Value<'js>>,
    /// A `UiEntity`'s `uiText` was given. The text itself is `text()`.
    pub has_text: bool,
    /// The engine's own components given to a `UiEntity` as they are, by `RAW`.
    pub raw: [Option<Value<'js>>; 3],
    /// Which listeners it has, a bit each, and where each came among the props.
    pub listeners: u8,
    pub listener_at: [Option<usize>; 7],
    /// It has an `onChange` or an `onSubmit`, whatever either is.
    pub results: bool,
    pub button: Button,
    /// An `Input`'s `value`, if it has the prop at all: nothing for `undefined`.
    pub typed: Option<Option<String>>,
    /// Its transform, its background, or its text, input or dropdown had a text in it that
    /// is not text (`utf8`). Such a component is not written: the SDK writes it as bytes no
    /// engine can read, and an engine that cannot read a component leaves it as it was.
    pub transform_not_text: bool,
    pub background_not_text: bool,
    pub not_text: bool,

    // a text's, an input's or a dropdown's own, whichever the component is
    value: Option<Str<'js>>,
    color: Option<Color>,
    text_align: Option<TextAlign>,
    font: Option<Font>,
    font_size: Option<FontSize>,
    font_src: Option<Str<'js>>,
    text_wrap: TextWrap,
    outline_width: Option<f32>,
    outline_color: Option<Color>,
    placeholder: Option<Str<'js>>,
    placeholder_color: Option<Color>,
    disabled: bool,
    multi_line: Option<bool>,
    clear_on_submit: Option<bool>,
    options: Vec<Str<'js>>,
    accept_empty: bool,
    empty_label: Option<Str<'js>>,
    // if it has the prop at all: nothing for `undefined`
    selected_index: Option<Option<i32>>,
}

impl Element<'_> {
    pub fn text(&self) -> Text<'_> {
        Text {
            value: self.value.as_ref().map_or("", Str::as_str),
            color: self.color,
            text_align: self.text_align,
            font: self.font,
            font_size: self.font_size,
            text_wrap: self.text_wrap,
            outline_width: self.outline_width,
            outline_color: self.outline_color,
            font_src: self.font_src.as_ref().map(Str::as_str),
        }
    }

    /// The input, holding `value`: which is the prop's, or what the engine was last told.
    pub fn input<'a>(&'a self, value: Option<&'a str>) -> Input<'a> {
        Input {
            placeholder: self.placeholder.as_ref().map_or("", Str::as_str),
            color: self.color,
            placeholder_color: self.placeholder_color,
            disabled: self.disabled,
            text_align: self.text_align,
            font: self.font,
            font_size: self.font_size,
            value,
            multi_line: self.multi_line,
            clear_on_submit: self.clear_on_submit,
            font_src: self.font_src.as_ref().map(Str::as_str),
        }
    }

    pub fn options(&self) -> Vec<&str> {
        self.options.iter().map(Str::as_str).collect()
    }

    pub fn dropdown<'a>(&'a self, options: &'a [&'a str]) -> Dropdown<'a> {
        Dropdown {
            accept_empty: self.accept_empty,
            empty_label: self.empty_label.as_ref().map(Str::as_str),
            options,
            // what the SDK says where a creator says nothing at all
            selected_index: self
                .selected_index
                .unwrap_or(Some(Dropdown::nothing_chosen(self.accept_empty))),
            disabled: self.disabled,
            color: self.color,
            text_align: self.text_align,
            font: self.font,
            font_size: self.font_size,
            font_src: self.font_src.as_ref().map(Str::as_str),
        }
    }
}

fn absent(value: &Value<'_>) -> bool {
    value.is_undefined() || value.is_null()
}

// As JavaScript's `if (value)`.
pub(crate) fn truthy(value: &Value<'_>) -> bool {
    if value.is_object() {
        return true;
    }
    if let Some(flag) = value.as_bool() {
        return flag;
    }
    if let Some(number) = value.as_number() {
        return number != 0.0 && !number.is_nan();
    }
    value.as_string().is_some_and(|text| filled(text))
}

/// Whether a string has anything in it, text or not.
pub(crate) fn filled(string: &rquickjs::String<'_>) -> bool {
    string
        .clone()
        .to_cstring()
        .is_ok_and(|text| !text.is_empty())
}

fn number(value: &Value<'_>) -> Result<f64> {
    match value.as_number() {
        Some(number) => Ok(number),
        None => Ok(value.get::<Coerced<f64>>()?.0),
    }
}

// A whole number as the component holds one: the fraction dropped, and NaN 0.
fn whole(value: &Value<'_>) -> Result<i32> {
    Ok(number(value)? as i32)
}

/// A string of the scene's as text, if it is text. Half of a surrogate pair on its own is a
/// string to JavaScript and is not text: there is no UTF-8 for it. The other answer is the
/// bytes the interpreter has for it, which are different for different strings.
pub(crate) fn utf8<'js>(
    string: &rquickjs::String<'js>,
) -> Result<std::result::Result<CString<'js>, Vec<u8>>> {
    let text = string.clone().to_cstring()?;
    let bytes = unsafe { std::slice::from_raw_parts(text.as_ptr().cast::<u8>(), text.len()) };
    Ok(match std::str::from_utf8(bytes) {
        Ok(_) => Ok(text),
        Err(_) => Err(bytes.to_vec()),
    })
}

fn align(name: &str) -> Option<Align> {
    Some(match name {
        "auto" => Align::Auto,
        "flex-start" => Align::FlexStart,
        "center" => Align::Center,
        "flex-end" => Align::FlexEnd,
        "stretch" => Align::Stretch,
        "baseline" => Align::Baseline,
        "space-between" => Align::SpaceBetween,
        "space-around" => Align::SpaceAround,
        _ => return None,
    })
}

fn justify(name: &str) -> Option<Justify> {
    Some(match name {
        "flex-start" => Justify::FlexStart,
        "center" => Justify::Center,
        "flex-end" => Justify::FlexEnd,
        "space-between" => Justify::SpaceBetween,
        "space-around" => Justify::SpaceAround,
        "space-evenly" => Justify::SpaceEvenly,
        _ => return None,
    })
}

fn display(name: &str) -> Option<Display> {
    Some(match name {
        "flex" => Display::Flex,
        "none" => Display::None,
        _ => return None,
    })
}

fn position_type(name: &str) -> Option<PositionType> {
    Some(match name {
        "relative" => PositionType::Relative,
        "absolute" => PositionType::Absolute,
        _ => return None,
    })
}

fn flex_direction(name: &str) -> Option<FlexDirection> {
    Some(match name {
        "row" => FlexDirection::Row,
        "column" => FlexDirection::Column,
        "column-reverse" => FlexDirection::ColumnReverse,
        "row-reverse" => FlexDirection::RowReverse,
        _ => return None,
    })
}

fn flex_wrap(name: &str) -> Option<FlexWrap> {
    Some(match name {
        "nowrap" => FlexWrap::NoWrap,
        "wrap" => FlexWrap::Wrap,
        "wrap-reverse" => FlexWrap::WrapReverse,
        _ => return None,
    })
}

fn overflow(name: &str) -> Option<Overflow> {
    Some(match name {
        "visible" => Overflow::Visible,
        "hidden" => Overflow::Hidden,
        "scroll" => Overflow::Scroll,
        _ => return None,
    })
}

fn show_scroll_bar(name: &str) -> Option<ShowScrollBar> {
    Some(match name {
        "both" => ShowScrollBar::Both,
        "vertical" => ShowScrollBar::OnlyVertical,
        "horizontal" => ShowScrollBar::OnlyHorizontal,
        "hidden" => ShowScrollBar::Hidden,
        _ => return None,
    })
}

fn pointer_filter(name: &str) -> Option<PointerFilter> {
    Some(match name {
        "none" => PointerFilter::None,
        "block" => PointerFilter::Block,
        _ => return None,
    })
}

fn text_align(name: &str) -> Option<TextAlign> {
    Some(match name {
        "top-left" => TextAlign::TopLeft,
        "top-center" => TextAlign::TopCenter,
        "top-right" => TextAlign::TopRight,
        "middle-left" => TextAlign::MiddleLeft,
        "middle-center" => TextAlign::MiddleCenter,
        "middle-right" => TextAlign::MiddleRight,
        "bottom-left" => TextAlign::BottomLeft,
        "bottom-center" => TextAlign::BottomCenter,
        "bottom-right" => TextAlign::BottomRight,
        _ => return None,
    })
}

fn font(name: &str) -> Option<Font> {
    Some(match name {
        "sans-serif" => Font::SansSerif,
        "serif" => Font::Serif,
        "monospace" => Font::Monospace,
        _ => return None,
    })
}

fn text_wrap(name: &str) -> Option<TextWrap> {
    Some(match name {
        "wrap" => TextWrap::Wrap,
        "nowrap" => TextWrap::NoWrap,
        _ => return None,
    })
}

fn texture_mode(name: &str) -> Option<TextureMode> {
    Some(match name {
        "nine-slices" => TextureMode::NineSlices,
        "center" => TextureMode::Center,
        "stretch" => TextureMode::Stretch,
        _ => return None,
    })
}

fn texture_wrap(name: &str) -> Option<TextureWrap> {
    Some(match name {
        "repeat" => TextureWrap::Repeat,
        "clamp" => TextureWrap::Clamp,
        "mirror" => TextureWrap::Mirror,
        _ => return None,
    })
}

fn texture_filter(name: &str) -> Option<TextureFilter> {
    Some(match name {
        "point" => TextureFilter::Point,
        "bi-linear" => TextureFilter::Bilinear,
        "tri-linear" => TextureFilter::Trilinear,
        _ => return None,
    })
}

impl Keys {
    /// `transform` is the `UiTransform` component, for the names of its fields.
    pub fn new(ctx: &Ctx<'_>, transform: &MessageDescriptor) -> Self {
        let raw_ctx = ctx.as_raw().as_ptr();
        let raw_atom = |name: &str| -> qjs::JSAtom { places::atom(ctx, name) };
        fn table<T: Copy>(raw_atom: impl Fn(&str) -> qjs::JSAtom, names: &[(&str, T)]) -> Table<T> {
            names
                .iter()
                .map(|(name, what)| (raw_atom(name), *what))
                .collect()
        }
        let layout = table(
            raw_atom,
            &[
                ("width", Layout::Width),
                ("height", Layout::Height),
                ("flexDirection", Layout::FlexDirection),
                ("alignItems", Layout::AlignItems),
                ("justifyContent", Layout::JustifyContent),
                ("margin", Layout::Margin),
                ("padding", Layout::Padding),
                ("position", Layout::Position),
                ("positionType", Layout::PositionType),
                ("display", Layout::Display),
                ("alignSelf", Layout::AlignSelf),
                ("alignContent", Layout::AlignContent),
                ("flexWrap", Layout::FlexWrap),
                ("flexBasis", Layout::FlexBasis),
                ("flexGrow", Layout::FlexGrow),
                ("flexShrink", Layout::FlexShrink),
                ("overflow", Layout::Overflow),
                ("pointerFilter", Layout::PointerFilter),
                ("minWidth", Layout::MinWidth),
                ("maxWidth", Layout::MaxWidth),
                ("minHeight", Layout::MinHeight),
                ("maxHeight", Layout::MaxHeight),
                ("borderColor", Layout::BorderColor),
                ("borderRadius", Layout::BorderRadius),
                ("borderWidth", Layout::BorderWidth),
                ("opacity", Layout::Opacity),
                ("zIndex", Layout::ZIndex),
                ("elementId", Layout::ElementId),
                ("scrollPosition", Layout::ScrollPosition),
                ("scrollVisible", Layout::ScrollVisible),
            ],
        );
        let mut own = Vec::new();
        for field in transform.fields() {
            let name = raw_atom(field.json_name());
            if find(&layout, name).is_none() {
                own.push(name);
            } else {
                unsafe { qjs::JS_FreeAtom(raw_ctx, name) };
            }
        }
        Self {
            own,
            layout,
            props: table(
                raw_atom,
                &[
                    ("uiTransform", Prop::Transform),
                    ("uiBackground", Prop::Background),
                    ("children", Prop::Children),
                    ("value", Prop::Value),
                    ("fontSize", Prop::FontSize),
                    ("color", Prop::Color),
                    ("onMouseDown", Prop::Listener(0)),
                    ("onMouseUp", Prop::Listener(1)),
                    ("onMouseEnter", Prop::Listener(2)),
                    ("onMouseLeave", Prop::Listener(3)),
                    ("onMouseDrag", Prop::Listener(4)),
                    ("onMouseDragLocked", Prop::Listener(5)),
                    ("onMouseDragEnd", Prop::Listener(6)),
                    ("uiText", Prop::Text),
                    ("variant", Prop::Variant),
                    ("disabled", Prop::Disabled),
                    ("textAlign", Prop::TextAlign),
                    ("font", Prop::Font),
                    ("textWrap", Prop::TextWrap),
                    ("fontSrc", Prop::FontSrc),
                    ("outlineWidth", Prop::OutlineWidth),
                    ("outlineColor", Prop::OutlineColor),
                    ("placeholder", Prop::Placeholder),
                    ("placeholderColor", Prop::PlaceholderColor),
                    ("multiLine", Prop::MultiLine),
                    ("clearOnSubmit", Prop::ClearOnSubmit),
                    ("onChange", Prop::Result),
                    ("onSubmit", Prop::Result),
                    ("options", Prop::Options),
                    ("acceptEmpty", Prop::AcceptEmpty),
                    ("emptyLabel", Prop::EmptyLabel),
                    ("selectedIndex", Prop::SelectedIndex),
                    ("uiInput", Prop::Raw(0)),
                    ("uiDropdown", Prop::Raw(1)),
                    ("uiInputBinding", Prop::Raw(2)),
                ],
            ),
            behind: table(
                raw_atom,
                &[
                    ("color", Behind::Color),
                    ("texture", Behind::Texture),
                    ("textureMode", Behind::TextureMode),
                    ("textureSlices", Behind::TextureSlices),
                    ("uvs", Behind::Uvs),
                    ("avatarTexture", Behind::AvatarTexture),
                    ("videoTexture", Behind::VideoTexture),
                ],
            ),
            sides: [
                raw_atom("top"),
                raw_atom("right"),
                raw_atom("bottom"),
                raw_atom("left"),
            ],
            corners: [
                raw_atom("topLeft"),
                raw_atom("topRight"),
                raw_atom("bottomLeft"),
                raw_atom("bottomRight"),
            ],
            channels: [raw_atom("r"), raw_atom("g"), raw_atom("b"), raw_atom("a")],
            color_places: places::Fields::new(ctx, ["r", "g", "b", "a"]),
            src: raw_atom("src"),
            user_id: raw_atom("userId"),
            video_player: raw_atom("videoPlayerEntity"),
            wrap_mode: raw_atom("wrapMode"),
            filter_mode: raw_atom("filterMode"),
            value: raw_atom("value"),
            variant: raw_atom("variant"),
            case: raw_atom("$case"),
            position: raw_atom("position"),
            reference: raw_atom("reference"),
            x: raw_atom("x"),
            y: raw_atom("y"),
        }
    }

    /// Read the props of an element of `which`. Nothing if they have something in them that
    /// the SDK's own component does not take for what it plainly says (one of the
    /// `UiTransform` component's own field names, a string that is none of a prop's choices,
    /// a border given whole as a string): what such props come to is the component's to say,
    /// and it is asked.
    pub fn read<'js>(
        &self,
        ctx: &Ctx<'js>,
        which: Sdk,
        props: &Object<'js>,
    ) -> Result<Option<Element<'js>>> {
        Reader {
            ctx,
            keys: self,
            strange: Cell::new(false),
            not_text: Cell::new(false),
        }
        .read(which, props)
    }
}

impl<'js> Reader<'_, 'js> {
    // A text of a prop's, whatever was given for it. For one that is not text the answer is
    // empty and `not_text` is set, for the caller to leave the component it is in unwritten.
    fn text(&self, value: &Value<'js>) -> Result<Str<'js>> {
        let string = match value.as_string() {
            Some(string) => string.clone(),
            None => value.get::<Coerced<rquickjs::String>>()?.0,
        };
        Ok(match utf8(&string)? {
            Ok(text) => Str::Js(text),
            Err(_) => {
                self.not_text.set(true);
                Str::Own(String::new())
            }
        })
    }

    // One of a prop's choices, by the name a creator gives it. Something given that is none of
    // them is the SDK's own component's to make something of: a field left out, a default, or
    // the first of the choices, depending on the prop.
    fn choice<T>(&self, value: &Value<'js>, named: fn(&str) -> Option<T>) -> Result<Option<T>> {
        let found = match value.as_string() {
            Some(string) => named(string.clone().to_cstring()?.as_str()),
            None => None,
        };
        if found.is_none() && truthy(value) {
            self.strange.set(true);
        }
        Ok(found)
    }

    // A border's width or radius given whole: a number for every side or corner. The SDK's
    // components take nothing that JavaScript counts as false for one, and what they make of
    // anything else that is not a number is theirs to say.
    fn whole_border(&self, value: &Value<'js>) -> Option<Length> {
        if !truthy(value) {
            return None;
        }
        let pixels = value.as_number();
        if pixels.is_none() {
            self.strange.set(true);
        }
        pixels.map(Length::Px)
    }

    // What JavaScript's `Number` makes of a string.
    fn to_number(&self, text: &str) -> Result<f64> {
        // digits with a sign or a point are the same number to Rust; the rest (blanks, an
        // exponent, `0x`, `Infinity`, nonsense) is the interpreter's to say
        let plain = !text.is_empty()
            && text
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'.' | b'-'));
        if let Some(number) = plain.then(|| text.parse::<f64>().ok()).flatten() {
            return Ok(number);
        }
        let string = rquickjs::String::from_str(self.ctx.clone(), text)?;
        Ok(string.into_value().get::<Coerced<f64>>()?.0)
    }

    // A length written as a string: `auto`, a number (pixels), or a number before `%`, `px`,
    // `vw` or `vh`. A number that does not read as one is NaN, and still a length; anything
    // else is no length.
    fn length_written(&self, text: &str) -> Result<Option<Length>> {
        if text == "auto" {
            return Ok(Some(Length::Auto));
        }
        let pixels = self.to_number(text)?;
        if !pixels.is_nan() {
            return Ok(Some(Length::Px(pixels)));
        }
        // the number is what comes before the unit's first appearance
        let before = |unit: &str| self.to_number(&text[..text.find(unit).unwrap_or(0)]);
        Ok(if text.ends_with('%') {
            Some(Length::Percent(before("%")?))
        } else if text.ends_with("px") {
            Some(Length::Px(before("px")?))
        } else if let Some(number) = text.strip_suffix("vw") {
            Some(Length::Vw(self.to_number(number)?))
        } else if let Some(number) = text.strip_suffix("vh") {
            Some(Length::Vh(self.to_number(number)?))
        } else {
            None
        })
    }

    fn length(&self, value: &Value<'js>) -> Result<Option<Length>> {
        if let Some(pixels) = value.as_number() {
            return Ok(Some(Length::Px(pixels)));
        }
        match value.as_string() {
            Some(string) => self.length_written(string.clone().to_cstring()?.as_str()),
            None => Ok(None),
        }
    }

    // A font's size: a number of pixels, or a number before `vw` or `vh`. Nothing if it is
    // not there, or is 0 or empty; a string that is neither unit is NaN.
    fn font_size(&self, value: &Value<'js>) -> Result<Option<FontSize>> {
        if !truthy(value) {
            return Ok(None);
        }
        let Some(string) = value.as_string() else {
            return Ok(Some(FontSize::Px(number(value)?)));
        };
        let text = string.clone().to_cstring()?;
        let text = text.as_str();
        let unit = if text.ends_with("vh") {
            FontSize::Vh
        } else if text.ends_with("vw") {
            FontSize::Vw
        } else {
            return Ok(Some(FontSize::Vw(f64::NAN)));
        };
        Ok(Some(unit(self.to_number(&text[..text.len() - 2])?)))
    }

    // A colour's four numbers, each 0 if it is not there.
    fn color(&self, value: &Value<'js>) -> Result<Option<Color>> {
        let Some(object) = value.as_object() else {
            return Ok(None);
        };
        let raw = object.as_raw();
        let mut channels = [0.0; 4];
        for (idx, channel) in channels.iter_mut().enumerate() {
            if let Some(n) = self.color_places.number(raw, idx) {
                *channel = n as f32;
            } else {
                let given = places::get(self.ctx, object, self.channels[idx])?;
                if !absent(&given) {
                    *channel = number(&given)? as f32;
                }
            }
        }
        let [r, g, b, a] = channels;
        Ok(Some(Color { r, g, b, a }))
    }

    // What an object has under each of four names, in their order.
    fn four<T: Copy + Default>(
        &self,
        object: &Object<'js>,
        names: &[qjs::JSAtom; 4],
        read: impl Fn(&Value<'js>) -> Result<T>,
    ) -> Result<[T; 4]> {
        let mut four = [T::default(); 4];
        for (one, &name) in four.iter_mut().zip(names) {
            let given = places::get(self.ctx, object, name)?;
            if !absent(&given) {
                *one = read(&given)?;
            }
        }
        Ok(four)
    }

    // `position`, `margin` or `padding`: a number or a length for every side, two to four
    // lengths with blanks between them as CSS orders them, or an object with a side or more.
    fn sides(&self, value: &Value<'js>) -> Result<Edges<Option<Length>>> {
        if let Some(object) = value.as_object() {
            let [top, right, bottom, left] =
                self.four(object, &self.sides, |side| self.length(side))?;
            return Ok(Edges {
                top,
                right,
                bottom,
                left,
            });
        }
        if let Some(pixels) = value.as_number() {
            return Ok(Edges::all(Some(Length::Px(pixels))));
        }
        let Some(string) = value.as_string() else {
            return Ok(Edges::default());
        };
        let text = string.clone().to_cstring()?;
        let mut lengths = [None; 4];
        let mut count = 0;
        for (length, written) in lengths
            .iter_mut()
            .zip(text.as_str().split(' ').filter(|part| !part.is_empty()))
        {
            *length = self.length_written(written)?;
            count += 1;
        }
        let [first, second, third, fourth] = lengths;
        Ok(match count {
            1 => Edges::all(first),
            2 => Edges::symmetric(first, second),
            3 => Edges {
                top: first,
                right: second,
                bottom: third,
                left: second,
            },
            _ => Edges {
                top: first,
                right: second,
                bottom: third,
                left: fourth,
            },
        })
    }

    // A border's width: one length for every side, or an object with a side or more.
    fn border_width(&self, value: &Value<'js>) -> Result<Edges<Option<Length>>> {
        match value.as_object() {
            Some(object) => {
                let [top, right, bottom, left] =
                    self.four(object, &self.sides, |side| self.length(side))?;
                Ok(Edges {
                    top,
                    right,
                    bottom,
                    left,
                })
            }
            None => Ok(Edges::all(self.whole_border(value))),
        }
    }

    fn border_radius(&self, value: &Value<'js>) -> Result<Corners<Option<Length>>> {
        match value.as_object() {
            Some(object) => {
                let [top_left, top_right, bottom_left, bottom_right] =
                    self.four(object, &self.corners, |corner| self.length(corner))?;
                Ok(Corners {
                    top_left,
                    top_right,
                    bottom_left,
                    bottom_right,
                })
            }
            None => Ok(Corners::all(self.whole_border(value))),
        }
    }

    // A border's colour: one for every side, which is an object with a `b`, or an object
    // with a side or more.
    fn border_color(&self, value: &Value<'js>) -> Result<Edges<Option<Color>>> {
        let Some(object) = value.as_object() else {
            return Ok(Edges::default());
        };
        if !places::get(self.ctx, object, self.channels[2])?.is_undefined() {
            return Ok(Edges::all(self.color(value)?));
        }
        let [top, right, bottom, left] = self.four(object, &self.sides, |side| self.color(side))?;
        Ok(Edges {
            top,
            right,
            bottom,
            left,
        })
    }

    // Where to scroll to, as the component has it (`{ value: { $case, .. } }`), or as a creator
    // says it: the name of an element, or a point.
    fn scroll(&self, value: &Value<'js>) -> Result<Scroll<'js>> {
        if value.as_string().is_some_and(filled) {
            return Ok(Scroll::Reference(self.text(value)?));
        }
        let Some(given) = value.as_object() else {
            return Ok(Scroll::Unset);
        };
        let point = |position: &Value<'js>| -> Result<Scroll<'js>> {
            let axis = |name: qjs::JSAtom| -> Result<f32> {
                let Some(position) = position.as_object() else {
                    return Ok(0.0);
                };
                let along = places::get(self.ctx, position, name)?;
                Ok(if absent(&along) {
                    0.0
                } else {
                    number(&along)? as f32
                })
            };
            Ok(Scroll::Position {
                x: axis(self.x)?,
                y: axis(self.y)?,
            })
        };
        let union = places::get(self.ctx, given, self.value)?;
        if absent(&union) {
            let along = |name: qjs::JSAtom| -> Result<bool> {
                Ok(!absent(&places::get(self.ctx, given, name)?))
            };
            return if along(self.x)? || along(self.y)? {
                point(value)
            } else {
                Ok(Scroll::Unset)
            };
        }
        let Some(union) = union.as_object() else {
            return Ok(Scroll::Unset);
        };
        let case = places::get(self.ctx, union, self.case)?;
        let case = match case.as_string() {
            // (one that is not text is none of them)
            Some(case) => case.to_string().unwrap_or_default(),
            None => return Ok(Scroll::Unset),
        };
        Ok(match case.as_str() {
            "position" => point(&places::get(self.ctx, union, self.position)?)?,
            "reference" => {
                Scroll::Reference(self.text(&places::get(self.ctx, union, self.reference)?)?)
            }
            _ => Scroll::Unset,
        })
    }

    fn transform(&self, given: &Value<'js>, read: &mut TransformRead<'js>) -> Result<()> {
        let Some(object) = given.as_object() else {
            return Ok(());
        };
        let transform = &mut read.rest;
        places::for_each_own_prop(self.ctx, object, |key, get_val| {
            let Some(prop) = find(&self.layout, key) else {
                // one of the component's own fields, which the SDK's components pass on as it
                // is, under what the props say of the same field
                if self.own.contains(&key) {
                    self.strange.set(true);
                }
                return Ok(());
            };
            let value = get_val()?;
            // `undefined` is no length, none of a prop's choices, and no text, to the
            // functions that read those. A number has to be there to be read.
            let nothing = absent(&value);
            match prop {
                Layout::FlexBasis | Layout::FlexGrow if nothing => (),
                Layout::FlexShrink if nothing => transform.flex_shrink = None,
                Layout::Opacity if nothing => transform.opacity = None,
                Layout::ZIndex if nothing => transform.z_index = None,
                Layout::ElementId if nothing => read.element_id = None,
                Layout::ScrollPosition if nothing => read.scroll = None,
                Layout::ScrollVisible if nothing => transform.scroll_visible = None,
                Layout::Width => transform.width = self.length(&value)?,
                Layout::Height => transform.height = self.length(&value)?,
                Layout::MinWidth => transform.min_width = self.length(&value)?,
                Layout::MaxWidth => transform.max_width = self.length(&value)?,
                Layout::MinHeight => transform.min_height = self.length(&value)?,
                Layout::MaxHeight => transform.max_height = self.length(&value)?,
                Layout::Position => transform.position = self.sides(&value)?,
                Layout::Margin => transform.margin = self.sides(&value)?,
                Layout::Padding => transform.padding = self.sides(&value)?,
                Layout::Display => {
                    transform.display = self.choice(&value, display)?.unwrap_or_default()
                }
                Layout::JustifyContent => {
                    transform.justify_content = self.choice(&value, justify)?.unwrap_or_default()
                }
                Layout::PositionType => {
                    transform.position_type =
                        self.choice(&value, position_type)?.unwrap_or_default()
                }
                Layout::AlignSelf => {
                    transform.align_self = self.choice(&value, align)?.unwrap_or_default()
                }
                Layout::AlignItems => transform.align_items = self.choice(&value, align)?,
                Layout::AlignContent => transform.align_content = self.choice(&value, align)?,
                Layout::FlexDirection => {
                    transform.flex_direction =
                        self.choice(&value, flex_direction)?.unwrap_or_default()
                }
                Layout::FlexWrap => transform.flex_wrap = self.choice(&value, flex_wrap)?,
                Layout::Overflow => {
                    transform.overflow = self.choice(&value, overflow)?.unwrap_or_default()
                }
                Layout::PointerFilter => {
                    transform.pointer_filter =
                        self.choice(&value, pointer_filter)?.unwrap_or_default()
                }
                Layout::FlexBasis => transform.flex_basis = number(&value)? as f32,
                Layout::FlexGrow => transform.flex_grow = number(&value)? as f32,
                Layout::FlexShrink => transform.flex_shrink = Some(number(&value)? as f32),
                Layout::Opacity => transform.opacity = Some(number(&value)? as f32),
                Layout::ZIndex => transform.z_index = Some(whole(&value)?),
                Layout::BorderWidth => transform.border_width = self.border_width(&value)?,
                Layout::BorderRadius => transform.border_radius = self.border_radius(&value)?,
                Layout::BorderColor => transform.border_color = self.border_color(&value)?,
                Layout::ElementId => read.element_id = Some(self.text(&value)?),
                Layout::ScrollPosition => read.scroll = Some(self.scroll(&value)?),
                // by name, as a creator says it, or by number, as the component has it
                Layout::ScrollVisible => {
                    let named = match value.as_string() {
                        Some(string) => show_scroll_bar(string.clone().to_cstring()?.as_str()),
                        None => None,
                    };
                    transform.scroll_visible = Some(match named {
                        Some(named) => named,
                        None => match whole(&value)? {
                            1 => ShowScrollBar::OnlyVertical,
                            2 => ShowScrollBar::OnlyHorizontal,
                            3 => ShowScrollBar::Hidden,
                            _ => ShowScrollBar::Both,
                        },
                    })
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    // A texture: what it is of (`name`: `src`, or `userId` for a portrait), and how it is
    // wrapped and filtered.
    #[allow(clippy::type_complexity)]
    fn texture(
        &self,
        value: &Value<'js>,
        name: qjs::JSAtom,
    ) -> Result<Option<(Option<Str<'js>>, Option<TextureWrap>, Option<TextureFilter>)>> {
        let Some(object) = value.as_object() else {
            return Ok(None);
        };
        let of = places::get(self.ctx, object, name)?;
        let of = if absent(&of) {
            None
        } else {
            Some(self.text(&of)?)
        };
        let wrap = self.choice(
            &places::get(self.ctx, object, self.wrap_mode)?,
            texture_wrap,
        )?;
        let filter = self.choice(
            &places::get(self.ctx, object, self.filter_mode)?,
            texture_filter,
        )?;
        Ok(Some((of, wrap, filter)))
    }

    // A background is there if its object has anything in it at all, or if there is one to
    // begin with (`before`, a button's), which what is given goes over.
    fn background(
        &self,
        given: &Value<'js>,
        before: Option<BackgroundRead<'js>>,
    ) -> Result<Option<BackgroundRead<'js>>> {
        let Some(object) = given.as_object() else {
            return Ok(before);
        };
        let mut any = before.is_some();
        let mut read = before.unwrap_or_default();
        let mut portrait = None;
        let mut video = None;
        places::for_each_own_prop(self.ctx, object, |key, get_val| {
            any = true;
            let Some(prop) = find(&self.behind, key) else {
                return Ok(());
            };
            let value = get_val()?;
            if absent(&value) {
                // a colour given as nothing is no colour
                if let Behind::Color = prop {
                    read.rest.color = None;
                }
                return Ok(());
            }
            match prop {
                Behind::Color => read.rest.color = self.color(&value)?,
                Behind::TextureMode => {
                    read.rest.texture_mode = self
                        .choice(&value, texture_mode)?
                        .unwrap_or(TextureMode::Center)
                }
                Behind::TextureSlices => {
                    if let Some(slices) = value.as_object() {
                        let [top, right, bottom, left] =
                            self.four(slices, &self.sides, |side| Ok(number(side)? as f32))?;
                        read.rest.texture_slices = Some(Slices {
                            top,
                            left,
                            right,
                            bottom,
                        });
                    }
                }
                Behind::Uvs => {
                    if let Some(uvs) = value.as_array() {
                        for uv in uvs.iter::<Value>() {
                            read.uvs.push(number(&uv?)? as f32);
                        }
                    }
                }
                Behind::Texture => {
                    if let Some((of, wrap, filter)) = self.texture(&value, self.src)? {
                        read.texture = Some((false, of, wrap, filter));
                    }
                }
                Behind::AvatarTexture => portrait = self.texture(&value, self.user_id)?,
                Behind::VideoTexture => {
                    if let Some(object) = value.as_object() {
                        let player = places::get(self.ctx, object, self.video_player)?;
                        let player = if absent(&player) {
                            0
                        } else {
                            number(&player)? as u32
                        };
                        let wrap = self.choice(
                            &places::get(self.ctx, object, self.wrap_mode)?,
                            texture_wrap,
                        )?;
                        let filter = self.choice(
                            &places::get(self.ctx, object, self.filter_mode)?,
                            texture_filter,
                        )?;
                        video = Some((player, wrap, filter));
                    }
                }
            }
            Ok(())
        })?;
        // a portrait only where there is no texture, and a video only where there is neither
        if let (None, Some((of, wrap, filter))) = (&read.texture, portrait) {
            read.texture = Some((true, of, wrap, filter));
        }
        if read.texture.is_none() {
            read.video = video;
        }
        Ok(any.then_some(read))
    }

    // One prop of a text, an input or a dropdown: the same whether it is the component's own
    // prop (`Label`) or inside one (`uiText`). False for a prop that is none of theirs.
    fn lettering(
        &self,
        element: &mut Element<'js>,
        prop: Prop,
        value: &Value<'js>,
    ) -> Result<bool> {
        match prop {
            Prop::Color => element.color = self.color(value)?,
            Prop::FontSize => element.font_size = self.font_size(value)?,
            Prop::Font => element.font = self.choice(value, font)?,
            Prop::TextAlign => element.text_align = self.choice(value, text_align)?,
            Prop::FontSrc => element.font_src = Some(self.text(value)?),
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn text_prop(&self, element: &mut Element<'js>, prop: Prop, value: &Value<'js>) -> Result<()> {
        if self.lettering(element, prop, value)? {
            return Ok(());
        }
        match prop {
            Prop::Value => element.value = Some(self.text(value)?),
            Prop::TextWrap => {
                element.text_wrap = self.choice(value, text_wrap)?.unwrap_or_default()
            }
            Prop::OutlineWidth => element.outline_width = Some(number(value)? as f32),
            Prop::OutlineColor => element.outline_color = self.color(value)?,
            _ => (),
        }
        Ok(())
    }

    fn read(&self, which: Sdk, props: &Object<'js>) -> Result<Option<Element<'js>>> {
        let mut element = Element::default();
        if which == Sdk::Button {
            // what a button has before it is given anything, which is its variant's to say
            let variant = places::get(self.ctx, props, self.variant)?;
            let secondary = variant.as_string().is_some_and(|variant| {
                variant
                    .to_string()
                    .is_ok_and(|variant| variant == "secondary")
            });
            if secondary {
                element.button.variant = Variant::Secondary;
            }
            let (transform, text, background) = element.button.start();
            element.transform.rest = transform;
            element.color = text.color;
            element.background = Some(BackgroundRead {
                rest: background,
                ..BackgroundRead::default()
            });
        }
        let mut at = 0;
        places::for_each_own_prop(self.ctx, props, |key, get_val| {
            at += 1;
            let Some(prop) = find(&self.props, key) else {
                return Ok(());
            };
            let value = get_val()?;
            // what counts for being there at all, whatever it is
            match prop {
                Prop::Listener(listener) => {
                    element.listener_at[listener as usize] = Some(at);
                    if truthy(&value) {
                        element.listeners |= 1 << listener;
                    }
                    return Ok(());
                }
                Prop::Result if matches!(which, Sdk::Input | Sdk::Dropdown) => {
                    element.results = true;
                    return Ok(());
                }
                Prop::Value if which == Sdk::Input => {
                    element.typed = Some(match absent(&value) {
                        true => None,
                        false => Some(self.text(&value)?.as_str().to_owned()),
                    });
                    return Ok(());
                }
                _ => (),
            }
            if absent(&value) {
                // given as nothing, where that is not the same as not being given
                match prop {
                    Prop::Color if !which.is_entity() => element.color = None,
                    Prop::SelectedIndex if which == Sdk::Dropdown => {
                        element.selected_index = Some(None)
                    }
                    _ => (),
                }
                return Ok(());
            }
            match prop {
                Prop::Transform => {
                    let own = self.not_text.replace(false);
                    self.transform(&value, &mut element.transform)?;
                    element.transform_not_text |= self.not_text.replace(own);
                }
                Prop::Background => {
                    let own = self.not_text.replace(false);
                    element.background = self.background(&value, element.background.take())?;
                    element.background_not_text |= self.not_text.replace(own);
                }
                _ if which.is_entity() => match prop {
                    Prop::Children => element.children = Some(value),
                    Prop::Text => {
                        if let Some(object) = value.as_object() {
                            element.has_text = true;
                            places::for_each_own_prop(self.ctx, object, |key, get_val| {
                                let Some(prop) = find(&self.props, key) else {
                                    return Ok(());
                                };
                                let value = get_val()?;
                                if !absent(&value) {
                                    // one of these that JavaScript counts as false is left in
                                    // the text by `UiEntity`, where the others take it out
                                    let lettering = matches!(
                                        prop,
                                        Prop::Font | Prop::TextAlign | Prop::FontSize
                                    );
                                    if lettering && !truthy(&value) {
                                        self.strange.set(true);
                                    }
                                    self.text_prop(&mut element, prop, &value)?;
                                }
                                Ok(())
                            })?;
                        }
                    }
                    Prop::Raw(part) => element.raw[part] = Some(value),
                    _ => (),
                },
                _ if which.is_text() => match prop {
                    Prop::Variant => (),
                    Prop::Disabled => {
                        element.button.disabled = which == Sdk::Button && truthy(&value)
                    }
                    prop => self.text_prop(&mut element, prop, &value)?,
                },
                // an input or a dropdown
                _ if self.lettering(&mut element, prop, &value)? => (),
                Prop::Disabled => element.disabled = truthy(&value),
                Prop::Placeholder => element.placeholder = Some(self.text(&value)?),
                Prop::PlaceholderColor => element.placeholder_color = self.color(&value)?,
                Prop::MultiLine => element.multi_line = Some(truthy(&value)),
                Prop::ClearOnSubmit => element.clear_on_submit = Some(truthy(&value)),
                Prop::AcceptEmpty => element.accept_empty = truthy(&value),
                Prop::EmptyLabel => element.empty_label = Some(self.text(&value)?),
                Prop::SelectedIndex => element.selected_index = Some(Some(whole(&value)?)),
                Prop::Options => {
                    if let Some(options) = value.as_array() {
                        let options = options.iter::<Value>();
                        element.options = options
                            .map(|option| self.text(&option?))
                            .collect::<Result<_>>()?;
                    }
                }
                _ => (),
            }
            Ok(())
        })?;
        element.not_text = self.not_text.get();
        Ok((!self.strange.get()).then_some(element))
    }
}
