//! Positions and rotations are in the stage's own frame: the origin one metre above the avatar's
//! feet, +x to the camera's right, +y up, +z towards the camera.
//!
//! [`PRESETS`] lists every look. Which of them a session offers, and which comes first (the
//! default), is [`offered`]: the `alfa-lobby-backgrounds` feature flag names them by display name.

use bevy::{math::EulerRot, prelude::*};
use common::feature_flags::{FeatureFlags, FlagVariant};

/// `position.y` is measured from the floor surface.
pub struct StageProp {
    /// None for a prop that is only lights or fires.
    pub model: Option<&'static str>,
    pub position: Vec3,
    /// Degrees, applied about z, then x, then y.
    pub rotation: Vec3,
    pub scale: Vec3,
    pub lights: &'static [PropLight],
    pub fires: &'static [PropFire],
}

/// A point light in its prop's frame. It casts no shadows.
pub struct PropLight {
    pub position: Vec3,
    pub color: Color,
    /// The source's intensity; with `flicker` the keys replace it.
    pub intensity: f32,
    /// Metres.
    pub range: f32,
    /// (seconds, intensity) keys of a loop, eased between keys; the last key's time is the
    /// loop's length.
    pub flicker: Option<&'static [(f32, f32)]>,
}

pub struct PropFire {
    /// In its prop's frame.
    pub position: Vec3,
    pub emitter: &'static FireEmitter,
}

/// Glowing particles that rise from a box. Sizes, speeds and the box are in the prop's units, so
/// they grow with its scale.
pub struct FireEmitter {
    /// Particles a second.
    pub rate: f32,
    /// Seconds (min, max).
    pub lifetime: (f32, f32),
    /// Metres a second upwards at birth (min, max).
    pub speed: (f32, f32),
    /// Metres across at birth (min, max).
    pub size: (f32, f32),
    /// Width, height and depth of the box particles are born in.
    pub spawn: Vec3,
    /// Metres a second squared upwards.
    pub lift: f32,
    /// The turbulence: metres a second at most, cells a metre, and how fast it scrolls.
    pub noise: (f32, f32, f32),
    /// Size over the particle's life: (life 0..1, factor, slope) keys.
    pub size_curve: [(f32, f32, f32); 3],
    /// Colour over life: (life, r, g, b) keys, sRGB.
    pub colors: [(f32, f32, f32, f32); 3],
    /// Opacity over life: (life, alpha) keys.
    pub alphas: [(f32, f32); 4],
}

/// Snow that falls over the backdrop where its mask is white.
pub struct Snow {
    /// The backdrop's size; red is where snow shows.
    pub mask: &'static str,
    /// A tile of flakes on black: red is each flake's centre, green the glow around it.
    pub texture: &'static str,
    /// The flake centres; alpha is their strength.
    pub color: Color,
    /// The glow around each flake; alpha is its strength.
    pub glow: Color,
    /// Backdrop heights a second.
    pub speed: f32,
    /// How many times the tile repeats along the backdrop's height.
    pub tiling: f32,
    /// Sideways drift, in backdrop heights a second; positive blows to the right.
    pub wind: f32,
}

pub struct StagePreset {
    pub id: &'static str,
    /// The name the feature flag and the settings page call it by.
    pub name: &'static str,
    pub backdrop: &'static str,
    /// Screen height, from the bottom, where the floor has fully dissolved into the backdrop.
    pub blend_screen_height: f32,
    /// Metres of floor, towards the camera from the blend line, the dissolve takes.
    pub blend_depth: f32,
    /// 0 dissolves smoothly over the whole depth, 1 cuts hard at its middle.
    pub blend_hardness: f32,
    /// Share of the backdrop's height kept below the blend line.
    pub image_below_blend: f32,
    pub floor_color: Color,
    pub spot_color: Color,
    pub mist: Option<Color>,
    pub dust: Option<Color>,
    /// Degrees, applied about z, then x, then y, from a light shining along -z.
    pub light_rotation: Vec3,
    pub light_color: Color,
    pub light_intensity: f32,
    pub vignette: Vignette,
    pub snow: Option<Snow>,
    /// The share of the view's ambient light the props take, 0..1. The avatar takes all of it.
    pub prop_ambient: f32,
    /// Whether the props are placed again for a frame wider than the look is composed for
    /// (`seat`), so they keep their places over the backdrop's picture.
    pub seat_props: bool,
    pub props: &'static [StageProp],
}

#[derive(Clone, Copy)]
pub struct Vignette {
    /// How dark the frame's rim gets; 0 turns the vignette off.
    pub intensity: f32,
    /// How far in from the corners the darkening reaches, 1 being all the way to the centre.
    pub smoothness: f32,
    pub color: Color,
    /// The protected oval's centre, in screen units from the top left.
    pub mask_center: Vec2,
    /// Half width, reach below the centre and reach above it, in screen units.
    pub mask_radii: Vec3,
    pub mask_softness: f32,
}

const VIGNETTE: Vignette = Vignette {
    intensity: 1.0,
    smoothness: 1.0,
    color: Color::srgba(0.0, 0.0, 0.0, 1.0),
    mask_center: Vec2::new(0.5, 0.16),
    mask_radii: Vec3::new(0.27, 0.65, 0.3),
    mask_softness: 0.43,
};

// The source rig is left-handed with the camera on +z; seen through the camera, its +x is this
// frame's -x. Each position is given in the source's terms and mirrored by `prop`.
const fn prop(
    model: &'static str,
    x: f32,
    y: f32,
    z: f32,
    rotation: Vec3,
    scale: f32,
) -> StageProp {
    StageProp {
        model: Some(model),
        position: at(x, y, z),
        rotation,
        scale: Vec3::splat(scale),
        lights: &[],
        fires: &[],
    }
}

/// A point given in the source's terms, in this frame.
const fn at(x: f32, y: f32, z: f32) -> Vec3 {
    Vec3::new(-x, y, z)
}

const fn euler(x: f32, y: f32, z: f32) -> Vec3 {
    Vec3::new(x, y, z)
}

// The hearth's glow, flames and sparks, and a candle's flame. Each is born in a thin box (the
// candle's at a point) and rises.
const FIRE_GLOW: FireEmitter = FireEmitter {
    rate: 12.0,
    lifetime: (0.5, 0.8),
    speed: (0.02, 0.06),
    size: (0.55, 0.75),
    spawn: Vec3::new(0.3, 0.02, 0.08),
    lift: 0.0,
    noise: (0.0, 0.0, 0.0),
    size_curve: [(0.0, 0.8, 0.4), (0.5, 1.0, 0.1), (1.0, 0.9, -0.2)],
    colors: [
        (0.0, 1.0, 0.6, 0.18),
        (1.0, 1.0, 0.35, 0.05),
        (1.0, 1.0, 0.35, 0.05),
    ],
    alphas: [(0.0, 0.0), (0.3, 0.55), (1.0, 0.0), (1.0, 0.0)],
};

const FIRE_FLAMES: FireEmitter = FireEmitter {
    rate: 130.0,
    lifetime: (0.6, 1.05),
    speed: (0.3, 0.55),
    size: (0.2, 0.36),
    spawn: Vec3::new(0.42, 0.02, 0.14),
    lift: 0.4905,
    noise: (0.12, 2.5, 0.6),
    size_curve: [(0.0, 0.6, 1.6), (0.25, 1.0, -0.45), (1.0, 0.15, -1.13333)],
    colors: [
        (0.0, 1.0, 0.92, 0.6),
        (0.35, 1.0, 0.55, 0.12),
        (1.0, 0.55, 0.08, 0.02),
    ],
    alphas: [(0.0, 0.0), (0.08, 1.0), (0.55, 0.8), (1.0, 0.0)],
};

const FIRE_SPARKS: FireEmitter = FireEmitter {
    rate: 18.0,
    lifetime: (0.9, 1.6),
    speed: (0.35, 0.8),
    size: (0.015, 0.03),
    spawn: Vec3::new(0.34, 0.02, 0.1),
    lift: 0.0,
    noise: (0.25, 1.5, 0.6),
    size_curve: [(0.0, 1.0, -0.7), (1.0, 0.3, -0.7), (1.0, 0.3, -0.7)],
    colors: [
        (0.0, 1.0, 0.85, 0.45),
        (1.0, 1.0, 0.35, 0.05),
        (1.0, 1.0, 0.35, 0.05),
    ],
    alphas: [(0.0, 1.0), (0.7, 0.8), (1.0, 0.0), (1.0, 0.0)],
};

const CANDLE_FLAME: FireEmitter = FireEmitter {
    rate: 22.0,
    lifetime: (0.18, 0.3),
    speed: (0.04, 0.08),
    size: (0.028, 0.04),
    spawn: Vec3::ZERO,
    lift: 0.0,
    noise: (0.0, 0.0, 0.0),
    size_curve: [(0.0, 0.8, 0.666667), (0.3, 1.0, -0.6), (1.0, 0.2, -1.14286)],
    colors: [
        (0.0, 1.0, 0.95, 0.7),
        (0.5, 1.0, 0.65, 0.2),
        (1.0, 1.0, 0.4, 0.05),
    ],
    alphas: [(0.0, 0.2), (0.25, 1.0), (1.0, 0.0), (1.0, 0.0)],
};

const fn candle(x: f32, y: f32, z: f32) -> PropFire {
    PropFire {
        position: at(x, y, z),
        emitter: &CANDLE_FLAME,
    }
}

// Three seconds each, looping.
const FIRE_FLICKER: &[(f32, f32)] = &[
    (0.0, 2.382),
    (0.1332, 2.648),
    (0.2388, 3.25),
    (0.313, 2.207),
    (0.4171, 3.284),
    (0.5223, 3.276),
    (0.6715, 3.442),
    (0.7397, 3.073),
    (0.8393, 2.608),
    (0.9078, 2.612),
    (1.0175, 2.667),
    (1.1027, 2.948),
    (1.1706, 3.5),
    (1.2931, 2.436),
    (1.4348, 2.5),
    (1.5643, 3.37),
    (1.6674, 3.516),
    (1.7601, 3.15),
    (1.9006, 3.008),
    (1.9696, 2.574),
    (2.0721, 2.518),
    (2.2, 3.236),
    (2.3046, 3.014),
    (2.4164, 2.847),
    (2.485, 2.276),
    (2.6376, 3.127),
    (2.7186, 3.004),
    (2.8524, 3.067),
    (2.9388, 3.024),
    (3.0, 2.382),
];

const CANDLES_LEFT_FLICKER: &[(f32, f32)] = &[
    (0.0, 0.734),
    (0.0581, 0.484),
    (0.1651, 0.637),
    (0.2627, 0.627),
    (0.3281, 0.584),
    (0.4341, 0.745),
    (0.5273, 0.588),
    (0.5839, 0.489),
    (0.6608, 0.566),
    (0.7527, 0.613),
    (0.8084, 0.566),
    (0.8992, 0.73),
    (0.9662, 0.708),
    (1.0731, 0.71),
    (1.184, 0.556),
    (1.3072, 0.508),
    (1.4127, 0.591),
    (1.502, 0.702),
    (1.6159, 0.558),
    (1.7347, 0.59),
    (1.8549, 0.653),
    (1.9249, 0.554),
    (1.9909, 0.687),
    (2.1105, 0.544),
    (2.2153, 0.601),
    (2.3162, 0.619),
    (2.3852, 0.603),
    (2.4841, 0.482),
    (2.5903, 0.683),
    (2.698, 0.486),
    (2.7716, 0.522),
    (2.8333, 0.606),
    (2.9049, 0.517),
    (2.9893, 0.64),
    (3.0, 0.734),
];

const CANDLES_RIGHT_FLICKER: &[(f32, f32)] = &[
    (0.0, 0.536),
    (0.0806, 0.627),
    (0.1394, 0.463),
    (0.212, 0.52),
    (0.2999, 0.68),
    (0.3999, 0.51),
    (0.5164, 0.606),
    (0.6187, 0.482),
    (0.7153, 0.563),
    (0.8316, 0.593),
    (0.9489, 0.662),
    (1.0313, 0.67),
    (1.1527, 0.673),
    (1.2165, 0.516),
    (1.3019, 0.627),
    (1.3924, 0.575),
    (1.4885, 0.624),
    (1.5916, 0.721),
    (1.717, 0.634),
    (1.833, 0.734),
    (1.9279, 0.644),
    (2.0418, 0.616),
    (2.1004, 0.706),
    (2.1607, 0.669),
    (2.2256, 0.544),
    (2.3424, 0.484),
    (2.3997, 0.648),
    (2.5171, 0.716),
    (2.643, 0.564),
    (2.7402, 0.505),
    (2.8235, 0.622),
    (2.8806, 0.68),
    (3.0, 0.536),
];

const CANDLE_LIGHT: Color = Color::srgba(1.0, 0.72, 0.38, 1.0);

/// In the order the settings page lists them. The first is the default when the feature flag
/// names none.
pub const PRESETS: &[StagePreset] = &[
    StagePreset {
        id: "game-world",
        name: "Game World",
        backdrop: "embedded://lobby_stage/game_world_backdrop.jpg",
        blend_screen_height: 0.445,
        blend_depth: 4.85,
        blend_hardness: 0.342,
        image_below_blend: 0.461,
        floor_color: Color::srgba(1.0, 0.2787464, 0.16509432, 1.0),
        spot_color: Color::srgba(0.48568767, 0.22329085, 0.18171112, 1.0),
        mist: Some(Color::srgba(0.6037736, 0.3223843, 0.27625492, 0.7882353)),
        dust: Some(Color::srgba(1.0, 0.96, 0.9, 0.55)),
        light_rotation: euler(45.0, 120.0, 0.0),
        light_color: Color::srgba(0.8915094, 0.9544319, 1.0, 1.0),
        light_intensity: 2.0,
        vignette: VIGNETTE,
        snow: None,
        prop_ambient: 1.0,
        seat_props: false,
        props: &[
            prop("rock01", 2.6, -0.02, -1.53, euler(0.0, 223.59, 0.0), 0.4),
            prop("rock02", -1.96, -0.1, -1.48, euler(-65.16, 566.5, 0.0), 0.6),
            prop("rock03", -1.46, 0.0, -0.84, euler(-65.16, 487.9, 0.0), 0.2),
            prop("rock03", 2.06, 0.0, -1.19, euler(116.2, 631.8, 0.0), 0.2),
            prop("rock03", 0.65, -0.03, -1.46, euler(81.8, 734.3, 0.0), 0.3),
        ],
    },
    StagePreset {
        id: "halloween-2026",
        name: "Halloween 2026",
        backdrop: "embedded://lobby_stage/halloween_backdrop.jpg",
        blend_screen_height: 0.445,
        blend_depth: 4.85,
        blend_hardness: 0.342,
        image_below_blend: 0.598,
        floor_color: Color::srgba(0.23166609, 0.29725108, 0.3584906, 1.0),
        spot_color: Color::srgba(0.5943396, 0.35593525, 0.31679422, 1.0),
        mist: Some(Color::srgba(0.33664113, 0.42959112, 0.8018868, 0.7882353)),
        dust: Some(Color::srgba(0.8867924, 0.8867924, 0.8867924, 0.55)),
        light_rotation: euler(45.0, 120.0, 0.0),
        light_color: Color::srgba(0.8915094, 0.9544319, 1.0, 1.0),
        light_intensity: 2.0,
        vignette: VIGNETTE,
        snow: None,
        prop_ambient: 1.0,
        seat_props: false,
        props: &[
            prop("candle03", -1.63, 0.0, -1.1, euler(0.0, 1.11, 0.0), 0.6),
            prop("pumpkin4", -0.82, 0.0, -1.31, euler(0.0, 5.01, 0.0), 0.4),
            prop("pumpkin3", -1.19, 0.0, -0.69, euler(-5.6, 15.2, 0.0), 0.3),
            prop("candle03", 1.68, 0.0, -1.15, euler(0.0, 301.0, 0.0), 0.5),
            prop("candle04", 1.19, 0.0, -0.74, euler(0.0, 0.0, 0.0), 0.3),
            prop("pumpkin1", 0.93, 0.0, -0.96, euler(0.0, 0.16, 0.0), 0.3),
            prop("pumpkin2", 1.33, 0.0, -1.32, euler(0.0, -11.35, 0.0), 0.4),
        ],
    },
    StagePreset {
        id: "holidays-2026",
        name: "Holidays 2026",
        backdrop: "embedded://lobby_stage/holidays_backdrop.jpg",
        blend_screen_height: 0.341,
        blend_depth: 4.85,
        blend_hardness: 0.3,
        image_below_blend: 0.588,
        floor_color: Color::srgba(0.8867924, 0.37057978, 0.2216981, 1.0),
        spot_color: Color::srgba(0.35, 0.18, 0.08, 1.0),
        mist: None,
        dust: Some(Color::srgba(1.0, 0.79, 0.42, 0.45)),
        light_rotation: euler(35.0, 120.0, 0.0),
        light_color: Color::srgba(1.0, 0.78, 0.52, 1.0),
        light_intensity: 2.0,
        vignette: Vignette {
            intensity: 0.8,
            color: Color::srgba(0.227, 0.024, 0.047, 1.0),
            ..VIGNETTE
        },
        snow: Some(Snow {
            mask: "embedded://lobby_stage/holidays_window_mask.png",
            texture: "embedded://lobby_stage/snow.png",
            color: Color::srgba(1.0, 1.0, 1.0, 0.95),
            glow: Color::srgba(0.55, 0.75, 1.0, 0.6),
            speed: 0.02,
            tiling: 1.5,
            wind: 0.012,
        }),
        // under all of the view's flat ambient the tree's shaded boughs and the fireplace's
        // bricks lose their depth and colour
        prop_ambient: 0.3,
        seat_props: true,
        props: &[
            StageProp {
                scale: Vec3::new(1.3, 1.06, 1.5),
                ..prop("xmas_tree", -2.06, 0.0, -2.63, euler(0.0, 25.98, 0.0), 1.0)
            },
            prop("gift_pile_a", 1.62, 0.0, -0.55, euler(0.0, -20.0, 0.0), 1.0),
            prop("gift_pile_b", -1.62, 0.0, -0.5, euler(0.0, 25.0, 0.0), 1.0),
            prop("gift_pile_c", 1.05, 0.0, -1.2, euler(0.0, 10.0, 0.0), 1.0),
            prop(
                "ornament_red",
                -1.34,
                -0.21,
                -1.25,
                euler(0.0, 30.0, 0.0),
                1.0,
            ),
            prop(
                "ornament_green",
                -1.2,
                -0.18,
                -1.0,
                euler(0.0, -15.0, 0.0),
                0.8,
            ),
            prop(
                "ornament_yellow",
                1.18,
                -0.02,
                -0.17,
                euler(0.0, 50.0, 0.0),
                0.9,
            ),
            prop("bells", 0.7, 0.0, -1.35, euler(0.0, -25.0, 0.0), 0.7),
            StageProp {
                lights: &[
                    PropLight {
                        position: at(0.0, 0.5, 0.45),
                        color: Color::srgba(1.0, 0.55, 0.2, 1.0),
                        intensity: 3.0,
                        range: 5.5,
                        flicker: Some(FIRE_FLICKER),
                    },
                    PropLight {
                        position: at(0.745, 1.52, 0.3),
                        color: CANDLE_LIGHT,
                        intensity: 0.6,
                        range: 1.6,
                        flicker: Some(CANDLES_LEFT_FLICKER),
                    },
                    PropLight {
                        position: at(-0.745, 1.5, 0.3),
                        color: CANDLE_LIGHT,
                        intensity: 0.6,
                        range: 1.6,
                        flicker: Some(CANDLES_RIGHT_FLICKER),
                    },
                ],
                fires: &[
                    PropFire {
                        position: at(0.0, 0.33, 0.1),
                        emitter: &FIRE_GLOW,
                    },
                    PropFire {
                        position: at(0.0, 0.26, 0.09),
                        emitter: &FIRE_FLAMES,
                    },
                    PropFire {
                        position: at(0.0, 0.32, 0.09),
                        emitter: &FIRE_SPARKS,
                    },
                    candle(0.698, 1.455, 0.271),
                    candle(0.774, 1.43, 0.298),
                    candle(0.761, 1.404, 0.218),
                    candle(-0.743, 1.44, 0.216),
                    candle(-0.78, 1.42, 0.277),
                    candle(-0.709, 1.4, 0.281),
                ],
                ..prop("fireplace", 2.66, 0.0, -2.55, euler(0.0, -56.9, 0.0), 1.1)
            },
            // the painted lamp's light
            StageProp {
                model: None,
                lights: &[PropLight {
                    position: Vec3::ZERO,
                    color: Color::srgba(1.0, 0.78, 0.5, 1.0),
                    intensity: 2.0,
                    range: 24.39,
                    flicker: None,
                }],
                ..prop("", -2.81, 1.09, -1.92, euler(0.0, 0.0, 0.0), 1.0)
            },
        ],
    },
];

/// The preset with this id, or the first one.
pub fn preset(id: &str) -> &'static StagePreset {
    PRESETS.iter().find(|p| p.id == id).unwrap_or(&PRESETS[0])
}

pub const AVAILABILITY_FLAG: &str = "alfa-lobby-backgrounds";
const AVAILABILITY_VARIANT: &str = "config";

/// The flag's payload: `{"default":"Game World","available":["Game World","Halloween 2026"]}`,
/// both optional, looks by display name.
#[derive(Debug, Default, PartialEq)]
pub struct Availability {
    pub default: Option<String>,
    pub available: Option<Vec<String>>,
}

/// The flag's payload, or None when the flag carries none: its variant is not `config`, the
/// payload is not JSON, is empty, or does not parse. Neither the flag being on nor the variant
/// being enabled is asked for; the variant's name decides.
pub fn availability(flags: &FeatureFlags) -> Option<Availability> {
    variant_availability(flags.variant(AVAILABILITY_FLAG).as_ref())
}

fn variant_availability(variant: Option<&FlagVariant>) -> Option<Availability> {
    let variant = variant.filter(|v| v.name == AVAILABILITY_VARIANT)?;
    let payload = variant.payload.as_ref()?;
    if !payload.kind.eq_ignore_ascii_case("json") || payload.value.is_empty() {
        return None;
    }
    let parsed = parse_availability(&payload.value);
    if parsed.is_err() {
        warn!("lobby backgrounds: the feature flag's payload is not the expected JSON");
    }
    parsed.ok().flatten()
}

/// `Ok(None)` for a JSON `null`. A key is found by its exact name, else whatever its case; a
/// number or boolean where a name belongs is read as its text.
fn parse_availability(raw: &str) -> Result<Option<Availability>, ()> {
    let json: serde_json::Value = serde_json::from_str(raw).map_err(|_| ())?;
    if json.is_null() {
        return Ok(None);
    }
    let object = json.as_object().ok_or(())?;
    let field = |name: &str| {
        object.get(name).or_else(|| {
            object
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value)
        })
    };
    let text = |value: &serde_json::Value| match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(text) => Ok(Some(text.clone())),
        serde_json::Value::Number(_) | serde_json::Value::Bool(_) => Ok(Some(value.to_string())),
        _ => Err(()),
    };
    let default = field("default").map(text).transpose()?.flatten();
    let available = match field("available") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Array(names)) => {
            let mut kept = Vec::with_capacity(names.len());
            for name in names {
                // a null names no look
                kept.push(text(name)?.unwrap_or_default());
            }
            Some(kept)
        }
        Some(_) => return Err(()),
    };
    Ok(Some(Availability { default, available }))
}

/// The looks a session offers, the default one first.
pub fn offered(config: Option<&Availability>) -> Vec<&'static StagePreset> {
    let names: Vec<&str> = PRESETS.iter().map(|p| p.name).collect();
    resolve(&names, config)
        .into_iter()
        .filter_map(|name| PRESETS.iter().find(|p| p.name == name))
        .collect()
}

/// `names` narrowed to the available ones, in their own order, with the default moved to the
/// front. Names match exactly, case and spaces included.
fn resolve<'a>(names: &[&'a str], config: Option<&Availability>) -> Vec<&'a str> {
    let available = filter(names, config.and_then(|c| c.available.as_deref()));
    let Some(default) = config
        .and_then(|c| c.default.as_deref())
        .filter(|name| !name.is_empty())
    else {
        return available;
    };
    let Some(index) = available.iter().position(|name| *name == default) else {
        warn!(
            "Default lobby background \"{default}\" is not available, using \"{}\"",
            available.first().copied().unwrap_or_default()
        );
        return available;
    };
    let mut ordered = available;
    let first = ordered.remove(index);
    ordered.insert(0, first);
    ordered
}

fn filter<'a>(names: &[&'a str], available: Option<&[String]>) -> Vec<&'a str> {
    let Some(available) = available.filter(|a| !a.is_empty()) else {
        return names.to_vec();
    };
    let kept: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| available.iter().any(|a| a == name))
        .collect();
    for name in available {
        if !names.contains(&name.as_str()) {
            warn!(
                "Lobby background \"{name}\" from the feature flag is not configured, skipping it"
            );
        }
    }
    if kept.is_empty() {
        // never leave the lobby without a backdrop
        warn!("None of the lobby backgrounds from the feature flag are configured, offering all of them");
        return names.to_vec();
    }
    kept
}

/// A flicker's intensity at `seconds`: eased from each key to the next, as a curve whose keys
/// have flat tangents, and looping after the last key.
pub fn flicker(keys: &[(f32, f32)], seconds: f32) -> f32 {
    let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
        return 0.0;
    };
    if last.0 <= first.0 {
        return first.1;
    }
    let t = first.0 + (seconds - first.0).rem_euclid(last.0 - first.0);
    let next = keys
        .iter()
        .position(|key| key.0 > t)
        .unwrap_or(keys.len() - 1);
    let (from, to) = (keys[next.saturating_sub(1)], keys[next]);
    if to.0 <= from.0 {
        return to.1;
    }
    let s = ((t - from.0) / (to.0 - from.0)).clamp(0.0, 1.0);
    from.1 + (to.1 - from.1) * (s * s * (3.0 - 2.0 * s))
}

/// A rotation given as the source's left-handed euler angles (z, then x, then y), seen in this
/// frame: the source's x axis points the other way, so the rotation is mirrored across x.
pub fn mirrored_rotation(degrees: Vec3) -> Quat {
    let q = Quat::from_euler(
        EulerRot::YXZ,
        degrees.y.to_radians(),
        degrees.x.to_radians(),
        degrees.z.to_radians(),
    );
    Quat::from_xyzw(q.x, -q.y, -q.z, q.w)
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::feature_flags::FlagPayload;

    const NAMES: &[&str] = &["Default", "Arena", "Night"];

    fn config(default: Option<&str>, available: Option<&[&str]>) -> Availability {
        Availability {
            default: default.map(str::to_owned),
            available: available.map(|names| names.iter().map(|n| (*n).to_owned()).collect()),
        }
    }

    fn variant(name: &str, kind: &str, value: &str, enabled: bool) -> FlagVariant {
        FlagVariant {
            name: name.to_owned(),
            enabled,
            payload: Some(FlagPayload {
                kind: kind.to_owned(),
                value: value.to_owned(),
            }),
        }
    }

    #[test]
    fn unknown_preset_falls_back_to_the_first() {
        assert_eq!(preset("nope").id, "game-world");
        assert_eq!(preset("halloween-2026").id, "halloween-2026");
    }

    #[test]
    fn presets_have_distinct_ids_and_names() {
        for (i, a) in PRESETS.iter().enumerate() {
            for b in &PRESETS[i + 1..] {
                assert_ne!(a.id, b.id);
                assert_ne!(a.name, b.name);
            }
        }
    }

    #[test]
    fn every_look_is_offered_in_order_without_a_config() {
        assert_eq!(resolve(NAMES, None), NAMES);
        let ids: Vec<&str> = offered(None).iter().map(|p| p.id).collect();
        assert_eq!(ids, ["game-world", "halloween-2026", "holidays-2026"]);
    }

    #[test]
    fn only_available_looks_are_kept_in_their_own_order() {
        let c = config(None, Some(&["Night", "Default"]));
        assert_eq!(resolve(NAMES, Some(&c)), ["Default", "Night"]);
    }

    #[test]
    fn available_names_that_are_not_looks_are_skipped() {
        let c = config(None, Some(&["Arena", "Unknown"]));
        assert_eq!(resolve(NAMES, Some(&c)), ["Arena"]);
    }

    #[test]
    fn every_look_is_offered_when_no_available_name_is_a_look() {
        let c = config(None, Some(&["Unknown"]));
        assert_eq!(resolve(NAMES, Some(&c)), NAMES);
    }

    #[test]
    fn every_look_is_offered_when_available_is_empty() {
        let c = config(None, Some(&[]));
        assert_eq!(resolve(NAMES, Some(&c)), NAMES);
    }

    #[test]
    fn the_default_moves_first_and_the_rest_keep_their_order() {
        let c = config(Some("Night"), None);
        assert_eq!(resolve(NAMES, Some(&c)), ["Night", "Default", "Arena"]);
    }

    #[test]
    fn the_default_moves_first_among_the_available_looks() {
        let c = config(Some("Night"), Some(&["Arena", "Night"]));
        assert_eq!(resolve(NAMES, Some(&c)), ["Night", "Arena"]);
    }

    #[test]
    fn the_order_is_kept_when_the_default_is_not_available() {
        let c = config(Some("Default"), Some(&["Arena", "Night"]));
        assert_eq!(resolve(NAMES, Some(&c)), ["Arena", "Night"]);
    }

    #[test]
    fn names_match_exactly() {
        let c = config(Some("night"), Some(&["Arena ", "Night"]));
        assert_eq!(resolve(NAMES, Some(&c)), ["Night"]);
        let c = config(Some(""), Some(&["Arena", "Night"]));
        assert_eq!(resolve(NAMES, Some(&c)), ["Arena", "Night"]);
    }

    #[test]
    fn the_served_payload_offers_holidays_first_and_hides_halloween() {
        let served = variant(
            "config",
            "json",
            r#"{"default": "Holidays 2026", "available": ["Holidays 2026", "Game World"]}"#,
            true,
        );
        let c = variant_availability(Some(&served)).unwrap();
        let ids: Vec<&str> = offered(Some(&c)).iter().map(|p| p.id).collect();
        assert_eq!(ids, ["holidays-2026", "game-world"]);
    }

    #[test]
    fn the_variant_name_and_payload_type_decide_whether_there_is_a_config() {
        let json = r#"{"default":"Night"}"#;
        assert!(variant_availability(None).is_none());
        assert!(variant_availability(Some(&variant("disabled", "json", json, false))).is_none());
        assert!(variant_availability(Some(&variant("Config", "json", json, true))).is_none());
        assert!(variant_availability(Some(&variant("config", "string", json, true))).is_none());
        assert!(variant_availability(Some(&variant("config", "json", "", true))).is_none());
        assert!(variant_availability(Some(&variant("config", "JSON", json, true))).is_some());
        // the variant being enabled is not asked for
        assert!(variant_availability(Some(&variant("config", "json", json, false))).is_some());
        let bare = FlagVariant {
            name: "config".to_owned(),
            enabled: true,
            payload: None,
        };
        assert!(variant_availability(Some(&bare)).is_none());
    }

    #[test]
    fn a_payload_that_does_not_parse_is_no_config() {
        for raw in [
            "{",
            "null",
            "[]",
            "\"Night\"",
            r#"{"available":"Night"}"#,
            r#"{"available":[["Night"]]}"#,
            r#"{"default":{"name":"Night"}}"#,
        ] {
            let v = variant("config", "json", raw, true);
            assert!(variant_availability(Some(&v)).is_none(), "{raw}");
        }
    }

    #[test]
    fn payload_keys_are_found_whatever_their_case() {
        let parsed = parse_availability(r#"{"Default":"Night","AVAILABLE":["Arena",null,7]}"#);
        assert_eq!(
            parsed,
            Ok(Some(config(Some("Night"), Some(&["Arena", "", "7"]))))
        );
        assert_eq!(parse_availability("{}"), Ok(Some(Availability::default())));
        let nulls = parse_availability(r#"{"default":null,"available":null}"#);
        assert_eq!(nulls, Ok(Some(Availability::default())));
    }

    #[test]
    fn flicker_eases_between_keys_and_loops() {
        let keys = [(0.0, 1.0), (1.0, 3.0), (2.0, 1.0)];
        assert_eq!(flicker(&keys, 0.0), 1.0);
        assert_eq!(flicker(&keys, 1.0), 3.0);
        assert!((flicker(&keys, 0.5) - 2.0).abs() < 1e-6);
        assert!((flicker(&keys, 0.25) - 1.3125).abs() < 1e-6);
        assert!((flicker(&keys, 2.5) - flicker(&keys, 0.5)).abs() < 1e-5);
        assert_eq!(flicker(&[], 1.0), 0.0);
        assert_eq!(flicker(&[(0.0, 2.0)], 1.0), 2.0);
        for keys in [FIRE_FLICKER, CANDLES_LEFT_FLICKER, CANDLES_RIGHT_FLICKER] {
            assert_eq!(keys.first().unwrap().1, keys.last().unwrap().1);
            assert!(keys.windows(2).all(|w| w[0].0 < w[1].0));
        }
    }

    #[test]
    fn mirrored_rotation_turns_yaw_the_other_way() {
        let q = mirrored_rotation(Vec3::new(0.0, 90.0, 0.0));
        // a source yaw of +90 turns +z towards the source's +x, which is this frame's -x
        let forward = q * Vec3::Z;
        assert!((forward - Vec3::NEG_X).length() < 1e-5, "{forward}");
    }

    #[test]
    fn mirrored_rotation_keeps_pitch() {
        let q = mirrored_rotation(Vec3::new(45.0, 0.0, 0.0));
        let forward = q * Vec3::Z;
        // a positive pitch about x tips +z downwards in a left-handed frame
        assert!(forward.y < 0.0 && forward.z > 0.0, "{forward}");
    }
}
