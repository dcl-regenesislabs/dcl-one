//! What the SDK's UI components take, as types: what is left of a creator's props once the
//! forms particular to a language are read (a JavaScript scene's `'10px'`, `'4px 8px'`,
//! `'flex-start'`). A front end fills these; `write.rs` turns them into the components' bytes.
//!
//! The defaults are the SDK's, which are not always the engine's: a transform is written with
//! a width of `auto`, an opacity and a place in the stacking order whether or not it was given
//! any, a text with how it wraps, a background with how its texture is laid out. Where a
//! default is `Some`, `None` is how a front end says the prop was given as nothing: the field
//! is then left to the engine.

/// What is known of the screen for one rendering: what turns pixels and `vw` into the
/// engine's points, and the two areas a renderer can be placed in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Env {
    /// The UI scale factor: every length given in pixels, and every font size, is multiplied
    /// by it.
    pub scale: f64,
    /// The canvas, for `vw` and `vh`. Without one a length in either is its number, in points.
    pub canvas: Option<Canvas>,
    /// The device's safe area, as the distance in from each edge of the canvas.
    pub screen_inset: Insets,
    /// The area free of the Explorer's own interface, likewise.
    pub interactable: Insets,
}

impl Default for Env {
    fn default() -> Self {
        Self {
            scale: 1.0,
            canvas: None,
            screen_inset: Insets::default(),
            interactable: Insets::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Canvas {
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub top: f64,
    pub left: f64,
    pub right: f64,
    pub bottom: f64,
}

/// A size or a distance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    Auto,
    /// Pixels of the virtual screen: multiplied by the scale factor.
    Px(f64),
    Percent(f64),
    /// Hundredths of the canvas's width.
    Vw(f64),
    /// Hundredths of the canvas's height.
    Vh(f64),
}

/// One value for each side.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Edges<T> {
    pub top: T,
    pub right: T,
    pub bottom: T,
    pub left: T,
}

impl<T: Copy> Edges<T> {
    pub fn all(value: T) -> Self {
        Self::symmetric(value, value)
    }

    /// One value for the top and bottom, another for the left and right.
    pub fn symmetric(vertical: T, horizontal: T) -> Self {
        Self {
            top: vertical,
            right: horizontal,
            bottom: vertical,
            left: horizontal,
        }
    }
}

/// One value for each corner.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Corners<T> {
    pub top_left: T,
    pub top_right: T,
    pub bottom_left: T,
    pub bottom_right: T,
}

impl<T: Copy> Corners<T> {
    pub fn all(value: T) -> Self {
        Self {
            top_left: value,
            top_right: value,
            bottom_left: value,
            bottom_right: value,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const WHITE: Color = Color::new(1.0, 1.0, 1.0, 1.0);

    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }
}

// An enum of the protocol's, with the numbers the protocol gives its values.
macro_rules! choices {
    ($(#[$doc:meta])* $name:ident { $first:ident = $number:literal $(, $rest:ident = $more:literal)* $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        #[repr(i32)]
        pub enum $name {
            #[default]
            $first = $number,
            $($rest = $more,)*
        }
    };
}

choices!(Display { Flex = 0, None = 1 });
choices!(PositionType { Relative = 0, Absolute = 1 });
choices!(Align {
    Auto = 0,
    FlexStart = 1,
    Center = 2,
    FlexEnd = 3,
    Stretch = 4,
    Baseline = 5,
    SpaceBetween = 6,
    SpaceAround = 7,
});
choices!(Justify {
    FlexStart = 0,
    Center = 1,
    FlexEnd = 2,
    SpaceBetween = 3,
    SpaceAround = 4,
    SpaceEvenly = 5,
});
choices!(FlexDirection { Row = 0, Column = 1, ColumnReverse = 2, RowReverse = 3 });
choices!(FlexWrap { NoWrap = 0, Wrap = 1, WrapReverse = 2 });
choices!(Overflow { Visible = 0, Hidden = 1, Scroll = 2 });
choices!(PointerFilter { None = 0, Block = 1 });
choices!(ShowScrollBar { Both = 0, OnlyVertical = 1, OnlyHorizontal = 2, Hidden = 3 });
choices!(TextAlign {
    TopLeft = 0,
    TopCenter = 1,
    TopRight = 2,
    MiddleLeft = 3,
    MiddleCenter = 4,
    MiddleRight = 5,
    BottomLeft = 6,
    BottomCenter = 7,
    BottomRight = 8,
});
choices!(Font { SansSerif = 0, Serif = 1, Monospace = 2 });
choices!(TextWrap { Wrap = 0, NoWrap = 1 });
choices!(
    /// How a background's texture is laid out. The SDK's choice for a background that names
    /// none is `Center`, which is `Background`'s default and not this one's.
    TextureMode { NineSlices = 0, Center = 1, Stretch = 2 }
);
choices!(TextureWrap { Repeat = 0, Clamp = 1, Mirror = 2 });
choices!(TextureFilter { Point = 0, Bilinear = 1, Trilinear = 2 });

/// Where a scrolling element is scrolled to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollPosition<'a> {
    /// A fraction of the way along each axis.
    Position { x: f32, y: f32 },
    /// The `element_id` of an element inside it.
    Reference(&'a str),
    /// Nowhere in particular.
    Unset,
}

/// Layout: `uiTransform`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform<'a> {
    pub display: Display,
    pub position_type: PositionType,
    pub align_self: Align,
    pub align_items: Option<Align>,
    pub align_content: Option<Align>,
    pub justify_content: Justify,
    pub flex_direction: FlexDirection,
    pub flex_wrap: Option<FlexWrap>,
    /// Written without a unit, and not scaled.
    pub flex_basis: f32,
    pub flex_grow: f32,
    pub flex_shrink: Option<f32>,
    pub overflow: Overflow,
    pub pointer_filter: PointerFilter,
    /// Without one the width is `auto`.
    pub width: Option<Length>,
    pub height: Option<Length>,
    pub min_width: Option<Length>,
    pub max_width: Option<Length>,
    pub min_height: Option<Length>,
    pub max_height: Option<Length>,
    pub position: Edges<Option<Length>>,
    pub margin: Edges<Option<Length>>,
    pub padding: Edges<Option<Length>>,
    pub border_width: Edges<Option<Length>>,
    pub border_radius: Corners<Option<Length>>,
    pub border_color: Edges<Option<Color>>,
    /// 1 unless said. None leaves it to the engine, for which it is 1 too.
    pub opacity: Option<f32>,
    /// 0 unless said. None leaves it to the engine, likewise.
    pub z_index: Option<i32>,
    /// A name for `ScrollPosition::Reference` to find this element by.
    pub element_id: Option<&'a str>,
    pub scroll_position: Option<ScrollPosition<'a>>,
    pub scroll_visible: Option<ShowScrollBar>,
}

impl Default for Transform<'_> {
    fn default() -> Self {
        Self {
            display: Display::Flex,
            position_type: PositionType::Relative,
            align_self: Align::Auto,
            align_items: None,
            align_content: None,
            justify_content: Justify::FlexStart,
            flex_direction: FlexDirection::Row,
            flex_wrap: None,
            flex_basis: 0.0,
            flex_grow: 0.0,
            flex_shrink: None,
            overflow: Overflow::Visible,
            pointer_filter: PointerFilter::None,
            width: None,
            height: None,
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            position: Edges::default(),
            margin: Edges::default(),
            padding: Edges::default(),
            border_width: Edges::default(),
            border_radius: Corners::default(),
            border_color: Edges::default(),
            opacity: Some(1.0),
            z_index: Some(0),
            element_id: None,
            scroll_position: None,
            scroll_visible: None,
        }
    }
}

impl Transform<'_> {
    /// Fill one of the areas a renderer can be placed in (`ScreenInsetArea`,
    /// `InteractableArea`), whatever position was given. The area is in the canvas's own
    /// pixels, which the scale factor does not apply to: it is divided out here for the
    /// writing to multiply back in.
    pub fn fill(&mut self, area: &Insets, env: &Env) {
        let factor = if env.scale > 0.0 { env.scale } else { 1.0 };
        let edge = |inset: f64| Some(Length::Px(inset / factor));
        self.position_type = PositionType::Absolute;
        self.position = Edges {
            top: edge(area.top),
            right: edge(area.right),
            bottom: edge(area.bottom),
            left: edge(area.left),
        };
    }
}

/// A font's size: pixels of the virtual screen, or hundredths of the canvas's width or height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FontSize {
    Px(f64),
    Vw(f64),
    Vh(f64),
}

/// A text: `uiText`, a `Label`, a `Button`'s caption.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Text<'a> {
    pub value: &'a str,
    pub color: Option<Color>,
    pub text_align: Option<TextAlign>,
    pub font: Option<Font>,
    pub font_size: Option<FontSize>,
    pub text_wrap: TextWrap,
    pub outline_width: Option<f32>,
    pub outline_color: Option<Color>,
    /// A font file of the scene's, or a family's name; `font` is what is used without it.
    pub font_src: Option<&'a str>,
}

/// The four fractions a nine-sliced texture is cut at.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Slices {
    pub top: f32,
    pub left: f32,
    pub right: f32,
    pub bottom: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Texture<'a> {
    /// A file of the scene's, or an address.
    Image {
        src: &'a str,
        wrap: Option<TextureWrap>,
        filter: Option<TextureFilter>,
    },
    /// A player's portrait.
    Avatar {
        user_id: &'a str,
        wrap: Option<TextureWrap>,
        filter: Option<TextureFilter>,
    },
    /// What a video player is showing: the entity the player is on.
    Video {
        player: u32,
        wrap: Option<TextureWrap>,
        filter: Option<TextureFilter>,
    },
}

/// A colour or an image behind an element: `uiBackground`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Background<'a> {
    pub color: Option<Color>,
    pub texture: Option<Texture<'a>>,
    pub texture_mode: TextureMode,
    pub texture_slices: Option<Slices>,
    /// Texture coordinates of the four corners, from the bottom left clockwise. None is the
    /// whole texture.
    pub uvs: &'a [f32],
}

impl Default for Background<'_> {
    fn default() -> Self {
        Self {
            color: None,
            texture: None,
            texture_mode: TextureMode::Center,
            texture_slices: None,
            uvs: &[],
        }
    }
}

/// A field to type into: `Input`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Input<'a> {
    pub placeholder: &'a str,
    pub color: Option<Color>,
    pub placeholder_color: Option<Color>,
    pub disabled: bool,
    pub text_align: Option<TextAlign>,
    pub font: Option<Font>,
    pub font_size: Option<FontSize>,
    /// What the field holds. Without one the engine keeps what the player typed.
    pub value: Option<&'a str>,
    pub multi_line: Option<bool>,
    pub clear_on_submit: Option<bool>,
    pub font_src: Option<&'a str>,
}

/// A list to choose from: `Dropdown`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Dropdown<'a> {
    pub accept_empty: bool,
    pub empty_label: Option<&'a str>,
    pub options: &'a [&'a str],
    /// None leaves it to the engine. The SDK says `nothing_chosen` where a creator says
    /// nothing, which is what the engine would take it for.
    pub selected_index: Option<i32>,
    pub disabled: bool,
    pub color: Option<Color>,
    pub text_align: Option<TextAlign>,
    pub font: Option<Font>,
    pub font_size: Option<FontSize>,
    pub font_src: Option<&'a str>,
}

impl Dropdown<'_> {
    /// The index that stands for no choice having been made: the first option, or none of
    /// them where none is allowed.
    pub fn nothing_chosen(accept_empty: bool) -> i32 {
        if accept_empty {
            -1
        } else {
            0
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Variant {
    #[default]
    Primary,
    Secondary,
}

/// What makes a text with a background a `Button`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Button {
    pub variant: Variant,
    pub disabled: bool,
}

impl Button {
    // the SDK's red
    const ACCENT: Color = Color::new(0.98, 0.17, 0.33, 1.0);

    /// The transform, caption and background a button has before it is given any: a height,
    /// and the variant's two colours. What a creator gives goes over these, a colour given as
    /// nothing included.
    pub fn start(&self) -> (Transform<'static>, Text<'static>, Background<'static>) {
        let (behind, caption) = match self.variant {
            Variant::Primary => (Self::ACCENT, Color::WHITE),
            Variant::Secondary => (Color::WHITE, Self::ACCENT),
        };
        (
            Transform {
                height: Some(Length::Px(36.0)),
                ..Transform::default()
            },
            Text {
                color: Some(caption),
                ..Text::default()
            },
            Background {
                color: Some(behind),
                ..Background::default()
            },
        )
    }

    /// A disabled button's colours are at half their opacity, whoever chose them.
    pub fn dim(&self, text: &mut Text, background: &mut Option<Background>) {
        if !self.disabled {
            return;
        }
        let behind = background
            .as_mut()
            .and_then(|background| background.color.as_mut());
        for color in text.color.as_mut().into_iter().chain(behind) {
            color.a /= 2.0;
        }
    }
}
