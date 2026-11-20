//! A value's object, made from its bytes by the core where the core is sure to make the very
//! object the SDK's own decoder makes.
//!
//! The core deals with most of what the engine sends without the SDK (`receive.rs`), and what
//! was left of that in JavaScript was the SDK's decoder, called for every value. For the
//! components listed here the core reads the bytes itself. It is not a second decoder with a
//! mind of its own: for anything it is not sure of it answers "not mine", and the SDK's
//! decoder is called as before. So it has to be exact only for what it accepts, and it
//! accepts only what the SDK's decoder and a strict reader of the format agree on.
//!
//! The object is the one the SDK's generated code makes (ts-proto over protobuf.js): the
//! message's base object first, every key in the order the file declares its fields, a
//! `oneof` as one key where its first member is, each key at its default (0, false, '' for a
//! plain field, `undefined` for one that can be absent, a message or a `oneof`); then each
//! field read is assigned over its key, the last one read winning, a message whole. A `oneof`
//! member is `{ $case: 'member', member: value }`. Every object is made as an object literal
//! makes one, so nothing a scene has put on `Object.prototype` is called or consulted.
//!
//! "Not mine" is the answer for:
//! - a component that is not listed, and a message that has, anywhere in it, something that
//!   is not read here: a list, a map, a 64-bit integer, `bytes`, a fixed or zigzag integer,
//!   a group, a message inside itself, one of Google's own or of a proto2 file, or a name
//!   the SDK's generator and this would not spell alike;
//! - a Transform of fewer than forty-four bytes, which the SDK's schema throws on;
//! - bytes that are not a message as a strict reader has it: a key or a length cut short, a
//!   field that runs past the end of the message it is in, a key of 0, a group or the end of
//!   one, a kind of field there is not;
//! - a number in more than five bytes where thirty-two bits are read (the SDK's reader steps
//!   over five more, whatever they are), and one in more than ten that is skipped;
//! - a known field written as another kind than its own (the SDK's decoder skips it);
//! - text that is not UTF-8 (the SDK's reader makes text of it by rules of its own).

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    os::raw::{c_char, c_int},
    rc::Rc,
};

use prost_reflect::{Kind, MessageDescriptor, Syntax};
use rquickjs::{qjs, Ctx, Error, Result, Value};

use crate::{
    component_bytes::{camel, declared},
    store::{Context, Raw},
};

/// The protobuf components whose values the core makes, by the name of the message. A
/// component is here when the sweep of its values (`decode-*` in `ui-compare`, with
/// `tests/decode.rs` in the engine's workspace) holds the core's objects to the SDK's.
/// Transform is the fourth.
const LISTED: [&str; 3] = ["PBTweenState", "PBMaterial", "PBEngineInfo"];

const VARINT: u32 = 0;
const FIXED64: u32 = 1;
const DELIMITED: u32 = 2;
const FIXED32: u32 = 5;

/// A Transform as bytes: ten floats and the parent.
const TRANSFORM_LENGTH: usize = 44;

/// How a component's values are made here.
pub(crate) enum Decoder {
    Transform,
    Message {
        descriptor: MessageDescriptor,
        // how its bytes are read, worked out when the first value arrives; none when the
        // message has something in it that is not read here
        plan: OnceCell<Option<Rc<Plan>>>,
    },
}

/// Why there is no object.
#[derive(Clone, Copy)]
enum Stop {
    /// the SDK's decoder is to make it
    NotMine,
    /// the interpreter threw (it has run out of memory)
    Threw,
}

type Made<T> = std::result::Result<T, Stop>;

/// What a key of a message's object is before any field is read.
#[derive(Clone, Copy)]
enum Start {
    Undefined,
    Zero,
    False,
    Empty,
}

enum Read {
    /// `int32`, and an enum, which is its number
    Int32,
    Uint32,
    Bool,
    Float,
    Double,
    Text,
    Message(Rc<Plan>),
}

impl Read {
    fn wire(&self) -> u32 {
        match self {
            Read::Int32 | Read::Uint32 | Read::Bool => VARINT,
            Read::Float => FIXED32,
            Read::Double => FIXED64,
            Read::Text | Read::Message(_) => DELIMITED,
        }
    }
}

struct Field {
    number: u32,
    // which of the object's keys it is assigned to
    key: usize,
    read: Read,
    // for a member of a `oneof`: its own name, which is what `$case` says and the key its
    // value is under
    member: Option<qjs::JSAtom>,
}

/// How a message's bytes are read into its object.
pub(crate) struct Plan {
    // the base object: its keys in order, and what each starts as
    keys: Vec<(qjs::JSAtom, Start)>,
    // by number
    fields: Vec<Field>,
}

/// Names made once and kept for as long as the interpreter is.
struct Names {
    case: qjs::JSAtom,
    position: qjs::JSAtom,
    rotation: qjs::JSAtom,
    scale: qjs::JSAtom,
    parent: qjs::JSAtom,
    xyzw: [qjs::JSAtom; 4],
}

thread_local! {
    static NAMES: Cell<Option<&'static Names>> = const { Cell::new(None) };
    // by the message's full name; none for a message that is not read here
    static PLANS: RefCell<HashMap<String, Option<Rc<Plan>>>> = RefCell::default();
}

unsafe fn atom(ctx: Context, name: &str) -> qjs::JSAtom {
    qjs::JS_NewAtomLen(ctx, name.as_ptr() as *const c_char, name.len() as _)
}

unsafe fn names(ctx: Context) -> &'static Names {
    NAMES.with(|names| {
        if names.get().is_none() {
            names.set(Some(Box::leak(Box::new(Names {
                case: atom(ctx, "$case"),
                position: atom(ctx, "position"),
                rotation: atom(ctx, "rotation"),
                scale: atom(ctx, "scale"),
                parent: atom(ctx, "parent"),
                xyzw: [
                    atom(ctx, "x"),
                    atom(ctx, "y"),
                    atom(ctx, "z"),
                    atom(ctx, "w"),
                ],
            }))));
        }
        names.get().expect("made above")
    })
}

/// Whether a field's or a `oneof`'s name is spelt in camelCase the same way by the SDK's
/// generator and by `camel`: lower case, with each underscore before a letter.
fn plain(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
        && bytes
            .windows(2)
            .all(|pair| pair[0] != b'_' || pair[1].is_ascii_lowercase())
        && bytes[bytes.len() - 1] != b'_'
}

/// The plan for a message, if everything in it is read here. `within` is the messages this
/// one is inside of, for a message that has itself inside it.
unsafe fn plan(
    ctx: Context,
    descriptor: &MessageDescriptor,
    within: &mut Vec<String>,
) -> Option<Rc<Plan>> {
    let name = descriptor.full_name();
    if let Some(known) = PLANS.with(|plans| plans.borrow().get(name).cloned()) {
        return known;
    }
    if within.iter().any(|outer| outer == name) {
        return None;
    }
    within.push(name.to_owned());
    let made = read_as(ctx, descriptor, within).map(Rc::new);
    within.pop();
    PLANS.with(|plans| plans.borrow_mut().insert(name.to_owned(), made.clone()));
    made
}

unsafe fn read_as(
    ctx: Context,
    descriptor: &MessageDescriptor,
    within: &mut Vec<String>,
) -> Option<Plan> {
    if descriptor.parent_file().syntax() != Syntax::Proto3
        || descriptor.full_name().starts_with("google.protobuf.")
    {
        return None;
    }
    let mut keys: Vec<(qjs::JSAtom, Start)> = Vec::new();
    let mut fields = Vec::new();
    // a `oneof` is one key, where its first member is declared
    let mut unions: Vec<(String, usize)> = Vec::new();
    for field in declared(descriptor).iter() {
        if !plain(field.name()) || field.is_list() || field.is_map() || field.is_group() {
            return None;
        }
        let read = match field.kind() {
            Kind::Int32 | Kind::Enum(_) => Read::Int32,
            Kind::Uint32 => Read::Uint32,
            Kind::Bool => Read::Bool,
            Kind::Float => Read::Float,
            Kind::Double => Read::Double,
            Kind::String => Read::Text,
            Kind::Message(inner) => Read::Message(plan(ctx, &inner, within)?),
            _ => return None,
        };
        let union = field
            .containing_oneof()
            .filter(|oneof| !oneof.is_synthetic());
        let (key, member) = match union {
            Some(oneof) => {
                if !plain(oneof.name()) {
                    return None;
                }
                let key = match unions.iter().find(|(name, _)| name == oneof.name()) {
                    Some((_, key)) => *key,
                    None => {
                        keys.push((atom(ctx, &camel(oneof.name())), Start::Undefined));
                        unions.push((oneof.name().to_owned(), keys.len() - 1));
                        keys.len() - 1
                    }
                };
                (key, Some(atom(ctx, &camel(field.name()))))
            }
            None => {
                let start = match &read {
                    _ if field.supports_presence() => Start::Undefined,
                    Read::Int32 | Read::Uint32 | Read::Float | Read::Double => Start::Zero,
                    Read::Bool => Start::False,
                    Read::Text => Start::Empty,
                    Read::Message(_) => Start::Undefined,
                };
                keys.push((atom(ctx, &camel(field.name())), start));
                (keys.len() - 1, None)
            }
        };
        fields.push(Field {
            number: field.number(),
            key,
            read,
            member,
        });
    }
    fields.sort_by_key(|field| field.number);
    Some(Plan { keys, fields })
}

/// A message's bytes, and how far into them the reading has got. A message inside another is
/// read from its own bytes alone, so nothing in it can run past its end.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn done(&self) -> bool {
        self.at >= self.bytes.len()
    }

    fn take(&mut self, count: usize) -> Made<&'a [u8]> {
        let end = self.at.checked_add(count).ok_or(Stop::NotMine)?;
        let taken = self.bytes.get(self.at..end).ok_or(Stop::NotMine)?;
        self.at = end;
        Ok(taken)
    }

    /// A number of thirty-two bits, in up to five bytes. Bits past the thirty-second are not
    /// the number's, as the SDK's reader has it.
    fn number(&mut self) -> Made<u32> {
        let mut value = 0u32;
        for shift in [0, 7, 14, 21, 28] {
            let byte = self.take(1)?[0];
            value |= u32::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Ok(value);
            }
        }
        Err(Stop::NotMine)
    }

    fn float(&mut self) -> Made<f64> {
        let bytes = self.take(4)?;
        Ok(f64::from(f32::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3],
        ])))
    }

    fn double(&mut self) -> Made<f64> {
        let bytes = self.take(8)?;
        Ok(f64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    /// A length, and that many bytes.
    fn delimited(&mut self) -> Made<&'a [u8]> {
        let length = self.number()? as usize;
        self.take(length)
    }

    /// Step over a field nobody knows.
    fn skip(&mut self, wire: u32) -> Made<()> {
        match wire {
            VARINT => {
                for _ in 0..10 {
                    if self.take(1)?[0] < 0x80 {
                        return Ok(());
                    }
                }
                Err(Stop::NotMine)
            }
            FIXED64 => self.take(8).map(|_| ()),
            DELIMITED => self.delimited().map(|_| ()),
            FIXED32 => self.take(4).map(|_| ()),
            _ => Err(Stop::NotMine),
        }
    }
}

const FIELD: c_int = qjs::JS_PROP_C_W_E as c_int;

/// Give `object` a field, as an object literal does. Takes `value`.
unsafe fn define(ctx: Context, object: Raw, name: qjs::JSAtom, value: Raw) -> Made<()> {
    match qjs::JS_DefinePropertyValue(ctx, object, name, value, FIELD) < 0 {
        true => Err(Stop::Threw),
        false => Ok(()),
    }
}

unsafe fn object(ctx: Context) -> Made<Raw> {
    let object = qjs::JS_NewObject(ctx);
    match qjs::JS_IsException(object) {
        true => Err(Stop::Threw),
        false => Ok(object),
    }
}

unsafe fn text(ctx: Context, text: &str) -> Made<Raw> {
    let text = qjs::JS_NewStringLen(ctx, text.as_ptr() as *const c_char, text.len() as _);
    match qjs::JS_IsException(text) {
        true => Err(Stop::Threw),
        false => Ok(text),
    }
}

/// One value of a field, as the SDK's reader reads its kind.
unsafe fn value(ctx: Context, names: &Names, read: &Read, reader: &mut Reader) -> Made<Raw> {
    Ok(match read {
        Read::Int32 => qjs::JS_MKVAL(qjs::JS_TAG_INT, reader.number()? as i32),
        Read::Uint32 => qjs::JS_NewFloat64(f64::from(reader.number()?)),
        Read::Bool => match reader.number()? != 0 {
            true => qjs::JS_TRUE,
            false => qjs::JS_FALSE,
        },
        Read::Float => qjs::JS_NewFloat64(reader.float()?),
        Read::Double => qjs::JS_NewFloat64(reader.double()?),
        Read::Text => {
            let bytes = reader.delimited()?;
            text(ctx, std::str::from_utf8(bytes).map_err(|_| Stop::NotMine)?)?
        }
        Read::Message(plan) => message(ctx, names, plan, reader.delimited()?)?,
    })
}

/// `{ $case: 'member', member: value }`. Takes `value`.
unsafe fn case(ctx: Context, names: &Names, member: qjs::JSAtom, value: Raw) -> Made<Raw> {
    let made = object(ctx).inspect_err(|_| qjs::JS_FreeValue(ctx, value))?;
    let named = define(ctx, made, names.case, qjs::JS_AtomToString(ctx, member));
    // (the value is taken whether or not the first field was made)
    let held = match named {
        Ok(()) => define(ctx, made, member, value),
        Err(stop) => {
            qjs::JS_FreeValue(ctx, value);
            Err(stop)
        }
    };
    held.inspect_err(|_| qjs::JS_FreeValue(ctx, made))?;
    Ok(made)
}

/// Read every field of `bytes` into the place of its key in `read`.
unsafe fn fields(
    ctx: Context,
    names: &Names,
    plan: &Plan,
    bytes: &[u8],
    read: &mut [Raw],
) -> Made<()> {
    let mut reader = Reader { bytes, at: 0 };
    while !reader.done() {
        let key = reader.number()?;
        let (number, wire) = (key >> 3, key & 7);
        // (a key of 0 is where the SDK's decoder stops, with what it has)
        if key == 0 {
            return Err(Stop::NotMine);
        }
        let known = plan
            .fields
            .binary_search_by_key(&number, |field| field.number);
        let Ok(known) = known else {
            reader.skip(wire)?;
            continue;
        };
        let field = &plan.fields[known];
        if wire != field.read.wire() {
            return Err(Stop::NotMine);
        }
        let mut made = value(ctx, names, &field.read, &mut reader)?;
        if let Some(member) = field.member {
            made = case(ctx, names, member, made)?;
        }
        qjs::JS_FreeValue(ctx, std::mem::replace(&mut read[field.key], made));
    }
    Ok(())
}

/// The object for a message's bytes.
unsafe fn message(ctx: Context, names: &Names, plan: &Plan, bytes: &[u8]) -> Made<Raw> {
    // (a key that was not read is uninitialized, which needs no freeing)
    let mut read = vec![qjs::JS_UNINITIALIZED; plan.keys.len()];
    let mut made = fields(ctx, names, plan, bytes, &mut read).and_then(|()| object(ctx));
    for ((name, start), read) in plan.keys.iter().zip(read) {
        let Ok(object) = made else {
            qjs::JS_FreeValue(ctx, read);
            continue;
        };
        let value = match (qjs::JS_IsUninitialized(read), start) {
            (false, _) => Ok(read),
            (true, Start::Undefined) => Ok(qjs::JS_UNDEFINED),
            (true, Start::Zero) => Ok(qjs::JS_MKVAL(qjs::JS_TAG_INT, 0)),
            (true, Start::False) => Ok(qjs::JS_FALSE),
            (true, Start::Empty) => text(ctx, ""),
        };
        if let Err(stop) = value.and_then(|value| define(ctx, object, *name, value)) {
            qjs::JS_FreeValue(ctx, object);
            made = Err(stop);
        }
    }
    made
}

/// `{ position: { x, y, z }, rotation: { x, y, z, w }, scale: { x, y, z }, parent }`, as the
/// Transform schema's `deserialize` reads one. Bytes past the forty-fourth are not read.
unsafe fn transform(ctx: Context, names: &Names, bytes: &[u8]) -> Made<Raw> {
    if bytes.len() < TRANSFORM_LENGTH {
        return Err(Stop::NotMine);
    }
    let made = object(ctx)?;
    let parts = [
        (names.position, 0, 3),
        (names.rotation, 12, 4),
        (names.scale, 28, 3),
    ];
    let filled = (|| {
        for (name, from, count) in parts {
            let part = object(ctx)?;
            let mut reader = Reader { bytes, at: from };
            for axis in &names.xyzw[..count] {
                let float = qjs::JS_NewFloat64(reader.float()?);
                define(ctx, part, *axis, float).inspect_err(|_| qjs::JS_FreeValue(ctx, part))?;
            }
            define(ctx, made, name, part)?;
        }
        let parent = u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]);
        define(
            ctx,
            made,
            names.parent,
            qjs::JS_NewFloat64(f64::from(parent)),
        )
    })();
    filled.inspect_err(|_| qjs::JS_FreeValue(ctx, made))?;
    Ok(made)
}

impl Decoder {
    /// For a component of that kind, `'transform'` or the name of a protobuf message with its
    /// descriptor, if it is one whose values the core makes.
    pub(crate) fn of(kind: &str, message: Option<&MessageDescriptor>) -> Option<Self> {
        match message {
            None if kind == "transform" => Some(Decoder::Transform),
            Some(descriptor) if LISTED.contains(&kind) => Some(Decoder::Message {
                descriptor: descriptor.clone(),
                plan: OnceCell::new(),
            }),
            _ => None,
        }
    }

    /// The object for a value's bytes. None: it is the SDK's decoder's to make. Nothing of a
    /// scene's runs in here.
    pub(crate) fn value<'js>(&self, ctx: &Ctx<'js>, bytes: &[u8]) -> Result<Option<Value<'js>>> {
        let raw = ctx.as_raw().as_ptr();
        let made = unsafe {
            let names = names(raw);
            match self {
                Decoder::Transform => transform(raw, names, bytes),
                Decoder::Message { descriptor, plan } => {
                    match plan.get_or_init(|| self::plan(raw, descriptor, &mut Vec::new())) {
                        Some(plan) => message(raw, names, plan, bytes),
                        None => Err(Stop::NotMine),
                    }
                }
            }
        };
        match made {
            Ok(value) => Ok(Some(unsafe { Value::from_raw(ctx.clone(), value) })),
            Err(Stop::NotMine) => Ok(None),
            Err(Stop::Threw) => Err(Error::Exception),
        }
    }
}
