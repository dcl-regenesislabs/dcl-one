//! The UI components' bytes from the typed props: what the SDK's components and its generated
//! encoders make of the same props between them, a field at a time.
//!
//! A length in pixels is multiplied by the scale factor and one in `vw` or `vh` taken from the
//! canvas, both in double precision and in the SDK's order of operations: the result is
//! rounded to the component's single precision once, as the SDK's is.

use crate::{props::*, wire::Writer};

// the protocol's units for a length
const UNDEFINED: i32 = 0;
const POINT: i32 = 1;
const PERCENT: i32 = 2;
const AUTO: i32 = 3;

impl Env {
    // a hundredth of the canvas's width or height, `scale` of them
    fn of_canvas(&self, scale: f64, height: bool) -> f64 {
        match self.canvas {
            Some(canvas) => (if height { canvas.height } else { canvas.width }) / 100.0 * scale,
            None => scale,
        }
    }

    fn length(&self, length: Length) -> (f64, i32) {
        match length {
            Length::Auto => (0.0, AUTO),
            Length::Px(pixels) => (pixels * self.scale, POINT),
            Length::Percent(percent) => (percent, PERCENT),
            Length::Vw(scale) => (self.of_canvas(scale, false), POINT),
            Length::Vh(scale) => (self.of_canvas(scale, true), POINT),
        }
    }

    // A font's size in points: whole, the fraction dropped.
    fn font_size(&self, size: FontSize) -> i32 {
        (match size {
            FontSize::Px(pixels) => pixels * self.scale,
            FontSize::Vw(scale) => self.of_canvas(scale, false),
            FontSize::Vh(scale) => self.of_canvas(scale, true),
        }) as i32
    }
}

impl Writer<'_> {
    // A length in a field that is always there: its unit in `field`, its number in the next.
    fn length(&mut self, field: u32, length: Option<Length>, env: &Env, without: i32) {
        let (value, unit) = length.map_or((0.0, without), |length| env.length(length));
        self.int(field, unit);
        self.rounded(field + 1, value);
    }

    // A length in a field that is there only when given.
    fn length_given(&mut self, field: u32, length: Option<Length>, env: &Env) {
        if let Some(length) = length {
            let (value, unit) = env.length(length);
            self.int_always(field, unit);
            self.float_always(field + 1, value as f32);
        }
    }

    fn color(&mut self, field: u32, color: Option<Color>) {
        if let Some(color) = color {
            self.nested(field, |writer| {
                writer.float(1, color.r);
                writer.float(2, color.g);
                writer.float(3, color.b);
                writer.float(4, color.a);
            });
        }
    }

    fn choice<T: Copy + Into<i32>>(&mut self, field: u32, choice: Option<T>) {
        if let Some(choice) = choice {
            self.int_always(field, choice.into());
        }
    }

    fn text_given(&mut self, field: u32, text: Option<&str>) {
        if let Some(text) = text {
            self.text_always(field, text);
        }
    }

    // what a text, an input and a dropdown share: an alignment, a font and its size
    fn lettering(
        &mut self,
        field: u32,
        align: Option<TextAlign>,
        font: Option<Font>,
        size: Option<FontSize>,
        env: &Env,
    ) {
        self.choice(field, align);
        self.choice(field + 1, font);
        if let Some(size) = size {
            self.int_always(field + 2, env.font_size(size));
        }
    }
}

macro_rules! numbered {
    ($($name:ident),*) => {
        $(impl From<$name> for i32 {
            fn from(choice: $name) -> i32 {
                choice as i32
            }
        })*
    };
}

numbered!(
    Display,
    PositionType,
    Align,
    Justify,
    FlexDirection,
    FlexWrap,
    Overflow,
    PointerFilter,
    ShowScrollBar,
    TextAlign,
    Font,
    TextWrap,
    TextureMode,
    TextureWrap,
    TextureFilter
);

/// A `UiTransform` but for `parent` and `rightOf`, its first two fields, which are where the
/// node is (`Nodes`) and not a prop.
pub fn transform(transform: &Transform, env: &Env, out: &mut Vec<u8>) {
    let mut writer = Writer(out);
    let Transform {
        display,
        position_type,
        align_self,
        align_items,
        align_content,
        justify_content,
        flex_direction,
        flex_wrap,
        flex_basis,
        flex_grow,
        flex_shrink,
        overflow,
        pointer_filter,
        width,
        height,
        min_width,
        max_width,
        min_height,
        max_height,
        position,
        margin,
        padding,
        border_width,
        border_radius,
        border_color,
        opacity,
        z_index,
        element_id,
        scroll_position,
        scroll_visible,
    } = *transform;
    writer.choice(3, align_content);
    writer.choice(4, align_items);
    writer.choice(5, flex_wrap);
    if let Some(shrink) = flex_shrink {
        writer.float_always(6, shrink);
    }
    writer.int(7, position_type.into());
    writer.int(8, align_self.into());
    writer.int(9, flex_direction.into());
    writer.int(10, justify_content.into());
    writer.int(11, overflow.into());
    writer.int(12, display.into());
    // 13 is the basis's unit, which the SDK has no prop for
    writer.float(14, flex_basis);
    writer.float(15, flex_grow);
    writer.length(16, width, env, AUTO);
    writer.length(18, height, env, UNDEFINED);
    writer.length(20, min_width, env, UNDEFINED);
    writer.length(22, min_height, env, UNDEFINED);
    writer.length(24, max_width, env, UNDEFINED);
    writer.length(26, max_height, env, UNDEFINED);
    for (field, edges) in [(28, position), (36, margin), (44, padding)] {
        writer.length(field, edges.left, env, UNDEFINED);
        writer.length(field + 2, edges.top, env, UNDEFINED);
        writer.length(field + 4, edges.right, env, UNDEFINED);
        writer.length(field + 6, edges.bottom, env, UNDEFINED);
    }
    writer.int_always(52, pointer_filter.into());
    writer.length_given(53, border_width.left, env);
    writer.length_given(55, border_width.top, env);
    writer.length_given(57, border_width.right, env);
    writer.length_given(59, border_width.bottom, env);
    writer.length_given(61, border_radius.top_left, env);
    writer.length_given(63, border_radius.top_right, env);
    writer.length_given(65, border_radius.bottom_left, env);
    writer.length_given(67, border_radius.bottom_right, env);
    writer.color(69, border_color.top);
    writer.color(70, border_color.bottom);
    writer.color(71, border_color.left);
    writer.color(72, border_color.right);
    if let Some(opacity) = opacity {
        writer.float_always(73, opacity);
    }
    writer.text_given(74, element_id);
    if let Some(position) = scroll_position {
        writer.nested(75, |writer| match position {
            ScrollPosition::Position { x, y } => writer.nested(1, |writer| {
                writer.float(1, x);
                writer.float(2, y);
            }),
            ScrollPosition::Reference(reference) => writer.text_always(2, reference),
            ScrollPosition::Unset => (),
        });
    }
    writer.choice(76, scroll_visible);
    if let Some(z_index) = z_index {
        writer.int_always(77, z_index);
    }
}

/// A `UiText`.
pub fn text(text: &Text, env: &Env, out: &mut Vec<u8>) {
    let mut writer = Writer(out);
    writer.text(1, text.value);
    writer.color(2, text.color);
    writer.lettering(3, text.text_align, text.font, text.font_size, env);
    writer.int_always(6, text.text_wrap.into());
    if let Some(width) = text.outline_width {
        writer.float_always(7, width);
    }
    writer.color(8, text.outline_color);
    writer.text_given(9, text.font_src);
}

/// A `UiBackground`.
pub fn background(background: &Background, out: &mut Vec<u8>) {
    let mut writer = Writer(out);
    writer.color(1, background.color);
    if let Some(texture) = background.texture {
        // a union of the kinds of texture, with the one that it is inside
        writer.nested(2, |writer| {
            let (field, name, player, wrap, filter) = match texture {
                Texture::Image { src, wrap, filter } => (1, src, 0, wrap, filter),
                Texture::Avatar {
                    user_id,
                    wrap,
                    filter,
                } => (2, user_id, 0, wrap, filter),
                Texture::Video {
                    player,
                    wrap,
                    filter,
                } => (3, "", player, wrap, filter),
            };
            writer.nested(field, |writer| {
                // a file or a player is named, and a video's player is numbered
                writer.text(1, name);
                writer.unsigned(1, player);
                writer.choice(2, wrap);
                writer.choice(3, filter);
            });
        });
    }
    writer.int(3, background.texture_mode.into());
    if let Some(slices) = background.texture_slices {
        writer.nested(4, |writer| {
            writer.float(1, slices.top);
            writer.float(2, slices.left);
            writer.float(3, slices.right);
            writer.float(4, slices.bottom);
        });
    }
    writer.floats(5, background.uvs);
}

/// A `UiInput`.
pub fn input(input: &Input, env: &Env, out: &mut Vec<u8>) {
    let mut writer = Writer(out);
    writer.text(1, input.placeholder);
    writer.color(2, input.color);
    writer.color(3, input.placeholder_color);
    writer.flag(4, input.disabled);
    writer.lettering(10, input.text_align, input.font, input.font_size, env);
    writer.text_given(13, input.value);
    if let Some(multi_line) = input.multi_line {
        writer.flag_always(14, multi_line);
    }
    if let Some(clear) = input.clear_on_submit {
        writer.flag_always(15, clear);
    }
    writer.text_given(16, input.font_src);
}

/// A `UiDropdown`.
pub fn dropdown(dropdown: &Dropdown, env: &Env, out: &mut Vec<u8>) {
    let mut writer = Writer(out);
    writer.flag(1, dropdown.accept_empty);
    writer.text_given(2, dropdown.empty_label);
    for option in dropdown.options {
        writer.text_always(3, option);
    }
    if let Some(selected) = dropdown.selected_index {
        writer.int_always(4, selected);
    }
    writer.flag(5, dropdown.disabled);
    writer.color(6, dropdown.color);
    writer.lettering(
        10,
        dropdown.text_align,
        dropdown.font,
        dropdown.font_size,
        env,
    );
    writer.text_given(13, dropdown.font_src);
}

// Each expected value is what the SDK's own components and encoder sent for the same props,
// taken from a run of `ui-compare`'s sweeps in V8.
#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    // nothing known of the canvas
    fn bare() -> Env {
        Env::default()
    }

    // the canvas the UI tests' engine describes: 1280 by 800, against a virtual 1920 by 1080
    fn canvas() -> Env {
        Env {
            scale: f64::min(1280.0 / 1920.0, 800.0 / 1080.0),
            canvas: Some(Canvas {
                width: 1280.0,
                height: 800.0,
            }),
            screen_inset: Insets {
                top: 40.0,
                left: 8.0,
                right: 8.0,
                bottom: 16.0,
            },
            interactable: Insets {
                top: 10.0,
                left: 320.0,
                right: 0.0,
                bottom: 20.0,
            },
        }
    }

    fn layout(transform: &Transform, env: &Env) -> String {
        let mut bytes = Vec::new();
        super::transform(transform, env, &mut bytes);
        hex(&bytes)
    }

    fn sized(width: Length, env: &Env) -> String {
        layout(
            &Transform {
                width: Some(width),
                ..Transform::default()
            },
            env,
        )
    }

    // what every transform ends with: no pointer filter, an opacity of 1, a z-index of 0
    const REST: &str = "a00300cd040000803fe80400";

    #[test]
    fn a_transform_given_nothing_has_the_sdks_defaults() {
        assert_eq!(
            layout(&Transform::default(), &bare()),
            format!("800103{REST}")
        );
    }

    #[test]
    fn pixels_are_scaled_and_percentages_are_not() {
        assert_eq!(
            sized(Length::Px(7.0), &bare()),
            format!("8001018d010000e040{REST}")
        );
        assert_eq!(
            sized(Length::Px(7.0), &canvas()),
            format!("8001018d0155559540{REST}")
        );
        assert_eq!(
            sized(Length::Percent(50.0), &canvas()),
            format!("8001028d0100004842{REST}")
        );
        assert_eq!(sized(Length::Auto, &canvas()), format!("800103{REST}"));
        // a unit, and no number for 0
        assert_eq!(sized(Length::Px(0.0), &canvas()), format!("800101{REST}"));
        assert_eq!(
            sized(Length::Px(f64::NAN), &canvas()),
            format!("8001018d010000c07f{REST}")
        );
    }

    #[test]
    fn viewport_units_are_of_the_canvas_or_the_number_itself() {
        assert_eq!(
            sized(Length::Vw(5.0), &canvas()),
            format!("8001018d0100008042{REST}")
        );
        assert_eq!(
            sized(Length::Vh(7.5), &canvas()),
            format!("8001018d0100007042{REST}")
        );
        assert_eq!(
            sized(Length::Vw(5.0), &bare()),
            format!("8001018d010000a040{REST}")
        );
    }

    #[test]
    fn sides_are_written_left_top_right_bottom() {
        // `position: '1px 2% 3 4vw'`
        let position = Edges {
            top: Some(Length::Px(1.0)),
            right: Some(Length::Percent(2.0)),
            bottom: Some(Length::Px(3.0)),
            left: Some(Length::Vw(4.0)),
        };
        assert_eq!(
            layout(&Transform { position, ..Transform::default() }, &canvas()),
            format!("800103e00101ed01cdcc4c42f00101fd01abaa2a3f8002028d02000000409002019d0200000040{REST}")
        );
        // `margin: { top: '2%', left: 'auto' }`
        let margin = Edges {
            top: Some(Length::Percent(2.0)),
            left: Some(Length::Auto),
            ..Edges::default()
        };
        assert_eq!(
            layout(
                &Transform {
                    margin,
                    ..Transform::default()
                },
                &bare()
            ),
            format!("800103a00203b00202bd0200000040{REST}")
        );
        // `padding: { left: '4vw', bottom: '1.5px', right: '', top: ' 2 ' }`
        let padding = Edges {
            top: Some(Length::Px(2.0)),
            right: Some(Length::Px(0.0)),
            bottom: Some(Length::Px(1.5)),
            left: Some(Length::Vw(4.0)),
        };
        assert_eq!(
            layout(
                &Transform {
                    padding,
                    ..Transform::default()
                },
                &canvas()
            ),
            format!("800103e00201ed02cdcc4c42f00201fd02abaaaa3f8003019003019d030000803f{REST}")
        );
    }

    #[test]
    fn borders_are_written_only_where_given() {
        let border_radius = Corners {
            top_left: Some(Length::Px(1.0)),
            top_right: Some(Length::Px(2.0)),
            bottom_left: Some(Length::Px(3.0)),
            bottom_right: Some(Length::Px(4.0)),
        };
        assert_eq!(
            layout(&Transform { border_radius, ..Transform::default() }, &canvas()),
            "800103a00300e80301f503abaa2a3ff803018504abaaaa3f880401950400000040980401a504abaa2a40cd040000803fe80400"
        );
        let border_width = Edges::all(Some(Length::Px(0.5)));
        assert_eq!(
            layout(&Transform { border_width, ..Transform::default() }, &canvas()),
            "800103a00300a80301b503abaaaa3eb80301c503abaaaa3ec80301d503abaaaa3ed80301e503abaaaa3ecd040000803fe80400"
        );
    }

    #[test]
    fn the_fields_that_are_there_only_when_given() {
        let with = |transform: Transform| layout(&transform, &bare());
        assert_eq!(
            with(Transform {
                opacity: Some(0.25),
                ..Transform::default()
            }),
            "800103a00300cd040000803ee80400"
        );
        assert_eq!(
            with(Transform {
                scroll_visible: Some(ShowScrollBar::Both),
                ..Transform::default()
            }),
            "800103a00300cd040000803fe00400e80400"
        );
        assert_eq!(
            with(Transform {
                scroll_position: Some(ScrollPosition::Unset),
                ..Transform::default()
            }),
            "800103a00300cd040000803fda0400e80400"
        );
        // a negative whole number is ten bytes
        assert_eq!(
            with(Transform {
                z_index: Some(-1),
                ..Transform::default()
            }),
            "800103a00300cd040000803fe804ffffffffffffffffff01"
        );
        // and given as nothing, they are left to the engine
        assert_eq!(
            with(Transform {
                opacity: None,
                z_index: None,
                ..Transform::default()
            }),
            "800103a00300"
        );
    }

    #[test]
    fn an_area_is_filled_whatever_the_scale() {
        let mut transform = Transform::default();
        transform.fill(&canvas().screen_inset, &canvas());
        assert_eq!(
            layout(&transform, &canvas()),
            format!("3801800103e00101ed0100000041f00101fd01000020428002018d02000000419002019d0200008041{REST}")
        );
        let mut transform = Transform::default();
        transform.fill(&bare().screen_inset, &bare());
        assert_eq!(
            layout(&transform, &bare()),
            format!("3801800103e00101f00101800201900201{REST}")
        );
    }

    #[test]
    fn a_background() {
        let written = |background: Background| {
            let mut bytes = Vec::new();
            super::background(&background, &mut bytes);
            hex(&bytes)
        };
        assert_eq!(written(Background::default()), "18012a00");
        assert_eq!(
            written(Background {
                texture: Some(Texture::Video {
                    player: 515,
                    wrap: None,
                    filter: None
                }),
                ..Background::default()
            }),
            "12051a0308830418012a00"
        );
        assert_eq!(
            written(Background {
                color: Some(Color::WHITE),
                texture: Some(Texture::Image {
                    src: "images/b.png",
                    wrap: None,
                    filter: None
                }),
                texture_mode: TextureMode::NineSlices,
                texture_slices: Some(Slices {
                    top: 0.1,
                    bottom: 0.2,
                    left: 0.3,
                    right: 0.4
                }),
                uvs: &[],
            }),
            "0a140d0000803f150000803f1d0000803f250000803f12100a0e0a0c696d616765732f622e706e67\
             22140dcdcccc3d159a99993e1dcdcccc3e25cdcc4c3e2a00"
        );
        let some = Color::new(0.2, 0.4, 0.6, 0.8);
        assert_eq!(
            written(Background {
                color: Some(some),
                texture: Some(Texture::Avatar {
                    user_id: "0x0000000000000000000000000000000000000001",
                    wrap: Some(TextureWrap::Clamp),
                    filter: Some(TextureFilter::Trilinear),
                }),
                ..Background::default()
            }),
            "0a140dcdcc4c3e15cdcccc3e1d9a99193f25cdcc4c3f123212300a2a307830303030303030303030\
             3030303030303030303030303030303030303030303030303030303030311001180218012a00"
        );
        assert_eq!(
            written(Background {
                color: Some(some),
                uvs: &[1.0, 2.0, 3.0],
                ..Background::default()
            }),
            "0a140dcdcc4c3e15cdcccc3e1d9a99193f25cdcc4c3f18012a0c0000803f0000004000004040"
        );
    }

    #[test]
    fn a_text_and_its_font_size() {
        let written = |text: Text, env: &Env| {
            let mut bytes = Vec::new();
            super::text(&text, env, &mut bytes);
            hex(&bytes)
        };
        let label = Text {
            value: "text",
            ..Text::default()
        };
        assert_eq!(written(label, &bare()), "0a04746578743000");
        // whole points: 14 pixels at two thirds, and 3% of a canvas 800 high
        assert_eq!(
            written(
                Text {
                    font_size: Some(FontSize::Px(14.0)),
                    ..label
                },
                &canvas()
            ),
            "0a047465787428093000"
        );
        assert_eq!(
            written(
                Text {
                    font_size: Some(FontSize::Vh(3.0)),
                    ..label
                },
                &canvas()
            ),
            "0a047465787428183000"
        );
        // a size that is not a number is 0
        assert_eq!(
            written(
                Text {
                    font_size: Some(FontSize::Vw(f64::NAN)),
                    ..label
                },
                &canvas()
            ),
            "0a047465787428003000"
        );
    }

    #[test]
    fn an_input_and_a_dropdown() {
        let mut bytes = Vec::new();
        let field = Input {
            placeholder: "all of it",
            disabled: true,
            font_size: Some(FontSize::Px(9.0)),
            value: Some("v"),
            multi_line: Some(true),
            clear_on_submit: Some(true),
            ..Input::default()
        };
        super::input(&field, &canvas(), &mut bytes);
        assert_eq!(hex(&bytes), "0a09616c6c206f66206974200160066a017670017801");

        bytes.clear();
        let list = Dropdown {
            options: &["one", "two", "three"],
            selected_index: Some(-1),
            ..Dropdown::default()
        };
        super::dropdown(&list, &bare(), &mut bytes);
        assert_eq!(
            hex(&bytes),
            "1a036f6e651a0374776f1a05746872656520ffffffffffffffffff01"
        );

        // nothing chosen is the first, or none where none is allowed
        for (accept_empty, written) in [(false, "2000"), (true, "080120ffffffffffffffffff01")] {
            bytes.clear();
            let selected_index = Some(Dropdown::nothing_chosen(accept_empty));
            super::dropdown(
                &Dropdown {
                    accept_empty,
                    selected_index,
                    ..Dropdown::default()
                },
                &bare(),
                &mut bytes,
            );
            assert_eq!(hex(&bytes), written);
        }
        bytes.clear();
        super::dropdown(&Dropdown::default(), &bare(), &mut bytes);
        assert_eq!(hex(&bytes), "");
    }

    #[test]
    fn a_button_has_a_height_and_its_variants_colours() {
        let (transform, text, background) = Button::default().start();
        assert_eq!(transform.height, Some(Length::Px(36.0)));
        assert_eq!(text.color, Some(Color::WHITE));
        assert_eq!(background.color, Some(Color::new(0.98, 0.17, 0.33, 1.0)));

        // a disabled button's colours are at half their opacity, whoever chose them
        let button = Button {
            variant: Variant::Secondary,
            disabled: true,
        };
        let (_, mut text, _) = button.start();
        let given = Color::new(0.3, 0.3, 0.3, 0.6);
        let mut background = Some(Background {
            color: Some(given),
            ..Background::default()
        });
        button.dim(&mut text, &mut background);
        assert_eq!(text.color, Some(Color::new(0.98, 0.17, 0.33, 0.5)));
        assert_eq!(background.unwrap().color, Some(Color { a: 0.3, ..given }));

        // and a colour given as nothing stays nothing
        let mut text = Text {
            color: None,
            ..text
        };
        let mut background = Some(Background {
            color: None,
            ..Background::default()
        });
        button.dim(&mut text, &mut background);
        assert_eq!((text.color, background.unwrap().color), (None, None));
    }

    #[test]
    fn a_long_message_inside_another_has_a_longer_length() {
        let src = "x".repeat(200);
        let mut bytes = Vec::new();
        let texture = Some(Texture::Image {
            src: &src,
            wrap: None,
            filter: None,
        });
        super::background(
            &Background {
                texture,
                ..Background::default()
            },
            &mut bytes,
        );
        // the union is 206 bytes, the texture in it 203, its source 200
        assert_eq!(hex(&bytes[..9]), "12ce010acb010ac801");
        assert_eq!(bytes.len(), 9 + 200 + 4);
    }
}
