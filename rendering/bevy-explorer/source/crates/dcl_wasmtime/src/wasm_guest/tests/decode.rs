//! The object a scene reads when an engine has sent a value as bytes, from the guest against
//! from V8. The scenes are the `decode-*` cases of `scene-runtime/scenes/ui-compare`; the engine's half
//! of each is here: a table of byte strings for Transform, for TweenState, for Material and for
//! EngineInfo.
//!
//! In V8 the SDK's own decoder makes every value's object: the generated `decode` of a protobuf
//! message, and the Transform schema's `deserialize`. In the guest the native core makes the
//! object itself for a component it is sure of and for bytes it is sure of, and has the SDK's
//! decoder make it otherwise (`js-guest/src/decode.rs`). The cases log each object as
//! `ui-compare/src/describe.ts` writes one, which is everything a scene could tell two objects
//! apart by, so these hold the core's objects to the SDK's.
//!
//! The core deals with a message itself only from the second for an entity onward, so every
//! entity is sent a first value at 2 and the value under test at 3. And every value is sent
//! to thirteen entities, one for each way a scene has of reaching a stored value, so that
//! each way is the first to read it somewhere (`cases/decode.ts` has the groups).

use super::*;
use dcl_component::{SceneComponentId, SceneEntityId};

fn bundle() -> String {
    std::fs::read_to_string(format!("{GUESTS}/scenes/ui-compare/bin/index.js"))
        .expect("build scene-runtime/scenes/ui-compare first")
}

/// Who is to make the object for a value's bytes when the core deals with the message: the
/// core itself, or the SDK's decoder, which the core calls for anything it is not sure it
/// reads exactly as that decoder does.
#[derive(Clone, Copy, PartialEq, Debug)]
enum By {
    Core,
    Sdk,
}
use By::{Core, Sdk};

type Table = Vec<(By, Vec<u8>)>;

/// The groups of entities a case has, each sent every value of the table, and which of them
/// is the one the engine sends a second value before the scene has read the first.
const GROUPS: usize = 13;
const NEVER: usize = 10;

// ---- bytes, written by hand: a table is of encodings an encoder would not write ----

fn varint(mut value: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    while value >= 0x80 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
    bytes
}

const VARINT: u32 = 0;
const FIXED64: u32 = 1;
const DELIMITED: u32 = 2;
const GROUP: u32 = 3;
const END_GROUP: u32 = 4;
const FIXED32: u32 = 5;

fn key(field: u32, wire: u32) -> Vec<u8> {
    varint(u64::from(field << 3 | wire))
}

fn int(field: u32, value: u64) -> Vec<u8> {
    [key(field, VARINT), varint(value)].concat()
}

fn float(field: u32, value: f32) -> Vec<u8> {
    [key(field, FIXED32), value.to_le_bytes().to_vec()].concat()
}

fn fixed64(field: u32, value: u64) -> Vec<u8> {
    [key(field, FIXED64), value.to_le_bytes().to_vec()].concat()
}

fn sub(field: u32, body: &[u8]) -> Vec<u8> {
    [
        key(field, DELIMITED),
        varint(body.len() as u64),
        body.to_vec(),
    ]
    .concat()
}

fn text(field: u32, text: &str) -> Vec<u8> {
    sub(field, text.as_bytes())
}

fn all(parts: &[Vec<u8>]) -> Vec<u8> {
    parts.concat()
}

/// A float by its bits: a NaN of a kind, or the least number there is.
fn bits(field: u32, bits: u32) -> Vec<u8> {
    float(field, f32::from_bits(bits))
}

// ---- Transform: ten floats and the parent ----

fn transform(floats: [f32; 10], parent: u32) -> Vec<u8> {
    let mut bytes: Vec<u8> = floats
        .iter()
        .flat_map(|float| float.to_le_bytes())
        .collect();
    bytes.extend_from_slice(&parent.to_le_bytes());
    bytes
}

const AT_REST: [f32; 10] = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0];
// 0.7071068 is the float after the nearest to the square root of a half, and the expected lines
// below have it written out
#[allow(clippy::approx_constant)]
const MOVED: [f32; 10] = [
    1.5, -2.25, 3.0, 0.1, 0.7071068, -0.3, 0.7071068, 2.0, 0.5, 4.0,
];

fn transforms() -> Table {
    let nan = f32::NAN;
    let least = f32::from_bits(1);
    vec![
        (Core, transform(AT_REST, 0)),
        (Core, transform(MOVED, 0)),
        // parents: an entity of the scene's, a later version of one, the most there is, and
        // one past what a signed number of thirty-two bits holds
        (Core, transform(MOVED, 513)),
        (Core, transform(AT_REST, (1 << 16) + 512)),
        (Core, transform(AT_REST, u32::MAX)),
        (Core, transform(AT_REST, 0x8000_0000)),
        // numbers a float holds and a scene seldom writes
        (Core, transform([-0.0; 10], 0)),
        (Core, transform([nan; 10], 0)),
        (
            Core,
            transform(
                [
                    0.0,
                    -1.0,
                    nan,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    least,
                    -least,
                    f32::MAX,
                    f32::MIN,
                    f32::MIN_POSITIVE,
                ],
                7,
            ),
        ),
        (
            Core,
            transform(
                [
                    0.1, 0.2, 0.3, 1e-7, 16777216.0, 16777217.0, 1e20, 1e-20, 3.4e38, 0.33333334,
                ],
                0,
            ),
        ),
        // more bytes than a Transform has: the rest is not read
        (Core, [transform(MOVED, 600), vec![1, 2, 3, 4, 5]].concat()),
        (Core, [transform(AT_REST, 0), vec![0; 44]].concat()),
    ]
}

/// Values the two engines read alike and do not write alike, for a reason that is not the
/// decoder's. A NaN that is not the usual one (another sign, or more bits set) is the same
/// NaN again when V8 writes it out, give or take the bit that makes it a quiet one, and the
/// interpreter in the guest has only the one NaN. A scene sees `NaN` either way, and the
/// engine is sent different bytes: so these are for a case that reads and does not write.
fn odd_transforms() -> Table {
    let odd = [
        f32::from_bits(0xffc0_0000),
        f32::from_bits(0x7fa0_0000),
        f32::from_bits(0x7f80_0001),
        f32::from_bits(0xffff_ffff),
    ];
    vec![
        (
            Core,
            transform(
                [
                    odd[0], odd[1], odd[2], odd[3], odd[0], odd[1], odd[2], odd[3], odd[0], odd[1],
                ],
                0,
            ),
        ),
        (Core, transform(MOVED, 0)),
    ]
}

/// What the first value of each entity is, which the SDK deals with: none of the table's.
fn first_transform() -> Vec<u8> {
    transform([1000.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0], 0)
}

// ---- TweenState: `state` (1, an enum) and `current_time` (2, a float) ----

fn tween_states() -> Table {
    let time = |value: f32| float(2, value);
    vec![
        // nothing at all, which is an active tween at its start
        (Core, vec![]),
        // each field alone and both, with defaults written out and left out
        (Core, int(1, 1)),
        (Core, int(1, 2)),
        (Core, int(1, 0)),
        (Core, time(0.5)),
        (Core, time(0.0)),
        (Core, all(&[int(1, 1), time(1.0)])),
        (Core, all(&[int(1, 0), time(0.0)])),
        // out of order, and a field more than once: the last is the value
        (Core, all(&[time(0.25), int(1, 2)])),
        (
            Core,
            all(&[int(1, 1), int(1, 2), time(0.5), time(0.75), int(1, 0)]),
        ),
        // a state that is none of the enum's, the most a state can be, and one below zero as
        // five bytes
        (Core, int(1, 7)),
        (Core, int(1, 0x7fff_ffff)),
        (Core, vec![0x08, 0xff, 0xff, 0xff, 0xff, 0x0f]),
        (Core, vec![0x08, 0x80, 0x80, 0x80, 0x80, 0x08]),
        // bits past the thirty-second, which are not the number's
        (Core, vec![0x08, 0xff, 0xff, 0xff, 0xff, 0x7f]),
        (Core, vec![0x08, 0x81, 0x80, 0x80, 0x80, 0x70]),
        // a number in more bytes than it needs
        (Core, vec![0x08, 0x81, 0x80, 0x00]),
        (
            Core,
            vec![0x08, 0x80, 0x80, 0x80, 0x80, 0x00, 0x15, 0, 0, 0x80, 0x3f],
        ),
        // and the field's key likewise: in two bytes, and with bits past the thirty-second
        (Core, vec![0x88, 0x00, 0x02]),
        (Core, vec![0x88, 0x80, 0x80, 0x80, 0x10, 0x02]),
        (Core, vec![0x95, 0x80, 0x80, 0x80, 0x70, 0, 0, 0x80, 0x3f]),
        // times a float holds and a scene seldom sees
        (Core, time(-0.0)),
        (Core, time(f32::NAN)),
        (Core, time(f32::INFINITY)),
        (Core, time(f32::NEG_INFINITY)),
        (Core, bits(2, 1)),
        (Core, time(f32::MAX)),
        (Core, time(0.1)),
        (Core, time(0.33333334)),
        (Core, time(16777217.0)),
        // fields nobody knows, of each kind, before, between and after the ones known
        (Core, all(&[int(3, 5), int(1, 1), time(0.5)])),
        (Core, all(&[int(1, 1), fixed64(4, u64::MAX), time(0.5)])),
        (Core, all(&[int(1, 1), time(0.5), text(5, "abc")])),
        (
            Core,
            all(&[float(6, 9.0), int(1, 2), sub(7, &[]), time(0.5)]),
        ),
        (
            Core,
            all(&[
                int(1000, 1),
                int(1, 1),
                sub(536_870_911, &[1, 2]),
                time(0.5),
            ]),
        ),
        (Core, all(&[int(3, u64::MAX), int(1, 1)])),
        // one of them a number in more bytes than any number has, which the SDK's reader skips
        // however long it is
        (
            Sdk,
            all(&[key(3, VARINT), vec![0x80; 11], vec![0x01], int(1, 1)]),
        ),
        // a state in ten bytes, as an encoder writes one below zero
        (Sdk, int(1, u64::MAX)),
        (Sdk, all(&[int(1, (-2i64) as u64), time(0.5)])),
        // and in six: the SDK's reader takes five and steps over five more, whatever they are
        (
            Sdk,
            vec![
                0x08, 0x80, 0x80, 0x80, 0x80, 0x80, 1, 0, 0, 0, 0, 0x15, 0, 0, 0x80, 0x3f,
            ],
        ),
        // a key in six bytes, likewise
        (
            Sdk,
            vec![
                0x88, 0x80, 0x80, 0x80, 0x80, 0x01, 0, 0, 0, 0, 0x02, 0x15, 0, 0, 0x80, 0x3f,
            ],
        ),
        // a known field written as another kind, which is skipped as that kind
        (Sdk, all(&[float(1, 1.0), time(0.5)])),
        (Sdk, all(&[sub(1, &[0x08, 0x01]), time(0.5)])),
        (Sdk, all(&[fixed64(1, 1), time(0.5)])),
        (Sdk, all(&[int(1, 1), int(2, 5)])),
        (Sdk, all(&[int(1, 1), fixed64(2, 5)])),
        (Sdk, all(&[int(1, 1), sub(2, &[0, 0, 0x80, 0x3f])])),
        // a group, which is skipped whole, with a group inside it and a known field's key
        (
            Sdk,
            all(&[
                int(1, 1),
                key(7, GROUP),
                int(1, 2),
                key(7, END_GROUP),
                time(0.5),
            ]),
        ),
        (
            Sdk,
            all(&[
                key(7, GROUP),
                key(8, GROUP),
                time(9.0),
                key(8, END_GROUP),
                text(2, "x"),
                key(7, END_GROUP),
                int(1, 2),
            ]),
        ),
        // the end of a group that never began, and a key of nothing: the SDK's decoder stops
        // there, with what it has
        (Sdk, all(&[int(1, 1), key(1, END_GROUP), time(0.5)])),
        (Sdk, all(&[key(9, END_GROUP), int(1, 1)])),
        (Sdk, all(&[int(1, 2), vec![0x00], time(0.5)])),
        (Sdk, vec![0x00]),
        (Sdk, vec![0x80, 0x00, 0x08, 0x01]),
    ]
}

/// As `odd_transforms`: times that are a NaN other than the usual one.
fn odd_tween_states() -> Table {
    vec![
        (Core, bits(2, 0xffc0_0000)),
        (Core, bits(2, 0x7fa0_0000)),
        (Core, all(&[int(1, 1), bits(2, 0x7f80_0001)])),
    ]
}

fn first_tween_state() -> Vec<u8> {
    all(&[int(1, 2), float(2, 0.125)])
}

// ---- Material: a `oneof` of two messages and a third beside it, with textures and colours ----

fn color3(r: f32, g: f32, b: f32) -> Vec<u8> {
    all(&[float(1, r), float(2, g), float(3, b)])
}

fn color4(r: f32, g: f32, b: f32, a: f32) -> Vec<u8> {
    all(&[float(1, r), float(2, g), float(3, b), float(4, a)])
}

fn vector2(x: f32, y: f32) -> Vec<u8> {
    all(&[float(1, x), float(2, y)])
}

/// A `TextureUnion` of a `Texture` with that source.
fn image(src: &str) -> Vec<u8> {
    sub(1, &text(1, src))
}

fn unlit(body: &[Vec<u8>]) -> Vec<u8> {
    sub(1, &all(body))
}

fn pbr(body: &[Vec<u8>]) -> Vec<u8> {
    sub(2, &all(body))
}

fn gltf(body: &[Vec<u8>]) -> Vec<u8> {
    sub(3, &all(body))
}

/// Every field of a `PbrMaterial`, in the order the file declares them.
fn whole_pbr() -> Vec<Vec<u8>> {
    vec![
        sub(1, &image("albedo.png")),
        float(2, 0.25),
        int(3, 1),
        sub(4, &image("alpha.png")),
        sub(5, &image("emissive.png")),
        sub(6, &image("bump.png")),
        sub(7, &color4(1.0, 0.5, 0.25, 0.75)),
        sub(8, &color3(0.1, 0.2, 0.3)),
        sub(9, &color3(0.9, 0.8, 0.7)),
        int(10, 2),
        float(11, 0.5),
        float(12, 0.6),
        float(14, 1.5),
        float(15, 2.5),
        float(16, 3.5),
    ]
}

fn materials() -> Table {
    let mut table: Table = vec![
        // nothing, and each of the three with nothing in it
        (Core, vec![]),
        (Core, unlit(&[])),
        (Core, pbr(&[])),
        (Core, gltf(&[])),
        // the `oneof` twice: the last is the material, whole, with nothing of the first in it
        (Core, all(&[unlit(&[float(2, 0.5)]), pbr(&[int(3, 1)])])),
        (Core, all(&[pbr(&[int(3, 1)]), unlit(&[float(2, 0.5)])])),
        (Core, all(&[unlit(&[float(2, 0.5)]), unlit(&[int(3, 1)])])),
        (
            Core,
            all(&[pbr(&[float(11, 0.5)]), pbr(&[float(12, 0.25)])]),
        ),
        // and the message beside it twice, and with the `oneof`, in either order
        (
            Core,
            all(&[
                gltf(&[text(1, "a.glb"), text(2, "first")]),
                gltf(&[text(2, "second")]),
            ]),
        ),
        (Core, all(&[gltf(&[text(1, "a.glb")]), pbr(&[])])),
        (
            Core,
            all(&[pbr(&[float(11, 1.0)]), gltf(&[text(2, "name")])]),
        ),
        // an unlit material: each field alone, all of them, and out of order
        (Core, unlit(&[sub(1, &image("a.png"))])),
        (Core, unlit(&[float(2, 0.5)])),
        (Core, unlit(&[int(3, 1)])),
        (Core, unlit(&[sub(4, &color4(0.1, 0.2, 0.3, 0.4))])),
        (Core, unlit(&[sub(5, &image("alpha.png"))])),
        (
            Core,
            unlit(&[
                sub(1, &image("a.png")),
                float(2, 0.5),
                int(3, 1),
                sub(4, &color4(0.1, 0.2, 0.3, 0.4)),
                sub(5, &image("alpha.png")),
            ]),
        ),
        (
            Core,
            unlit(&[
                sub(5, &image("alpha.png")),
                sub(4, &color4(0.1, 0.2, 0.3, 0.4)),
                int(3, 0),
                float(2, 0.0),
                sub(1, &image("a.png")),
            ]),
        ),
        // a physically based one: all of it, backwards, and its defaults written out
        (Core, pbr(&whole_pbr())),
        (
            Core,
            pbr(&whole_pbr().into_iter().rev().collect::<Vec<_>>()),
        ),
        (
            Core,
            pbr(&[
                float(2, 0.0),
                int(3, 0),
                int(10, 0),
                float(11, 0.0),
                float(12, 0.0),
                float(14, 0.0),
                float(15, 0.0),
                float(16, 0.0),
            ]),
        ),
        (
            Core,
            pbr(&[
                sub(1, &[]),
                sub(4, &[]),
                sub(5, &[]),
                sub(6, &[]),
                sub(7, &[]),
                sub(8, &[]),
                sub(9, &[]),
            ]),
        ),
        // the number the file leaves out between `roughness` and `specular_intensity`
        (
            Core,
            pbr(&[float(12, 0.5), float(13, 9.0), int(13, 1), float(14, 0.5)]),
        ),
        // a field twice: the last, and for a message the last whole
        (
            Core,
            pbr(&[
                float(11, 0.25),
                sub(7, &color4(1.0, 1.0, 1.0, 1.0)),
                float(11, 0.75),
                sub(7, &float(2, 0.5)),
                int(10, 4),
                int(10, 1),
            ]),
        ),
        // whether shadows are cast, as numbers that are not 0 or 1
        (Core, pbr(&[int(3, 2)])),
        (Core, pbr(&[int(3, 0xffff_ffff)])),
        (Core, pbr(&[key(3, VARINT), vec![0x80, 0x00]])),
        (
            Core,
            pbr(&[key(3, VARINT), vec![0x80, 0x80, 0x80, 0x80, 0x10]]),
        ),
        // a transparency mode that is none of the enum's
        (Core, pbr(&[int(10, 99)])),
        (
            Core,
            pbr(&[key(10, VARINT), vec![0xff, 0xff, 0xff, 0xff, 0x0f]]),
        ),
        // colours: parts left out, out of order, more than once, and odd numbers
        (Core, pbr(&[sub(7, &float(4, 0.5)), sub(8, &float(3, 0.5))])),
        (
            Core,
            pbr(&[sub(
                7,
                &all(&[
                    float(4, 0.1),
                    float(3, 0.2),
                    float(2, 0.3),
                    float(1, 0.4),
                    float(4, 0.5),
                ]),
            )]),
        ),
        (
            Core,
            pbr(&[
                sub(7, &color4(-0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY)),
                sub(8, &all(&[bits(1, 1), float(2, f32::MAX), float(3, 0.1)])),
            ]),
        ),
        (
            Core,
            pbr(&[sub(9, &all(&[int(7, 1), float(1, 0.5), text(9, "x")]))]),
        ),
        // textures: nothing in the union, each kind with nothing in it, and each with everything
        (Core, pbr(&[sub(1, &sub(1, &[]))])),
        (Core, pbr(&[sub(1, &sub(2, &[]))])),
        (Core, pbr(&[sub(1, &sub(3, &[]))])),
        (Core, pbr(&[sub(1, &sub(4, &[]))])),
        (
            Core,
            pbr(&[sub(
                1,
                &sub(
                    1,
                    &all(&[
                        text(1, "a.png"),
                        int(2, 1),
                        int(3, 2),
                        sub(4, &vector2(0.5, 0.25)),
                        sub(5, &vector2(2.0, 3.0)),
                    ]),
                ),
            )]),
        ),
        (
            Core,
            pbr(&[sub(
                1,
                &sub(
                    1,
                    &all(&[
                        sub(5, &[]),
                        sub(4, &float(2, -0.0)),
                        int(3, 0),
                        int(2, 0),
                        text(1, ""),
                    ]),
                ),
            )]),
        ),
        (
            Core,
            unlit(&[sub(
                1,
                &sub(2, &all(&[text(1, "0xabc"), int(2, 3), int(3, 1)])),
            )]),
        ),
        (
            Core,
            unlit(&[sub(5, &sub(3, &all(&[int(1, 513), int(2, 2), int(3, 2)])))]),
        ),
        (Core, pbr(&[sub(5, &sub(3, &int(1, 0xffff_ffff)))])),
        (Core, pbr(&[sub(5, &sub(3, &int(1, 0x8000_0000)))])),
        (Core, pbr(&[sub(5, &sub(3, &int(1, 0)))])),
        (
            Core,
            pbr(&[sub(6, &sub(4, &all(&[int(1, 600), int(2, 1), int(3, 0)])))]),
        ),
        // a union with two of its kinds: the last
        (
            Core,
            pbr(&[sub(
                1,
                &all(&[sub(1, &text(1, "a.png")), sub(3, &int(1, 5))]),
            )]),
        ),
        (
            Core,
            pbr(&[sub(
                1,
                &all(&[sub(4, &int(1, 5)), sub(2, &text(1, "0xabc")), int(9, 1)]),
            )]),
        ),
        // text: none, plain, and characters of two, three and four bytes, one of them the
        // character 0
        (Core, gltf(&[text(1, ""), text(2, "")])),
        (
            Core,
            gltf(&[
                text(1, "models/a b.glb"),
                text(2, "Material \"one\" \\ two"),
            ]),
        ),
        (
            Core,
            gltf(&[
                text(1, "caf\u{e9} \u{20ac} \u{1f600}"),
                text(
                    2,
                    "a\u{0}b\u{7f}\u{80}\u{7ff}\u{800}\u{ffff}\u{10000}\u{10ffff}",
                ),
            ]),
        ),
        (Core, gltf(&[text(1, &"long ".repeat(60))])),
        // fields nobody knows, at every depth
        (
            Core,
            all(&[
                int(9, 1),
                pbr(&[
                    fixed64(20, 7),
                    sub(
                        1,
                        &all(&[
                            float(8, 1.0),
                            sub(1, &all(&[text(9, "?"), text(1, "a.png")])),
                        ]),
                    ),
                    float(11, 0.5),
                ]),
                text(10, "end"),
            ]),
        ),
        // what an engine writes for a material it has made from a model
        (
            Core,
            all(&[
                pbr(&whole_pbr()),
                gltf(&[text(1, "models/a.glb"), text(2, "Body")]),
            ]),
        ),
    ];
    // every field of a physically based material alone
    table.extend(whole_pbr().into_iter().map(|field| (Core, pbr(&[field]))));

    table.extend([
        // text that is not UTF-8, which the SDK's reader makes some text of all the same: a
        // byte that only continues a character, characters cut short, one written longer
        // than it is, one past the last there is, and bytes no character has
        (Sdk, gltf(&[sub(1, &[b'a', 0x80, b'b'])])),
        (Sdk, gltf(&[sub(2, &[b'a', 0xe2, 0x82])])),
        (Sdk, gltf(&[sub(1, &[0xc0, 0x80, b'a'])])),
        (Sdk, pbr(&[sub(1, &sub(1, &sub(1, &[0xf0, 0x9f])))])),
        (
            Sdk,
            gltf(&[sub(1, &[0xe0, 0x80, 0x80, b'a', 0xf4, 0x90, 0x80, 0x80])]),
        ),
        (
            Sdk,
            gltf(&[sub(2, &[0xff, b'a', 0xf8, 0x88, 0x80, 0x80, 0x80])]),
        ),
        (
            Sdk,
            pbr(&[sub(1, &sub(1, &sub(1, &[0xf8, 0x88, 0x80, 0x80])))]),
        ),
        // a known field written as another kind, which is skipped as that kind, at each depth
        (Sdk, all(&[int(1, 5), pbr(&[float(11, 0.5)])])),
        (Sdk, all(&[float(2, 1.0), gltf(&[text(2, "name")])])),
        (Sdk, all(&[fixed64(3, 1), unlit(&[int(3, 1)])])),
        (Sdk, pbr(&[int(1, 1), float(11, 0.5)])),
        (Sdk, pbr(&[int(2, 1), float(11, 0.5)])),
        (Sdk, pbr(&[float(3, 1.0), float(11, 0.5)])),
        (Sdk, pbr(&[float(7, 1.0), float(11, 0.5)])),
        (Sdk, pbr(&[sub(11, &[0, 0, 0, 0]), float(12, 0.5)])),
        (Sdk, pbr(&[sub(10, &[1]), float(12, 0.5)])),
        (Sdk, pbr(&[sub(7, &all(&[int(1, 1), float(2, 0.5)]))])),
        (Sdk, pbr(&[sub(1, &all(&[int(1, 1), sub(3, &int(1, 5))]))])),
        (Sdk, gltf(&[int(1, 1), text(2, "name")])),
        (
            Sdk,
            pbr(&[sub(1, &sub(1, &all(&[sub(2, &[1]), text(1, "a.png")])))]),
        ),
        // numbers in ten bytes
        (Sdk, pbr(&[int(3, u64::MAX)])),
        (Sdk, pbr(&[int(10, u64::MAX), float(11, 0.5)])),
        (Sdk, pbr(&[sub(5, &sub(3, &int(1, u64::MAX)))])),
        // a group
        (
            Sdk,
            pbr(&[
                key(20, GROUP),
                float(11, 0.25),
                key(20, END_GROUP),
                float(11, 0.5),
            ]),
        ),
        // A message that stops short of its length, at the end of a group that never began
        // or at a key of nothing: the SDK's decoder goes on from there in the message outside,
        // which here reads the rest as a field of its own.
        (
            Sdk,
            all(&[unlit(&[vec![0x00], gltf(&[text(2, "inside")])]), int(9, 1)]),
        ),
        (
            Sdk,
            pbr(&[float(11, 0.5), key(1, END_GROUP), float(12, 0.5)]),
        ),
        (
            Sdk,
            pbr(&[sub(7, &all(&[float(1, 0.5), vec![0x00], float(2, 0.5)]))]),
        ),
        // A field that runs past the end of the message it is in, and not past the end of
        // everything: the SDK's reader reads it.
        (Sdk, vec![0x0a, 0x02, 0x15, 0, 0, 0x80, 0x3f]),
        (
            Sdk,
            [
                vec![0x12, 0x03, 0x3a, 0x05],
                color4(0.5, 0.5, 0.5, 0.5)[..5].to_vec(),
            ]
            .concat(),
        ),
        (
            Sdk,
            [vec![0x1a, 0x01, 0x0a, 0x03], b"abc".to_vec()].concat(),
        ),
    ]);
    table
}

/// As `odd_transforms`, and for one more reason that is not the decoder's. Text that is not
/// UTF-8 can be read by the SDK's reader as text with half of a surrogate pair in it; V8
/// writes that out again (as three bytes that are not UTF-8 either), and the native core,
/// which writes this component in the guest, does not send it (`stores.rs` has that).
fn odd_materials() -> Table {
    vec![
        (
            Core,
            pbr(&[
                sub(
                    7,
                    &all(&[bits(1, 0xffc0_0000), bits(2, 0x7fa0_0000), float(3, 0.5)]),
                ),
                bits(11, 0x7f80_0001),
            ]),
        ),
        // each half of a pair, written as a character of its own
        (Sdk, gltf(&[sub(1, &[0xed, 0xa0, 0x80])])),
        (Sdk, gltf(&[sub(2, &[b'a', 0xed, 0xb0, 0x80, b'b'])])),
        (
            Sdk,
            pbr(&[sub(1, &sub(2, &sub(1, &[0xed, 0xa0, 0xbd, 0xed, 0xb8])))]),
        ),
    ]
}

fn first_material() -> Vec<u8> {
    gltf(&[text(1, "first.glb")])
}

// ---- EngineInfo: `frame_number` (1) and `tick_number` (3), unsigned numbers; `total_runtime`
// (2, a float); `scene_hidden` (4, a boolean); `total_runtime_f64` (5, a double) ----

fn double(field: u32, value: f64) -> Vec<u8> {
    fixed64(field, value.to_bits())
}

fn engine_infos() -> Table {
    let runtime = |value: f64| double(5, value);
    vec![
        // nothing at all
        (Core, vec![]),
        // one as an engine writes it each tick
        (
            Core,
            all(&[int(1, 120), float(2, 2.0), int(3, 60), runtime(2.000_000_1)]),
        ),
        // each field alone, and all of them with defaults written out
        (Core, int(1, 1)),
        (Core, float(2, 0.5)),
        (Core, int(3, 7)),
        (Core, int(4, 1)),
        (Core, runtime(0.5)),
        (
            Core,
            all(&[int(1, 0), float(2, 0.0), int(3, 0), int(4, 0), runtime(0.0)]),
        ),
        // out of order, and a field more than once: the last is the value
        (
            Core,
            all(&[
                runtime(1.0),
                int(4, 1),
                int(3, 2),
                runtime(3.0),
                int(4, 0),
                int(1, 5),
            ]),
        ),
        // unsigned numbers: the most there is, one past what a signed number holds, and one
        // with bits past the thirty-second, which are not the number's
        (Core, int(1, 0xffff_ffff)),
        (Core, int(3, 0x8000_0000)),
        (Core, vec![0x08, 0xff, 0xff, 0xff, 0xff, 0x7f]),
        // a boolean that is a number other than 0 and 1, one whose only bit is past the
        // thirty-second, and one in more bytes than it needs
        (Core, int(4, 2)),
        (Core, vec![0x20, 0x80, 0x80, 0x80, 0x80, 0x10]),
        (Core, vec![0x20, 0x80, 0x00]),
        // doubles a float does not hold, and ones a scene seldom sees
        (Core, runtime(0.1)),
        (Core, runtime(1.0 / 3.0)),
        (Core, runtime(9_007_199_254_740_992.0)),
        (Core, runtime(130_000.016_666_7)),
        (Core, runtime(-0.0)),
        (Core, runtime(f64::NAN)),
        (Core, runtime(f64::INFINITY)),
        (Core, runtime(f64::NEG_INFINITY)),
        (Core, runtime(f64::from_bits(1))),
        (Core, runtime(f64::MAX)),
        (Core, runtime(f64::MIN_POSITIVE)),
        (Core, runtime(-1e300)),
        // fields nobody knows, one of them of the kind a double is written as
        (
            Core,
            all(&[
                fixed64(6, u64::MAX),
                runtime(0.25),
                text(7, "abc"),
                int(1, 3),
            ]),
        ),
        // the double written as another kind, and another field written as a double is,
        // each of which is skipped as the kind it was written as
        (Sdk, all(&[int(5, 1), int(1, 3)])),
        (Sdk, all(&[float(5, 1.0), int(1, 3)])),
        (Sdk, all(&[sub(5, &[0; 8]), int(1, 3)])),
        (Sdk, all(&[fixed64(1, 5), runtime(0.5)])),
        (Sdk, all(&[fixed64(2, 5), runtime(0.5)])),
        (Sdk, all(&[float(4, 1.0), runtime(0.5)])),
        // an unsigned number in ten bytes
        (Sdk, all(&[int(1, u64::MAX), runtime(0.5)])),
    ]
}

/// As `odd_transforms`: runtimes that are a NaN other than the usual one, as a float and as a
/// double.
fn odd_engine_infos() -> Table {
    let runtime = |bits: u64| double(5, f64::from_bits(bits));
    vec![
        (Core, runtime(0xfff8_0000_0000_0000)),
        (Core, runtime(0x7ff4_0000_0000_0000)),
        (Core, all(&[int(1, 1), runtime(0x7ff0_0000_0000_0001)])),
        (Core, runtime(u64::MAX)),
        (Core, all(&[bits(2, 0xffc0_0000), double(5, 0.5)])),
    ]
}

fn first_engine_info() -> Vec<u8> {
    all(&[int(1, 9), float(2, 0.125), int(3, 4), double(5, 0.125)])
}

// ---- the engine ----

fn entity(id: usize) -> SceneEntityId {
    SceneEntityId {
        id: u16::try_from(512 + id).expect("an entity number"),
        generation: 0,
    }
}

/// The engine's half of a `decode-*` case. A scene hears in its tick `t` what the engine said
/// with the answer of that number, and timestamps go up with the ticks, so everything said is
/// news.
///
/// `read_only` is for a table of values the two engines do not write alike: the case then
/// marks none of them as changed.
fn sweep(
    case: &str,
    component: SceneComponentId,
    first: &[u8],
    table: &Table,
    read_only: bool,
) -> Engine {
    let count = table.len();
    let scene = format!("{{\"case\":\"{case}\",\"values\":{count},\"readOnly\":{read_only}}}");
    let mut engine = Engine::with_files(&[("scene.json", scene.into_bytes())]);
    let mut says = |tick: usize, id: usize, bytes: &[u8]| {
        engine.says(tick).try_update(
            component,
            dcl_component::CrdtType::LWW_ANY,
            entity(id),
            dcl_component::SceneCrdtTimestamp(tick as u32 * 10),
            Some(&mut dcl_component::DclReader::new(bytes)),
        );
    };
    for group in 0..GROUPS {
        for (index, (_, value)) in table.iter().enumerate() {
            // the first for the entity, which is the SDK's to deal with, and then the one
            // under test
            says(2, group * count + index, first);
            says(3, group * count + index, value);
        }
    }
    // before the scene has read those: the next value of the table in place of each
    for index in 0..count {
        says(5, NEVER * count + index, &table[(index + 1) % count].1);
    }
    engine
}

/// One of the four components that are swept: the component, the first value each entity is
/// sent, the table, and the table of values that are read and not written.
struct Swept {
    case: &'static str,
    component: SceneComponentId,
    first: Vec<u8>,
    table: Table,
    odd: Table,
}

fn swept() -> [Swept; 4] {
    [
        Swept {
            case: "decode-transform",
            component: SceneComponentId::TRANSFORM,
            first: first_transform(),
            table: transforms(),
            odd: odd_transforms(),
        },
        Swept {
            case: "decode-tween-state",
            component: SceneComponentId::TWEEN_STATE,
            first: first_tween_state(),
            table: tween_states(),
            odd: odd_tween_states(),
        },
        Swept {
            case: "decode-material",
            component: SceneComponentId::MATERIAL,
            first: first_material(),
            table: materials(),
            odd: odd_materials(),
        },
        Swept {
            case: "decode-engine-info",
            component: SceneComponentId::ENGINE_INFO,
            first: first_engine_info(),
            table: engine_infos(),
            odd: odd_engine_infos(),
        },
    ]
}

impl Swept {
    /// The engine for the table, or for the table of values that are only read. `counted`
    /// is the case that also says what the core did.
    fn engine(&self, odd: bool, counted: bool) -> Engine {
        let case = match counted {
            true => format!("{}-counted", self.case),
            false => self.case.to_owned(),
        };
        let table = if odd { &self.odd } else { &self.table };
        sweep(&case, self.component, &self.first, table, odd)
    }
}

// A scene's tick `t` is the answer after next, and the cases read their last at 6 and say
// what the core did at 7.
const TICKS: usize = 10;

fn compare(engine: impl Fn() -> Engine) {
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    compare_with_v8(&bundle(), engine, TICKS, true);
}

/// A case in the guest, or in V8.
fn played(engine: Engine, in_v8: bool) -> Played {
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let scene_js = SceneJsFile(std::sync::Arc::new(bundle()));
    if in_v8 {
        return play_against(engine, run_in_v8(scene_js), TICKS);
    }
    let wasm =
        std::fs::read(format!("{GUESTS}/built/js_guest.wasm")).expect("build the guest first");
    let module = Module::new(&ENGINE, wasm).unwrap();
    play_against(
        engine,
        run_in_container(Code::Interpreter(module), scene_js),
        TICKS,
    )
}

/// That the engine was heard at all: two runs that both hear nothing agree too. A logged line
/// is the text in quotes, with the quotes and backslashes inside it escaped.
fn assert_logged(played: &Played, lines: &[&str]) {
    let logs: Vec<String> = played
        .logs
        .iter()
        .map(|logged| logged.replace("\\\"", "\"").replace("\\\\", "\\"))
        .collect();
    for line in lines {
        assert!(
            logs.iter().any(|logged| logged.contains(line)),
            "{line}: {logs:#?}"
        );
    }
}

#[test]
#[ignore = "needs the guest and scene-runtime/scenes/ui-compare built"]
fn transforms_the_engine_sends() {
    let [transform, ..] = swept();
    compare(|| transform.engine(false, false));
    let played = played(transform.engine(false, false), false);
    assert_logged(
        &played,
        &[
            // a copy, frozen, of an object whose parts are the stored value's own
            "t3 get 1: {position*:{x:1.5,y:-2.25,z:3},rotation*:{x:0.10000000149011612,y:0.7071068286895752,z:-0.30000001192092896,w:0.7071068286895752},scale*:{x:2,y:0.5,z:4},parent*:0}!x | again {position*:#2,rotation*:#3,scale*:#4,parent*:0}!x",
            // the value itself, both times
            "t3 getMutable 4: {position:{x:0,y:0,z:0},rotation:{x:0,y:0,z:0,w:1},scale:{x:1,y:1,z:1},parent:4294967295} | again #1",
            "t3 iterator 6: {position:{x:-0,y:-0,z:-0},rotation:{x:-0,y:-0,z:-0,w:-0},scale:{x:-0,y:-0,z:-0},parent:0} | read {position*:#2,rotation*:#3,scale*:#4,parent*:0}!x",
            "t3 deleted 8: {position:{x:0,y:-1,z:NaN},rotation:{x:Infinity,y:-Infinity,z:1.401298464324817e-45,w:-1.401298464324817e-45},scale:{x:3.4028234663852886e+38,y:-3.4028234663852886e+38,z:1.1754943508222875e-38},parent:7} | has false",
            "t3 query-second 10: {position*:{x:1.5,y:-2.25,z:3},rotation*:{x:0.10000000149011612,y:0.7071068286895752,z:-0.30000001192092896,w:0.7071068286895752},scale*:{x:2,y:0.5,z:4},parent*:600}!x with {n*:10}!x |",
            "t6 has, then 7: {position:{x:NaN,y:NaN,z:NaN},rotation:{x:NaN,y:NaN,z:NaN,w:NaN},scale:{x:NaN,y:NaN,z:NaN},parent:0} | again #1",
            // the value sent at 5 in place of one that was never read: the next of the table
            "t6 never 3: {position*:{x:0,y:0,z:0},rotation*:{x:0,y:0,z:0,w:1},scale*:{x:1,y:1,z:1},parent*:4294967295}!x |",
        ],
    );
}

#[test]
#[ignore = "needs the guest and scene-runtime/scenes/ui-compare built"]
fn tween_states_the_engine_sends() {
    let [_, tween_state, ..] = swept();
    compare(|| tween_state.engine(false, false));
    let played = played(tween_state.engine(false, false), false);
    assert_logged(
        &played,
        &[
            "t3 has 0: true",
            "t3 get 0: {state*:0,currentTime*:0}!x | again {state*:0,currentTime*:0}!x",
            "t3 getOrNull 12: {state*:-1,currentTime*:0}!x | again {state*:-1,currentTime*:0}!x",
            "t3 iterator 21: {state:0,currentTime:-0} | read {state*:0,currentTime*:-0}!x",
            "t3 query 38: {state*:-2,currentTime*:0.5}!x | read {state*:-2,currentTime*:0.5}!x",
            "t3 replaced 6: {state:0,currentTime:0} | read {state*:0,currentTime*:0}!x",
            "t3 deleted 51: {state:2,currentTime:0} | has false",
            "t6 late 17: {state*:0,currentTime*:1}!x | again {state*:0,currentTime*:1}!x",
            "t6 never 37: {state*:-2,currentTime*:0.5}!x | again {state*:-2,currentTime*:0.5}!x",
        ],
    );
}

#[test]
#[ignore = "needs the guest and scene-runtime/scenes/ui-compare built"]
fn materials_the_engine_sends() {
    let [_, _, material, _] = swept();
    compare(|| material.engine(false, false));
    let played = played(material.engine(false, false), false);
    assert_logged(
        &played,
        &[
            "t3 get 6: {material*:{$case:\"unlit\",unlit:{texture:undefined,alphaTest:undefined,castShadows:true,diffuseColor:undefined,alphaTexture:undefined}},gltf*:undefined}!x | again {material*:#2,gltf*:undefined}!x",
            "t3 replaced 1: {material:undefined,gltf:undefined} | read {material*:undefined,gltf*:undefined}!x",
            "t3 iterator 38: {material:{$case:\"pbr\",pbr:{texture:{tex:{$case:\"texture\",texture:{src:\"a.png\",wrapMode:1,filterMode:2,offset:{x:0.5,y:0.25},tiling:{x:2,y:3}}}},alphaTest:undefined,",
            "t3 getMutableOrNull 44: {material:{$case:\"pbr\",pbr:{texture:undefined,alphaTest:undefined,castShadows:undefined,alphaTexture:undefined,emissiveTexture:{tex:{$case:\"videoTexture\",videoTexture:{videoPlayerEntity:0,wrapMode:undefined,filterMode:undefined}}},bumpTexture:undefined,",
            "t3 getOrNull 50: {material*:undefined,gltf*:{gltfSrc:\"caf\\u00e9 \\u20ac \\ud83d\\ude00\",name:\"a\\u0000b\\u007f\\u0080\\u07ff\\u0800\\uffff\\ud800\\udc00\\udbff\\udfff\"}}!x | again {material*:undefined,gltf*:#2}!x",
            "t6 late 26: {material*:{$case:\"pbr\",pbr:{texture:undefined,alphaTest:undefined,castShadows:false,alphaTexture:undefined,",
        ],
    );
}

#[test]
#[ignore = "needs the guest and scene-runtime/scenes/ui-compare built"]
fn engine_infos_the_engine_sends() {
    let [.., engine_info] = swept();
    compare(|| engine_info.engine(false, false));
    let played = played(engine_info.engine(false, false), false);
    assert_logged(
        &played,
        &[
            "t3 get 1: {frameNumber*:120,totalRuntime*:2,tickNumber*:60,sceneHidden*:false,totalRuntimeF64*:2.0000001}!x | again {frameNumber*:120,totalRuntime*:2,tickNumber*:60,sceneHidden*:false,totalRuntimeF64*:2.0000001}!x",
            "t3 getMutable 9: {frameNumber:4294967295,totalRuntime:0,tickNumber:0,sceneHidden:false,totalRuntimeF64:0} | again #1",
            "t3 iterator 19: {frameNumber:0,totalRuntime:0,tickNumber:0,sceneHidden:false,totalRuntimeF64:-0} | read {frameNumber*:0,totalRuntime*:0,tickNumber*:0,sceneHidden*:false,totalRuntimeF64*:-0}!x",
            "t3 deleted 8: {frameNumber:5,totalRuntime:0,tickNumber:2,sceneHidden:false,totalRuntimeF64:3} | has false",
            "t3 query 12: {frameNumber*:0,totalRuntime*:0,tickNumber*:0,sceneHidden*:true,totalRuntimeF64*:0}!x |",
            "t6 late 18: {frameNumber*:0,totalRuntime*:0,tickNumber*:0,sceneHidden*:false,totalRuntimeF64*:130000.0166667}!x |",
            // the value sent at 5 in place of one that was never read: the next of the table
            "t6 never 23: {frameNumber*:0,totalRuntime*:0,tickNumber*:0,sceneHidden*:false,totalRuntimeF64*:1.7976931348623157e+308}!x |",
        ],
    );
}

// The values the two engines read alike and do not write alike (`odd_transforms`,
// `odd_materials`), in a case that only reads them.
#[test]
#[ignore = "needs the guest and scene-runtime/scenes/ui-compare built"]
fn values_that_are_read_and_not_written() {
    for swept in swept() {
        compare(|| swept.engine(true, false));
    }
    let [_, tween_state, material, engine_info] = swept();
    let played = played(tween_state.engine(true, false), false);
    assert_logged(
        &played,
        &["t3 get 2: {state*:1,currentTime*:NaN}!x | again {state*:1,currentTime*:NaN}!x"],
    );
    let played = self::played(material.engine(true, false), false);
    assert_logged(
        &played,
        &[
            "t3 get 1: {material*:undefined,gltf*:{gltfSrc:\"\\ud800\",name:\"\"}}!x |",
            "t6 late 2: {material*:undefined,gltf*:{gltfSrc:\"\",name:\"a\\udc00b\"}}!x |",
        ],
    );
    let played = self::played(engine_info.engine(true, false), false);
    assert_logged(
        &played,
        &["t3 get 2: {frameNumber*:1,totalRuntime*:0,tickNumber*:0,sceneHidden*:false,totalRuntimeF64*:NaN}!x |"],
    );
}

/// Bytes a decoder throws on, for each of the three: a Transform that is short of its
/// forty-four bytes, and messages that end part of the way through something.
fn thrown_on() -> Vec<(SceneComponentId, usize, Vec<u8>)> {
    let (a, b, c) = (0, 1, 2);
    let (transform_id, tween_state, material) = (
        SceneComponentId::TRANSFORM,
        SceneComponentId::TWEEN_STATE,
        SceneComponentId::MATERIAL,
    );
    vec![
        (transform_id, a, transform(AT_REST, 0)[..43].to_vec()),
        // a key and no number, and a number that goes on past the end
        (tween_state, b, vec![0x08]),
        // a message said to be longer than everything is
        (material, c, vec![0x12, 0x7f, 0x5d, 0, 0, 0, 0x3f]),
        (transform_id, a, vec![]),
        (tween_state, b, vec![0x08, 0x80]),
        // text said to be longer than everything is
        (material, c, vec![0x1a, 0x03, 0x0a, 0x05, b'a']),
        // a float cut short, after a field that was read
        (tween_state, b, vec![0x08, 0x01, 0x15, 0, 0]),
        // fields nobody knows, cut short: text, eight bytes, and a group that does not end
        (tween_state, b, vec![0x2a, 0x05, b'a']),
        (tween_state, b, vec![0x19, 1, 2, 3]),
        (tween_state, b, all(&[key(7, GROUP), int(1, 1)])),
        // the two kinds of field there are not
        (tween_state, b, vec![0x0e]),
        (tween_state, b, all(&[int(1, 1), vec![0x0f]])),
        // a key in more than five bytes, with nothing after it to step over
        (tween_state, b, vec![0x88, 0x80, 0x80, 0x80, 0x80, 0x01]),
        (material, c, pbr(&[sub(7, &float(1, 0.5))])[..6].to_vec()),
    ]
}

/// The engine's half of `decode-throws`: its entities are a to d, 512 to 515, and each of
/// `thrown_on` is said by itself, in a tick of its own from the fourth on.
fn throws(case: &str) -> (Engine, usize) {
    let scene = format!("{{\"case\":\"{case}\"}}");
    let mut engine = Engine::with_files(&[("scene.json", scene.into_bytes())]);
    let mut says = |tick: usize, component: SceneComponentId, id: usize, bytes: &[u8]| {
        engine.says(tick).try_update(
            component,
            dcl_component::CrdtType::LWW_ANY,
            entity(id),
            dcl_component::SceneCrdtTimestamp(tick as u32 * 10),
            Some(&mut dcl_component::DclReader::new(bytes)),
        );
    };
    let (transform_id, tween_state, material) = (
        SceneComponentId::TRANSFORM,
        SceneComponentId::TWEEN_STATE,
        SceneComponentId::MATERIAL,
    );
    let (a, b, c, d) = (0, 1, 2, 3);
    // the first for each, which is the SDK's, and a second, which is the core's
    says(2, transform_id, a, &first_transform());
    says(2, tween_state, b, &first_tween_state());
    says(2, material, c, &first_material());
    says(3, transform_id, a, &transform(MOVED, 0));
    says(3, tween_state, b, &int(1, 1));
    says(3, material, c, &pbr(&[float(11, 0.5)]));
    let thrown_on = thrown_on();
    let mut tick = 4;
    for (component, id, bytes) in &thrown_on {
        says(tick, *component, *id, bytes);
        tick += 1;
    }
    // the first there is for d
    says(tick, tween_state, d, &[0x15, 0, 0]);
    // and then values with nothing wrong with them, for all four
    says(tick + 1, transform_id, a, &transform(AT_REST, 513));
    says(tick + 1, tween_state, b, &float(2, 0.75));
    says(tick + 1, material, c, &gltf(&[text(2, "after")]));
    says(tick + 1, tween_state, d, &int(1, 2));
    (engine, tick + 5)
}

/// The engine's half of `differs: decode throws`.
fn throws_differently() -> (Engine, usize) {
    let scene = "{\"case\":\"differs: decode throws\"}".to_owned();
    let mut engine = Engine::with_files(&[("scene.json", scene.into_bytes())]);
    let mut says = |tick: usize, id: usize, bytes: &[u8]| {
        engine.says(tick).try_update(
            SceneComponentId::TWEEN_STATE,
            dcl_component::CrdtType::LWW_ANY,
            entity(id),
            dcl_component::SceneCrdtTimestamp(tick as u32 * 10),
            Some(&mut dcl_component::DclReader::new(bytes)),
        );
    };
    let b = 1;
    says(2, b, &first_tween_state());
    says(3, b, &int(1, 1));
    says(5, b, &[0x08]);
    for bystander in 4..10 {
        says(2, bystander, &int(1, 1));
        says(3, bystander, &int(1, 2));
    }
    says(9, b, &[0x08]);
    for bystander in 4..10 {
        says(9, bystander, &int(1, 1));
    }
    (engine, 14)
}

fn played_for(engine: Engine, ticks: usize, in_v8: bool) -> Played {
    let _turn = ui::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let scene_js = SceneJsFile(std::sync::Arc::new(bundle()));
    if in_v8 {
        return play_against(engine, run_in_v8(scene_js), ticks);
    }
    let wasm =
        std::fs::read(format!("{GUESTS}/built/js_guest.wasm")).expect("build the guest first");
    let module = Module::new(&ENGINE, wasm).unwrap();
    play_against(
        engine,
        run_in_container(Code::Interpreter(module), scene_js),
        ticks,
    )
}

/// The engine's half of `decode-prototype`: its entities are a to c, 512 to 514.
fn under_a_changed_prototype() -> Engine {
    let scene = "{\"case\":\"decode-prototype\"}".to_owned();
    let mut engine = Engine::with_files(&[("scene.json", scene.into_bytes())]);
    let mut says = |tick: usize, component: SceneComponentId, id: usize, bytes: &[u8]| {
        engine.says(tick).try_update(
            component,
            dcl_component::CrdtType::LWW_ANY,
            entity(id),
            dcl_component::SceneCrdtTimestamp(tick as u32 * 10),
            Some(&mut dcl_component::DclReader::new(bytes)),
        );
    };
    let (transform_id, tween_state, material) = (
        SceneComponentId::TRANSFORM,
        SceneComponentId::TWEEN_STATE,
        SceneComponentId::MATERIAL,
    );
    let (a, b, c) = (0, 1, 2);
    says(2, transform_id, a, &first_transform());
    says(2, tween_state, b, &first_tween_state());
    says(2, material, c, &first_material());
    // every name the scene has put on the prototype, written
    says(3, transform_id, a, &transform(MOVED, 0));
    says(3, tween_state, b, &all(&[int(1, 1), float(2, 0.5)]));
    let whole = all(&[pbr(&[int(3, 1)]), gltf(&[text(1, "a.glb")])]);
    says(3, material, c, &whole);
    // and left out, where the SDK's object has the key all the same
    says(4, tween_state, b, &[]);
    says(4, material, c, &pbr(&[]));
    engine
}

// A scene with fields of its own on `Object.prototype`, under the names of a value's fields.
#[test]
#[ignore = "needs the guest and scene-runtime/scenes/ui-compare built"]
fn values_made_under_a_changed_prototype() {
    compare(under_a_changed_prototype);
    let played = played(under_a_changed_prototype(), false);
    assert_logged(
        &played,
        &[
            "| b {state*:1,currentTime*:0.5}!x | c {material*:{$case:\"pbr\",pbr:{texture:undefined,alphaTest:undefined,castShadows:true,",
            "t3 c's gltf #9, its castShadows true; called 0",
            // a key nothing was read for is the object's own, and `undefined`
            "| b {state*:0,currentTime*:0}!x | c {material*:{$case:\"pbr\",pbr:{texture:undefined,alphaTest:undefined,castShadows:undefined,",
            "t4 c's gltf undefined, its castShadows undefined; called 0",
        ],
    );
}

/// What a scene's own `console.log` wrote. A tick that throws is logged too, by the guest
/// among the scene's lines, with the interpreter's account of where, and by V8's host apart
/// from them: so where a case throws, the two are compared by these.
fn said(played: &Played) -> Vec<&String> {
    played
        .logs
        .iter()
        .filter(|logged| logged.starts_with("LOG "))
        .collect()
}

// Bytes a decoder throws on. The tick they arrive in throws before any of the scene's systems
// has run, sends nothing, and is run again by the scene's host, by when the message is gone:
// so the scene goes on, the value is what it was, and the timestamp is the message's.
#[test]
#[ignore = "needs the guest and scene-runtime/scenes/ui-compare built"]
fn bytes_a_decoder_throws_on() {
    let ticks = throws("decode-throws").1;
    let played = played_for(throws("decode-throws").0, ticks, false);
    let sdk = played_for(throws("decode-throws").0, ticks, true);
    assert_eq!(played.sent, sdk.sent);
    assert_eq!(said(&played), said(&sdk));
    // every one of them was thrown on, and d's first
    let thrown = |played: &Played| played.logs.len() - said(played).len();
    assert_eq!(thrown(&played), thrown_on().len() + 1, "{:#?}", played.logs);
    assert_logged(
        &played,
        &[
            // as they were at 3, after fourteen messages that were thrown on, and d with
            // nothing after its first was
            "t18 a {position*:{x:1.5,y:-2.25,z:3},",
            "| b {state*:1,currentTime*:0}!x | c {material*:{$case:\"pbr\",pbr:{texture:undefined,alphaTest:undefined,castShadows:undefined,alphaTexture:undefined,emissiveTexture:undefined,bumpTexture:undefined,albedoColor:undefined,emissiveColor:undefined,reflectivityColor:undefined,transparencyMode:undefined,metallic:0.5,roughness:undefined,specularIntensity:undefined,emissiveIntensity:undefined,directIntensity:undefined}},gltf*:undefined}!x | d null",
            // and then heard again
            "t19 a {position*:{x:0,y:0,z:0},rotation*:{x:0,y:0,z:0,w:1},scale*:{x:1,y:1,z:1},parent*:513}!x | b {state*:0,currentTime*:0.75}!x | c {material*:undefined,gltf*:{gltfSrc:\"\",name:\"after\"}}!x | d {state*:2,currentTime*:0}!x",
        ],
    );
}

// THE KNOWN DIFFERENCES when a decoder throws, held to what the case says of them and not
// compared as equal. Both are the core's since it began to receive, whoever makes the value.
//
// - What else the answer said. The SDK reads every message of an answer before it deals with
//   any, and loses those that came after the one it threw on; the core has not read them
//   yet, and deals with them when the tick is run again.
// - What was last sent. The core takes the bytes of a message that wins for what the entity
//   was last sent before the value is made; the SDK after. So a value read to be written and
//   left as it was (`getMutable`) is written out again by the core and not by the SDK.
#[test]
#[ignore = "needs the guest and scene-runtime/scenes/ui-compare built"]
fn what_differs_when_a_decoder_throws() {
    let wrote_b_again = |played: &Played| {
        played
            .sent
            .iter()
            .flatten()
            .any(|line| line.starts_with("put dcl_513v0 component 1103"))
    };
    let (engine, ticks) = throws_differently();
    let guest = played_for(engine, ticks, false);
    assert_logged(
        &guest,
        &["t8 bystanders 2 2 2 2 2 2", "t9 bystanders 1 1 1 1 1 1"],
    );
    assert!(wrote_b_again(&guest), "{:#?}", guest.sent);

    let (engine, ticks) = throws_differently();
    let sdk = played_for(engine, ticks, true);
    assert_logged(&sdk, &["t8 bystanders 2 2 2 2 2 2", "t9 bystanders "]);
    // (which of the six came after is the order of the test engine's own table)
    assert!(
        !sdk.logs
            .iter()
            .any(|logged| logged.contains("t9 bystanders 1 1 1 1 1 1")),
        "{:#?}",
        sdk.logs
    );
    assert!(!wrote_b_again(&sdk), "{:#?}", sdk.sent);
}

/// A component's name, what its `-counted` case says the core did, and what its table says.
type Counted = (&'static str, [Option<usize>; 3], [usize; 2]);

/// What the `-counted` case of each component says the core did, in the guest: how many
/// messages it dealt with itself, how many of their values it made itself and how many it had
/// the SDK's decoder make. With the table: how many values it has for each of the two.
fn counted() -> Vec<Counted> {
    swept()
        .iter()
        .map(|swept| {
            let played = played(swept.engine(false, true), false);
            let said = played
                .logs
                .iter()
                .find_map(|logged| logged.split_once("the core dealt with "))
                .unwrap_or_else(|| panic!("the core does not say: {:#?}", played.logs))
                .1;
            let mut numbers = said
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|word| !word.is_empty())
                .filter(|word| word.parse::<usize>().is_ok() || *word == "undefined")
                .map(|word| word.parse::<usize>().ok());
            let did = [(); 3].map(|()| numbers.next().flatten());
            let by = |who: By| swept.table.iter().filter(|(by, _)| *by == who).count();
            (swept.case, did, [by(Core), by(Sdk)])
        })
        .collect()
}

// Not a comparison: V8 has no core. The comparisons above hold whoever makes a value's object
// to the SDK, and cannot tell that the core deals with the message at all: this fails with a
// guest whose core does not receive. Every value of a table is sent to each of the groups at
// 3, and to one group again at 5, and all of those are the core's to deal with.
#[test]
#[ignore = "needs the guest and scene-runtime/scenes/ui-compare built"]
fn the_core_deals_with_every_value_swept() {
    for (case, [dealt, ..], [core, sdk]) in counted() {
        assert_eq!(dealt, Some((GROUPS + 1) * (core + sdk)), "{case}");
    }
}

// Not a comparison either, and the one that says the core makes the objects: it fails with a
// guest whose core has the SDK's decoder make every value, as the comparisons do not. Every
// value the table says is the core's to make, it made; every other, and no more, it had the
// SDK's decoder make.
#[test]
#[ignore = "needs the guest and scene-runtime/scenes/ui-compare built"]
fn the_core_makes_the_values_it_is_sure_of() {
    for (case, [_, itself, by_sdk], [core, sdk]) in counted() {
        assert_eq!(
            itself,
            Some((GROUPS + 1) * core),
            "{case}: made by the core"
        );
        assert_eq!(by_sdk, Some((GROUPS + 1) * sdk), "{case}: made by the sdk");
    }
}

// And that it makes them for those four components alone: a Billboard is a message the core
// could read as well as any, and is not one it has been held to the SDK on.
#[test]
#[ignore = "needs the guest and scene-runtime/scenes/ui-compare built"]
fn the_core_makes_no_value_of_a_component_that_is_not_listed() {
    let table: Table = vec![(Sdk, vec![]), (Sdk, int(1, 1)), (Sdk, int(1, 2))];
    let engine = sweep(
        "decode-billboard-counted",
        SceneComponentId::BILLBOARD,
        &int(1, 0),
        &table,
        false,
    );
    let played = played(engine, false);
    assert_logged(
        &played,
        &["t7 the core dealt with 42, made 0 values itself and had the sdk make 42"],
    );
}

// Not a test of anything: prints what one of the cases above logs against its engine, in the
// guest or (`DCL_LOOK_IN=v8`) in V8, and with `DCL_LOOK_SENT` what each tick sent the engine.
// `DCL_LOOK_ODD` is the case's table of values that are only read.
//     DCL_LOOK_CASE=decode-material cargo test -p dcl_wasmtime look_at_a_decode_case -- --ignored --nocapture
#[test]
#[ignore = "for looking at a case; needs the guest and ui-compare built"]
fn look_at_a_decode_case() {
    let Ok(name) = std::env::var("DCL_LOOK_CASE") else {
        return;
    };
    let counted = name.ends_with("-counted");
    let (engine, ticks) = match name.as_str() {
        "decode-throws" => throws(&name),
        "decode-prototype" => (under_a_changed_prototype(), TICKS),
        "differs: decode throws" => throws_differently(),
        _ => {
            let swept = swept()
                .into_iter()
                .find(|swept| swept.case == name.trim_end_matches("-counted"))
                .unwrap_or_else(|| panic!("no decode case called {name}"));
            let odd = std::env::var("DCL_LOOK_ODD").is_ok();
            (swept.engine(odd, counted), TICKS)
        }
    };
    let in_v8 = std::env::var("DCL_LOOK_IN").as_deref() == Ok("v8");
    let played = played_for(engine, ticks, in_v8);
    for line in &played.logs {
        println!("{line}");
    }
    if std::env::var("DCL_LOOK_SENT").is_ok() {
        for (tick, sent) in played.sent.iter().enumerate() {
            for line in sent {
                println!("tick {tick}: {line}");
            }
        }
    }
}
