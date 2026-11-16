//! A component's value, written as the bytes the SDK's own generated code writes for it.
//!
//! Any protobuf encoder would do for the engine. This one follows the SDK's encoder choice for
//! choice, so that the same value is the same bytes whichever wrote it: the bytes are what a
//! component compares with the last it sent, and what breaks a tie between two writers. The
//! choices: fields in the order the `.proto` file declares them; a plain scalar left out at
//! its default and a `oneof` member or `optional` field never; a packed list written even when
//! empty.
//!
//! The object is the shape the SDK's component types have: a `oneof` is one property,
//! `{ $case: 'member', member: value }`.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use prost_reflect::{FieldDescriptor, Kind, MessageDescriptor};
use rquickjs::{convert::Coerced, Ctx, Exception, Result, Value};

use crate::api::{integer, number, to_bytes};

const VARINT: u32 = 0;
const FIXED64: u32 = 1;
const DELIMITED: u32 = 2;
const FIXED32: u32 = 5;

fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn tag(out: &mut Vec<u8>, field: &FieldDescriptor, wire: u32) {
    varint(out, u64::from(field.number() << 3 | wire));
}

fn delimited(out: &mut Vec<u8>, body: &[u8]) {
    varint(out, body.len() as u64);
    out.extend_from_slice(body);
}

// `snake_case` as the generated types spell it: `snakeCase`
pub(crate) fn camel(name: &str) -> String {
    let mut camel = String::with_capacity(name.len());
    let mut upper = false;
    for c in name.chars() {
        match c {
            '_' => upper = true,
            c if upper => {
                camel.extend(c.to_uppercase());
                upper = false;
            }
            c => camel.push(c),
        }
    }
    camel
}

thread_local! {
    // a message's fields in the order its file declares them, by the message's name
    static DECLARED: RefCell<HashMap<String, Rc<Vec<FieldDescriptor>>>> = RefCell::default();
}

pub(crate) fn declared(descriptor: &MessageDescriptor) -> Rc<Vec<FieldDescriptor>> {
    DECLARED.with(|declared| {
        declared
            .borrow_mut()
            .entry(descriptor.full_name().to_owned())
            .or_insert_with(|| {
                let mut fields = descriptor.fields().collect::<Vec<_>>();
                // a field's path ends with its place in the message
                fields.sort_by_key(|field| field.path().last().copied());
                Rc::new(fields)
            })
            .clone()
    })
}

/// Whether writing a value failed on text that is not text: half of a surrogate pair on its
/// own, which a string of JavaScript's can have and UTF-8 cannot. A value's text is all that
/// is made a string of Rust's here, so nothing else fails this way. Such a value is not sent:
/// the SDK's writer sends bytes for it that no engine can read as the value.
pub(crate) fn not_text(error: &rquickjs::Error) -> bool {
    matches!(error, rquickjs::Error::Utf8(_))
}

fn absent(value: &Value<'_>) -> bool {
    value.is_undefined() || value.is_null()
}

/// What a number whose value is `undefined` or `null` is taken for.
#[derive(Clone, Copy, PartialEq)]
enum Absent {
    /// Left out. For a value the core is given in the place of the SDK's own code, which
    /// would have put every field's default in before it wrote.
    LeftOut,
    /// What the SDK's writer does with it (`written_when_absent`). For a value a scene
    /// stored, which the SDK writes as it is.
    AsTheSdkWrites,
}

/// A value the SDK would have filled in before writing: a field that is not there is left out.
pub fn message<'js>(
    ctx: &Ctx<'js>,
    descriptor: &MessageDescriptor,
    value: &Value<'js>,
    out: &mut Vec<u8>,
) -> Result<()> {
    write(ctx, descriptor, value, Absent::LeftOut, out)
}

/// A value a scene stored in a component, written as the SDK writes the very same object.
pub fn stored<'js>(
    ctx: &Ctx<'js>,
    descriptor: &MessageDescriptor,
    value: &Value<'js>,
    out: &mut Vec<u8>,
) -> Result<()> {
    write(ctx, descriptor, value, Absent::AsTheSdkWrites, out)
}

fn write<'js>(
    ctx: &Ctx<'js>,
    descriptor: &MessageDescriptor,
    value: &Value<'js>,
    absent_is: Absent,
    out: &mut Vec<u8>,
) -> Result<()> {
    let Some(object) = value.as_object() else {
        return Err(Exception::throw_type(
            ctx,
            &format!("{} has to be an object", descriptor.name()),
        ));
    };
    // a oneof is written whole, where its first member is declared
    let mut unions = Vec::new();
    for field in declared(descriptor).iter() {
        let union = field
            .containing_oneof()
            .filter(|oneof| !oneof.is_synthetic());
        if let Some(oneof) = union {
            if unions.iter().any(|name| name == oneof.name()) {
                continue;
            }
            unions.push(oneof.name().to_owned());
            let union: Value = object.get(camel(oneof.name()))?;
            let Some(union) = union.as_object() else {
                continue;
            };
            let case: Value = union.get("$case")?;
            let Some(case) = case.as_string().and_then(|case| case.to_string().ok()) else {
                continue;
            };
            if let Some(member) = oneof.fields().find(|member| member.json_name() == case) {
                let item: Value = union.get(case.as_str())?;
                single(ctx, &member, &member.kind(), &item, true, absent_is, out)?;
            }
            continue;
        }

        let item: Value = object.get(field.json_name())?;
        let kind = field.kind();
        if field.is_map() {
            map(ctx, field, &kind, &item, absent_is, out)?;
        } else if field.is_list() {
            list(ctx, field, &kind, &item, absent_is, out)?;
        } else if !absent(&item) {
            single(
                ctx,
                field,
                &kind,
                &item,
                field.supports_presence(),
                absent_is,
                out,
            )?;
        } else if absent_is == Absent::AsTheSdkWrites && written_when_absent(field, &kind, &item) {
            single(ctx, field, &kind, &item, true, absent_is, out)?;
        }
    }
    Ok(())
}

/// Whether the SDK's writer writes a field whose value is `undefined` or `null`. It leaves a
/// plain number out when it `=== 0` and an `optional` one when it `=== undefined`, neither of
/// which a missing value is, so the number is written: as 0, or as NaN for a float that is
/// `undefined`. A scene gets one there by handing a component a variable it never set.
/// (A boolean is written when it `=== true`. For text, bytes, a message and a 64-bit number
/// the SDK's writer throws, and those stay left out here.)
fn written_when_absent(field: &FieldDescriptor, kind: &Kind, item: &Value<'_>) -> bool {
    let number = !matches!(
        kind,
        Kind::Bool
            | Kind::String
            | Kind::Bytes
            | Kind::Message(_)
            | Kind::Int64
            | Kind::Uint64
            | Kind::Sint64
            | Kind::Fixed64
            | Kind::Sfixed64
    );
    number && (!field.supports_presence() || item.is_null())
}

fn map<'js>(
    ctx: &Ctx<'js>,
    field: &FieldDescriptor,
    kind: &Kind,
    item: &Value<'js>,
    absent_is: Absent,
    out: &mut Vec<u8>,
) -> Result<()> {
    let Some(entries) = item.as_object() else {
        return Ok(());
    };
    let entry = kind.as_message().expect("a map field is a message");
    let (key_field, value_field) = (entry.map_entry_key_field(), entry.map_entry_value_field());
    for key in entries.keys::<rquickjs::String>() {
        let key = key?;
        let value: Value = entries.get(key.clone())?;
        let mut body = Vec::new();
        single(
            ctx,
            &key_field,
            &key_field.kind(),
            key.as_value(),
            false,
            absent_is,
            &mut body,
        )?;
        if !absent(&value) {
            let always = value_field.supports_presence();
            single(
                ctx,
                &value_field,
                &value_field.kind(),
                &value,
                always,
                absent_is,
                &mut body,
            )?;
        }
        tag(out, field, DELIMITED);
        delimited(out, &body);
    }
    Ok(())
}

fn list<'js>(
    ctx: &Ctx<'js>,
    field: &FieldDescriptor,
    kind: &Kind,
    item: &Value<'js>,
    absent_is: Absent,
    out: &mut Vec<u8>,
) -> Result<()> {
    // a list that is not there is the empty one its message starts with
    let array = item.as_array();
    if matches!(kind, Kind::String | Kind::Bytes | Kind::Message(_)) {
        for item in array.iter().flat_map(|array| array.iter::<Value>()) {
            single(ctx, field, kind, &item?, true, absent_is, out)?;
        }
        return Ok(());
    }
    let mut body = Vec::new();
    for item in array.iter().flat_map(|array| array.iter::<Value>()) {
        scalar(kind, &item?, true, &mut body)?;
    }
    tag(out, field, DELIMITED);
    delimited(out, &body);
    Ok(())
}

/// One value with its tag. `always` is for a value whose being there says something: without
/// it a scalar at its default is left out.
fn single<'js>(
    ctx: &Ctx<'js>,
    field: &FieldDescriptor,
    kind: &Kind,
    item: &Value<'js>,
    always: bool,
    absent_is: Absent,
    out: &mut Vec<u8>,
) -> Result<()> {
    match kind {
        Kind::Message(descriptor) => {
            let mut body = Vec::new();
            write(ctx, descriptor, item, absent_is, &mut body)?;
            tag(out, field, DELIMITED);
            delimited(out, &body);
        }
        Kind::String => {
            let text = item.get::<Coerced<String>>()?.0;
            if always || !text.is_empty() {
                tag(out, field, DELIMITED);
                delimited(out, text.as_bytes());
            }
        }
        Kind::Bytes => {
            let bytes = to_bytes(item)?;
            if always || !bytes.is_empty() {
                tag(out, field, DELIMITED);
                delimited(out, &bytes);
            }
        }
        kind => {
            let mut body = Vec::new();
            if scalar(kind, item, always, &mut body)? {
                let wire = match kind {
                    Kind::Double | Kind::Fixed64 | Kind::Sfixed64 => FIXED64,
                    Kind::Float | Kind::Fixed32 | Kind::Sfixed32 => FIXED32,
                    _ => VARINT,
                };
                tag(out, field, wire);
                out.extend_from_slice(&body);
            }
        }
    }
    Ok(())
}

/// A number, boolean or enum, without a tag. False, and nothing written, for a default that
/// is not `always` wanted.
fn scalar(kind: &Kind, item: &Value<'_>, always: bool, out: &mut Vec<u8>) -> Result<bool> {
    if matches!(kind, Kind::Bool) {
        let value = item.get::<Coerced<bool>>()?.0;
        if always || value {
            out.push(value as u8);
        }
        return Ok(always || value);
    }
    let wide = matches!(
        kind,
        Kind::Int64 | Kind::Uint64 | Kind::Sint64 | Kind::Fixed64 | Kind::Sfixed64
    );
    if wide {
        let value = integer(item)?;
        if !always && value == 0 {
            return Ok(false);
        }
        match kind {
            Kind::Sint64 => varint(out, ((value << 1) ^ (value >> 63)) as u64),
            Kind::Fixed64 | Kind::Sfixed64 => out.extend_from_slice(&value.to_le_bytes()),
            _ => varint(out, value as u64),
        }
        return Ok(true);
    }
    let value = number(item)?;
    // the comparison the generated code makes: -0 is 0, and NaN is not
    if !always && value == 0.0 {
        return Ok(false);
    }
    match kind {
        Kind::Double => out.extend_from_slice(&value.to_le_bytes()),
        Kind::Float => out.extend_from_slice(&(value as f32).to_le_bytes()),
        Kind::Fixed32 => out.extend_from_slice(&(value as u32).to_le_bytes()),
        Kind::Sfixed32 => out.extend_from_slice(&(value as i32).to_le_bytes()),
        Kind::Uint32 => varint(out, u64::from(value as u32)),
        Kind::Sint32 => {
            let value = value as i32;
            varint(out, u64::from(((value << 1) ^ (value >> 31)) as u32));
        }
        // int32 and enums: a negative one is sign-extended to ten bytes
        _ => varint(out, i64::from(value as i32) as u64),
    }
    Ok(true)
}
