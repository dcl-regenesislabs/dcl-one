//! The scene API as JavaScript sees it: every `rpc` of the kernel API services, called with a
//! plain object and answered with one. The scene host's own services are called the same way,
//! by this guest's runtime alone: a scene is given no module for them.
//!
//! Nothing here knows a method by name. The descriptors of the services (`build.rs`) say what
//! each takes and answers with, and an object is turned into the request message, and the reply
//! back into an object, by walking them. The object shapes are the ones the SDK's `~system/*`
//! typings describe, which are generated from the same files: fields in camelCase, an enum as
//! its number, a 64-bit integer as a number, `bytes` as a `Uint8Array`, a map as an object, and
//! a field that can be absent left `undefined`.

use std::{cell::Cell, collections::HashMap};

use prost::Message;
use prost_reflect::{
    DescriptorPool, DynamicMessage, FieldDescriptor, Kind, MapKey, MessageDescriptor,
    ReflectMessage, Value as Pb,
};
use rquickjs::{
    convert::Coerced, Array, Ctx, Exception, IntoJs, Object, Result, TypedArray, Value,
};

// the services a scene has a `~system` module for
const PACKAGE: &str = "decentraland.kernel.apis";
// the scene host's own
const HOST_PACKAGE: &str = "explorer.scene_host";

pub struct Method {
    // the host's id for it, once asked
    id: Cell<Option<i32>>,
    input: MessageDescriptor,
    pub output: MessageDescriptor,
    // answers with a stream of `output`s rather than one
    pub streams: bool,
}

pub struct Api {
    // `(service, its methods)` of the services a scene has a module for, the service without
    // its `Service` suffix
    pub services: Vec<(String, Vec<String>)>,
    // by `<service>/<method>`
    methods: HashMap<String, Method>,
}

thread_local! {
    pub static API: Api = Api::load();
}

impl Api {
    fn load() -> Self {
        let pool = DescriptorPool::decode(
            include_bytes!(concat!(env!("OUT_DIR"), "/scene_api.bin")).as_slice(),
        )
        .expect("the scene API descriptors");
        let mut services = Vec::new();
        let mut methods = HashMap::new();
        for service in pool.services() {
            let package = service.package_name();
            if package != PACKAGE && package != HOST_PACKAGE {
                continue;
            }
            let name = service.name().trim_end_matches("Service").to_owned();
            let mut names = Vec::new();
            for method in service.methods() {
                names.push(method.name().to_owned());
                methods.insert(
                    format!("{name}/{}", method.name()),
                    Method {
                        id: Cell::new(None),
                        input: method.input(),
                        output: method.output(),
                        streams: method.is_server_streaming(),
                    },
                );
            }
            if package == PACKAGE {
                services.push((name, names));
            }
        }
        Self { services, methods }
    }

    pub fn method(&self, name: &str) -> Option<&Method> {
        self.methods.get(name)
    }
}

impl Method {
    /// The host's id for this method: 0 when it does not have it.
    pub fn id(&self, name: &str) -> i32 {
        match self.id.get() {
            Some(id) => id,
            None => {
                let id = unsafe { crate::method(name.as_ptr(), name.len()) };
                self.id.set(Some(id));
                id
            }
        }
    }

    pub fn request<'js>(&self, ctx: &Ctx<'js>, body: &Value<'js>) -> Result<Vec<u8>> {
        Ok(to_message(ctx, &self.input, body)?.encode_to_vec())
    }

    /// An empty request, for native code that fills in its fields itself.
    pub fn empty_request(&self) -> DynamicMessage {
        DynamicMessage::new(self.input.clone())
    }
}

/// The object for a reply's bytes.
pub fn reply<'js>(ctx: &Ctx<'js>, message: &MessageDescriptor, bytes: &[u8]) -> Result<Value<'js>> {
    let message = DynamicMessage::decode(message.clone(), bytes)
        .map_err(|error| Exception::throw_message(ctx, &error.to_string()))?;
    Ok(from_message(ctx, &message)?.into_value())
}

pub fn services(ctx: Ctx<'_>) -> Result<Array<'_>> {
    API.with(|api| {
        let services = Array::new(ctx.clone())?;
        for (index, (name, methods)) in api.services.iter().enumerate() {
            let service = Array::new(ctx.clone())?;
            service.set(0, name.as_str())?;
            service.set(1, methods.clone())?;
            services.set(index, service)?;
        }
        Ok(services)
    })
}

// ---- object to message ----

fn to_message<'js>(
    ctx: &Ctx<'js>,
    descriptor: &MessageDescriptor,
    value: &Value<'js>,
) -> Result<DynamicMessage> {
    let mut message = DynamicMessage::new(descriptor.clone());
    // a call with no argument is a call with an empty message
    let Some(object) = value.as_object() else {
        return Ok(message);
    };
    for field in descriptor.fields() {
        let item: Value = object.get(field.json_name())?;
        if item.is_undefined() || item.is_null() {
            continue;
        }
        message.set_field(&field, to_field(ctx, &field, &item)?);
    }
    Ok(message)
}

fn to_field<'js>(ctx: &Ctx<'js>, field: &FieldDescriptor, item: &Value<'js>) -> Result<Pb> {
    let kind = field.kind();
    if field.is_map() {
        let entry = kind.as_message().expect("a map field is a message");
        let (key_kind, value_kind) = (
            entry.map_entry_key_field().kind(),
            entry.map_entry_value_field().kind(),
        );
        let mut map = HashMap::new();
        if let Some(object) = item.as_object() {
            for key in object.keys::<String>() {
                let key = key?;
                let value: Value = object.get(key.as_str())?;
                map.insert(to_key(&key_kind, key), to_single(ctx, &value_kind, &value)?);
            }
        }
        Ok(Pb::Map(map))
    } else if field.is_list() {
        let mut list = Vec::new();
        if let Some(array) = item.as_array() {
            for value in array.iter::<Value>() {
                list.push(to_single(ctx, &kind, &value?)?);
            }
        }
        Ok(Pb::List(list))
    } else {
        to_single(ctx, &kind, item)
    }
}

fn to_key(kind: &Kind, key: String) -> MapKey {
    match kind {
        Kind::Bool => MapKey::Bool(key == "true"),
        Kind::Int32 | Kind::Sint32 | Kind::Sfixed32 => MapKey::I32(key.parse().unwrap_or(0)),
        Kind::Int64 | Kind::Sint64 | Kind::Sfixed64 => MapKey::I64(key.parse().unwrap_or(0)),
        Kind::Uint32 | Kind::Fixed32 => MapKey::U32(key.parse().unwrap_or(0)),
        Kind::Uint64 | Kind::Fixed64 => MapKey::U64(key.parse().unwrap_or(0)),
        _ => MapKey::String(key),
    }
}

pub fn number(item: &Value<'_>) -> Result<f64> {
    if let Some(number) = item.as_number() {
        Ok(number)
    } else if let Some(big) = item.as_big_int() {
        Ok(big.clone().to_i64()? as f64)
    } else {
        Ok(item.get::<Coerced<f64>>()?.0)
    }
}

// a 64-bit integer may come as a bigint, which a number cannot always hold
pub fn integer(item: &Value<'_>) -> Result<i64> {
    match item.as_big_int() {
        Some(big) => big.clone().to_i64(),
        None => Ok(number(item)? as i64),
    }
}

fn to_single<'js>(ctx: &Ctx<'js>, kind: &Kind, item: &Value<'js>) -> Result<Pb> {
    Ok(match kind {
        Kind::Double => Pb::F64(number(item)?),
        Kind::Float => Pb::F32(number(item)? as f32),
        Kind::Int32 | Kind::Sint32 | Kind::Sfixed32 => Pb::I32(number(item)? as i32),
        Kind::Int64 | Kind::Sint64 | Kind::Sfixed64 => Pb::I64(integer(item)?),
        Kind::Uint32 | Kind::Fixed32 => Pb::U32(number(item)? as u32),
        Kind::Uint64 | Kind::Fixed64 => Pb::U64(integer(item)? as u64),
        Kind::Bool => Pb::Bool(item.get::<Coerced<bool>>()?.0),
        Kind::String => Pb::String(item.get::<Coerced<String>>()?.0),
        Kind::Bytes => Pb::Bytes(to_bytes(item)?.into()),
        Kind::Enum(values) => {
            // its number, or its name as the `.proto` file spells it
            let by_name = item
                .as_string()
                .and_then(|name| name.to_string().ok())
                .and_then(|name| values.get_value_by_name(&name));
            match by_name {
                Some(value) => Pb::EnumNumber(value.number()),
                None => Pb::EnumNumber(number(item)? as i32),
            }
        }
        Kind::Message(descriptor) => Pb::Message(to_message(ctx, descriptor, item)?),
    })
}

pub fn to_bytes(item: &Value<'_>) -> Result<Vec<u8>> {
    if let Ok(array) = item.get::<TypedArray<u8>>() {
        Ok(crate::bytes(&array).to_vec())
    } else {
        // an ArrayBuffer, or an array of numbers
        item.get::<Vec<u8>>()
    }
}

// ---- message to object ----

fn from_message<'js>(ctx: &Ctx<'js>, message: &DynamicMessage) -> Result<Object<'js>> {
    let object = Object::new(ctx.clone())?;
    for field in message.descriptor().fields() {
        // a field that can be absent, and is, stays undefined
        if field.supports_presence() && !message.has_field(&field) {
            continue;
        }
        object.set(
            field.json_name(),
            from_value(ctx, message.get_field(&field).as_ref())?,
        )?;
    }
    Ok(object)
}

fn from_value<'js>(ctx: &Ctx<'js>, value: &Pb) -> Result<Value<'js>> {
    match value {
        Pb::Bool(value) => value.into_js(ctx),
        Pb::I32(value) => value.into_js(ctx),
        Pb::U32(value) => value.into_js(ctx),
        Pb::I64(value) => (*value as f64).into_js(ctx),
        Pb::U64(value) => (*value as f64).into_js(ctx),
        Pb::F32(value) => (*value as f64).into_js(ctx),
        Pb::F64(value) => value.into_js(ctx),
        Pb::EnumNumber(value) => value.into_js(ctx),
        Pb::String(value) => value.as_str().into_js(ctx),
        Pb::Bytes(value) => TypedArray::new(ctx.clone(), value.to_vec())?.into_js(ctx),
        Pb::Message(message) => Ok(from_message(ctx, message)?.into_value()),
        Pb::List(values) => {
            let array = Array::new(ctx.clone())?;
            for (index, value) in values.iter().enumerate() {
                array.set(index, from_value(ctx, value)?)?;
            }
            Ok(array.into_value())
        }
        Pb::Map(values) => {
            let object = Object::new(ctx.clone())?;
            for (key, value) in values {
                let key = match key {
                    MapKey::Bool(key) => key.to_string(),
                    MapKey::I32(key) => key.to_string(),
                    MapKey::I64(key) => key.to_string(),
                    MapKey::U32(key) => key.to_string(),
                    MapKey::U64(key) => key.to_string(),
                    MapKey::String(key) => key.clone(),
                };
                object.set(key, from_value(ctx, value)?)?;
            }
            Ok(object.into_value())
        }
    }
}
