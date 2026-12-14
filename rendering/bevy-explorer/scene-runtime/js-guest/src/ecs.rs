//! The native core a cooperating SDK hands its last-write-wins components to (`NativeCore` in
//! `@dcl/ecs`, offered to a scene as `ecs` on `~system/EngineApi`).
//!
//! A component's values and the set of its changed entities are tables here (`store.rs`), for
//! every last-write-wins component, and the accessors a scene calls most are functions over
//! them. For the components the engine itself reads, everything the SDK did per changed entity
//! at the end of a tick is here too: writing the value as bytes, comparing them with what was
//! last sent, keeping the timestamp, framing the CRDT message and, when the engine is the only
//! one to tell, sending it.
//!
//! Only components the engine itself reads are written here: Transform, and those whose value
//! is a protobuf message of the SDK. The messages' descriptors are how the bytes are written,
//! so nothing here knows a component by name. Any other component is written by the SDK's own
//! code, from the tables.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};

use prost_reflect::{DescriptorPool, MessageDescriptor};
use rquickjs::{
    convert::Coerced, function::Opt, qjs, Array, Atom, Ctx, Exception, Function, Object, Result,
    TypedArray, Value,
};

use crate::{
    component_bytes,
    decode::Decoder,
    store::{self, Key, Mix, Odd, Ordered, Raw},
};

const COMPONENTS: &str = "decentraland.sdk.components";

const PUT_COMPONENT: u32 = 1;
const DELETE_COMPONENT: u32 = 2;
const DELETE_ENTITY: u32 = 3;

#[derive(Clone)]
enum Writer {
    Transform,
    Message(MessageDescriptor),
}

pub(crate) struct Component {
    pub(crate) id: u32,
    // the component's own collections: its values by entity, the entities changed since they
    // were last written, and those whose next value is to be sent whatever its bytes
    pub(crate) values: Ordered<Raw>,
    pub(crate) dirty: Ordered<()>,
    pub(crate) resend: Ordered<()>,
    // the component's own `iterator`, `has` and `get`, as the SDK handed them over, and the
    // SDK's copy of a value (`store.rs`)
    pub(crate) own: [Raw; 3],
    pub(crate) copy: Raw,
    // the copy `get` last made of each entity's value (`copies.rs`)
    pub(crate) copies: HashMap<Key, std::rc::Rc<crate::copies::Last>, Mix>,
    // what there is when the core is also the one to write the component
    pub(crate) sent: Option<Sent>,
}

/// What is kept of a component the core writes.
pub(crate) struct Sent {
    writer: Writer,
    timestamps: HashMap<u32, u32, Mix>,
    // the entities that have a timestamp, in the order each got its first: the order the
    // SDK's own `Map` of them has, which is the order a dump of the component is in
    stamped: Vec<u32>,
    last_sent: HashMap<u32, Vec<u8>, Mix>,
    // the SDK has callbacks waiting on this component: `flush` reports what it writes for it
    notify: bool,
    // what the core wrote itself (`put`) and has yet to send: entity, timestamp, value
    own: Vec<(u32, u32, Option<Vec<u8>>)>,
    // the entities whose value is the core's own: it is the bytes last sent, and the SDK has none
    held: HashSet<u32, Mix>,
    // somebody in the core wants to know which entities' values may have changed (`watch`)
    watch: Option<Watch>,
    // the SDK's function from the bytes of a value to the value, when it has handed one over:
    // the core then deals with what the engine sends for the component (`receive.rs`)
    decode: Option<Raw>,
    // how the core makes a value from its bytes itself, for a component it is sure of
    // (`decode.rs`); what it is not sure of is still the SDK's function's to make
    make: Option<Rc<Decoder>>,
}

impl Sent {
    /// For a component of that kind, `'transform'` or the name of a protobuf message, if the
    /// core can write it.
    pub(crate) fn of(kind: &str) -> Option<Self> {
        let writer =
            match kind {
                "transform" => Writer::Transform,
                name => Writer::Message(MESSAGES.with(|messages| {
                    messages.get_message_by_name(&format!("{COMPONENTS}.{name}"))
                })?),
            };
        let make = match &writer {
            Writer::Transform => Decoder::of(kind, None),
            Writer::Message(descriptor) => Decoder::of(kind, Some(descriptor)),
        };
        Some(Self {
            writer,
            make: make.map(Rc::new),
            timestamps: HashMap::default(),
            stamped: Vec::new(),
            last_sent: HashMap::default(),
            notify: false,
            own: Vec::new(),
            held: HashSet::default(),
            watch: None,
            decode: None,
        })
    }

    /// The entity's timestamp, to change: 0 for one that had none.
    fn timestamp(&mut self, entity: u32) -> &mut u32 {
        self.timestamps.entry(entity).or_insert_with(|| {
            self.stamped.push(entity);
            0
        })
    }

    /// Put the entity's timestamp back to what it was before a message that was then not
    /// applied: `before`, or none at all.
    fn restore(&mut self, entity: u32, before: Option<u32>) {
        match before {
            Some(before) => {
                self.timestamps.insert(entity, before);
            }
            None => {
                self.timestamps.remove(&entity);
                if self.stamped.last() == Some(&entity) {
                    self.stamped.pop();
                }
            }
        }
    }

    /// Whether the entity has a value that the core holds as bytes.
    pub(crate) fn holds(&self, entity: u32) -> bool {
        self.held.contains(&entity) && self.last_sent.contains_key(&entity)
    }

    /// What the core itself wrote for this component since it was last asked (`put`): of every
    /// entity, or of those in `only`, the rest staying for the next to ask.
    fn written(&mut self, only: Option<&HashSet<u32>>) -> Vec<(u32, u32, Option<Vec<u8>>)> {
        if self.own.is_empty() {
            return Vec::new();
        }
        let Some(only) = only else {
            return std::mem::take(&mut self.own);
        };
        let (wanted, kept) = std::mem::take(&mut self.own)
            .into_iter()
            .partition(|(entity, ..)| only.contains(entity));
        self.own = kept;
        wanted
    }
}

/// The most entities kept for whoever watches a component and has not come for them. Past
/// that, all it is told is that there were some.
const MOST_TOUCHED: usize = 1 << 16;

/// What is kept of a watched component between one `touched` and the next.
struct Watch {
    // Whether a value that arrived for an entity is news to the watcher, from its bytes (none:
    // the component was taken from the entity). A change the scene made always is.
    arrived: fn(Option<&[u8]>) -> bool,
    // the entities whose value may have changed, as it was written or as it arrived
    entities: Vec<u32>,
    // there were changes that are not in `entities`: of an entity that is not a whole number of
    // thirty-two bits, which the SDK has under its own name and the core cannot give back, or
    // of more entities than are kept
    unnamed: bool,
}

impl Watch {
    fn note(&mut self, entity: Option<u32>) {
        match entity {
            Some(entity) if self.entities.len() < MOST_TOUCHED => self.entities.push(entity),
            _ => {
                self.unnamed = true;
                self.entities.clear();
            }
        }
    }
}

/// The entities of a watched component whose value may have changed since they were last
/// asked for, and whether there were others that cannot be named.
pub(crate) struct Touched {
    pub entities: Vec<u32>,
    pub unnamed: bool,
}

#[derive(Default)]
pub(crate) struct Core {
    // in the order they were handed over, which is the order they are written in
    pub(crate) components: Vec<Component>,
    pub(crate) by_id: HashMap<u32, usize, Mix>,
    // by what its `get` is (`store::identity`), the component a query was given
    pub(crate) by_get: HashMap<usize, u16, Mix>,
    // the keys that are not entities
    pub(crate) odd: Odd,
    // the engine is one for a bundle of the SDK for scenes with an authoritative server
    // (`built_with`): a value that arrives is not kept as what was last sent, and a message
    // that cannot be applied goes back to the SDK
    pub(crate) authoritative_puts: bool,
}

thread_local! {
    static CORE: RefCell<Core> = RefCell::default();
    // what `hold` wrote and `flush` has yet to send
    static HELD: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
    // the component a `hold` that was asked to go on starts from
    static HOLD_FROM: Cell<usize> = const { Cell::new(0) };
    static MESSAGES: DescriptorPool = DescriptorPool::decode(
        include_bytes!(concat!(env!("OUT_DIR"), "/sdk_components.bin")).as_slice(),
    )
    .expect("the SDK component descriptors");
}

fn throw(ctx: &Ctx<'_>, message: &str) -> rquickjs::Error {
    Exception::throw_message(ctx, message)
}

/// Runs `with` on the core. Nothing of the interpreter's that can run a scene's code may be
/// called inside: a scene's own code runs while a value is read or copied (a getter, a
/// proxy), and comes back in here for a value of its own. So whatever is read of a value is
/// read with the core let go of, and a place in a table that is kept meanwhile is a cursor.
pub(crate) fn with<T>(with: impl FnOnce(&mut Core) -> T) -> T {
    CORE.with(|core| with(&mut core.borrow_mut()))
}

/// The place in the core of a component it writes.
fn written(ctx: &Ctx<'_>, id: u32) -> Result<usize> {
    let written = with(|core| {
        let index = *core.by_id.get(&id)?;
        core.components[index].sent.is_some().then_some(index)
    });
    written.ok_or_else(|| throw(ctx, &format!("component {id} is not with the native core")))
}

impl Core {
    /// What is kept of a component the core writes, by its place (`written`).
    fn sent(&mut self, index: usize) -> &mut Sent {
        self.components[index]
            .sent
            .as_mut()
            .expect("a component the core writes")
    }
}

// An entity is a 32-bit number, which is past what the interpreter keeps as an integer.
pub(crate) fn entity(value: f64) -> u32 {
    value as u32
}

/// The entity a key is, when it is one as it stands: a whole number of thirty-two bits. A scene
/// can have a component on a key that is not (a string, a fraction), which the SDK keeps apart
/// from the number it is sent as.
pub(crate) fn exact(key: &Value<'_>) -> Option<u32> {
    unsafe { store::entity_of(key.as_raw()) }
}

/// The entity a key is sent as, whatever it is. A scene can get a key that is no number past
/// the SDK (`create(undefined, ...)`), and the SDK writes that as entity 0.
fn sent_as(key: &Value<'_>) -> u32 {
    let number = match key.as_number() {
        Some(number) => number,
        None => key
            .get::<Coerced<f64>>()
            .map_or(f64::NAN, |number| number.0),
    };
    entity(number)
}

/// A value the core keeps, for as long as the caller has it.
fn kept<'js>(ctx: &Ctx<'js>, value: Raw) -> Value<'js> {
    unsafe { Value::from_raw(ctx.clone(), qjs::JS_DupValue(ctx.as_raw().as_ptr(), value)) }
}

/// The key a table has a value under, as the scene gave it.
fn key_value<'js>(ctx: &Ctx<'js>, core: &Core, key: Key) -> Value<'js> {
    unsafe { Value::from_raw(ctx.clone(), core.key_value(ctx.as_raw().as_ptr(), key)) }
}

/// What a `Set<Entity>` of the SDK's own holds, as the entities they are sent as.
fn entities<'js>(ctx: &Ctx<'js>, set: &Object<'js>) -> Result<HashSet<u32>> {
    let from: Function = ctx.globals().get::<_, Object>("Array")?.get("from")?;
    from.call::<_, Array>((set.clone(),))?
        .iter::<Value>()
        .map(|key| Ok(sent_as(&key?)))
        .collect()
}

/// The property names a Transform is read by, made once per call rather than once per entity.
struct Names<'js> {
    position: Atom<'js>,
    rotation: Atom<'js>,
    scale: Atom<'js>,
    parent: Atom<'js>,
    x: Atom<'js>,
    y: Atom<'js>,
    z: Atom<'js>,
    w: Atom<'js>,
}

impl<'js> Names<'js> {
    fn new(ctx: &Ctx<'js>) -> Result<Self> {
        let atom = |name| Atom::from_str(ctx.clone(), name);
        Ok(Self {
            position: atom("position")?,
            rotation: atom("rotation")?,
            scale: atom("scale")?,
            parent: atom("parent")?,
            x: atom("x")?,
            y: atom("y")?,
            z: atom("z")?,
            w: atom("w")?,
        })
    }
}

fn number<'js>(from: &Object<'js>, key: &Atom<'js>) -> Result<f64> {
    let value: Value = from.get(key.clone())?;
    match value.as_number() {
        Some(number) => Ok(number),
        None => Ok(value.get::<Coerced<f64>>()?.0),
    }
}

impl Writer {
    fn write<'js>(
        &self,
        ctx: &Ctx<'js>,
        names: &Names<'js>,
        value: &Value<'js>,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        match self {
            Writer::Message(descriptor) => component_bytes::stored(ctx, descriptor, value, out),
            // ten floats and the parent entity: 44 bytes
            Writer::Transform => {
                let part = |key: &Atom<'js>| -> Result<Object<'js>> {
                    value
                        .as_object()
                        .ok_or_else(|| throw(ctx, "a Transform that is not an object"))?
                        .get(key.clone())
                };
                let (position, rotation, scale) = (
                    part(&names.position)?,
                    part(&names.rotation)?,
                    part(&names.scale)?,
                );
                let floats = [
                    (&position, &names.x),
                    (&position, &names.y),
                    (&position, &names.z),
                    (&rotation, &names.x),
                    (&rotation, &names.y),
                    (&rotation, &names.z),
                    (&rotation, &names.w),
                    (&scale, &names.x),
                    (&scale, &names.y),
                    (&scale, &names.z),
                ];
                for (from, key) in floats {
                    out.extend_from_slice(&(number(from, key)? as f32).to_le_bytes());
                }
                // absent, or not a number, is no parent
                let parent: Value = value.as_object().unwrap().get(names.parent.clone())?;
                let parent = parent.as_number().map_or(0, entity);
                out.extend_from_slice(&parent.to_le_bytes());
                Ok(())
            }
        }
    }
}

/// Take what `resend` has: the entities whose last-sent bytes are to be forgotten.
fn forget_last_sent(ctx: &Ctx<'_>, index: usize) {
    let (resent, gone) = with(|core| {
        let component = &core.components[index];
        if component.resend.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let keys = component.resend.keys();
        let resent: Vec<_> = keys.map(|key| (key, key_value(ctx, core, key))).collect();
        (resent, core.cleared(index, true))
    });
    if resent.is_empty() {
        return;
    }
    // (a key that is no number is made one by the scene's own code, if it has any)
    let resent: Vec<_> = resent
        .into_iter()
        .map(|(key, value)| (key, sent_as(&value)))
        .collect();
    with(|core| {
        let sent = core.sent(index);
        for (key, entity) in resent {
            sent.last_sent.remove(&entity);
            // a component taken from an entity with nothing to be sent is only here
            if let Some(watch) = &mut sent.watch {
                watch.note(key.as_entity());
            }
        }
    });
    unsafe { store::forget(ctx.as_raw().as_ptr(), gone) };
}

/// What a component the core writes has to tell since it was last asked: `tell(entity,
/// timestamp, bytes)` for each changed entity whose bytes are not the ones last sent, with no
/// bytes for an entity that no longer has the component. With `only`, the changes of those
/// entities alone: the others stay changed, for the next to ask.
///
/// The changed entities are gone through as the SDK's own code goes through its `Set` of them:
/// writing a value out can run a scene's getter, and an entity that marks as changed is
/// reached in the same pass.
fn changes<'js>(
    ctx: &Ctx<'js>,
    names: &Names<'js>,
    index: usize,
    only: Option<&HashSet<u32>>,
    scratch: &mut Vec<u8>,
    mut tell: impl FnMut(u32, u32, Option<&[u8]>),
) -> Result<()> {
    forget_last_sent(ctx, index);
    let going = with(|core| {
        let component = &mut core.components[index];
        match component.dirty.is_empty() {
            true => None,
            false => Some((
                component.dirty.cursor(),
                component.sent.as_ref()?.writer.clone(),
            )),
        }
    });
    let Some((cursor, writer)) = going else {
        return Ok(());
    };
    loop {
        let next = with(|core| {
            let component = &mut core.components[index];
            let (key, ()) = component.dirty.next(&cursor)?;
            // whether or not its bytes are new, and whoever is to send it: a watcher that
            // looks at an entity for nothing loses nothing
            if let Some(watch) = component.sent.as_mut().and_then(|sent| sent.watch.as_mut()) {
                watch.note(key.as_entity());
            }
            let value = component.values.get(key).map(|value| kept(ctx, value));
            Some((key, key_value(ctx, core, key), value))
        });
        let Some((key, named, value)) = next else {
            break;
        };
        let entity = key.as_entity().unwrap_or_else(|| sent_as(&named));
        if let Some(only) = only {
            if !only.contains(&entity) {
                continue;
            }
            let gone = with(|core| {
                core.components[index].dirty.remove(key)?;
                core.dropped(key)
            });
            unsafe { store::forget(ctx.as_raw().as_ptr(), gone) };
        }
        let Some(value) = value.filter(|value| !value.is_undefined()) else {
            let timestamp = with(|core| {
                let sent = core.sent(index);
                sent.last_sent.remove(&entity);
                let timestamp = sent.timestamp(entity);
                *timestamp += 1;
                *timestamp
            });
            tell(entity, timestamp, None);
            continue;
        };
        scratch.clear();
        match writer.write(ctx, names, &value, scratch) {
            Ok(()) => {}
            // nothing is sent of it, and what the entity was last sent stands
            Err(error) if component_bytes::not_text(&error) => continue,
            Err(error) => return Err(error),
        }
        let timestamp = with(|core| {
            let sent = core.sent(index);
            if sent
                .last_sent
                .get(&entity)
                .is_some_and(|sent| sent == scratch)
            {
                return None;
            }
            sent.last_sent.insert(entity, scratch.clone());
            let timestamp = sent.timestamp(entity);
            *timestamp += 1;
            Some(*timestamp)
        });
        if let Some(timestamp) = timestamp {
            tell(entity, timestamp, Some(scratch));
        }
    }
    if only.is_none() {
        let gone = with(|core| core.cleared(index, false));
        unsafe { store::forget(ctx.as_raw().as_ptr(), gone) };
    }
    Ok(())
}

/// The bytes of the entity's value as it is now, if it has one. The entity is the key the
/// SDK has the value under, whatever that is.
fn current<'js>(ctx: &Ctx<'js>, index: usize, key: &Value<'js>) -> Result<Option<Vec<u8>>> {
    let found = unsafe { store::key_of(ctx.as_raw().as_ptr(), key.as_raw()) };
    let (value, held, writer) = with(|core| {
        let component = &core.components[index];
        let value = found
            .and_then(|key| component.values.get(key))
            .map(|value| kept(ctx, value))
            .filter(|value| !value.is_undefined());
        let sent = component.sent.as_ref();
        // what the core holds itself is under an entity's number
        let held = match (&value, sent) {
            (None, Some(sent)) => exact(key)
                .filter(|entity| sent.held.contains(entity))
                .and_then(|entity| sent.last_sent.get(&entity).cloned()),
            _ => None,
        };
        (value, held, sent.map(|sent| sent.writer.clone()))
    });
    let (Some(value), Some(writer)) = (value, writer) else {
        return Ok(held);
    };
    let mut bytes = Vec::new();
    let written = match &writer {
        // a message is written from its descriptor alone, with none of the names made
        Writer::Message(descriptor) => component_bytes::stored(ctx, descriptor, &value, &mut bytes),
        writer => writer.write(ctx, &Names::new(ctx)?, &value, &mut bytes),
    };
    match written {
        Ok(()) => Ok(Some(bytes)),
        // a value that is never sent: as bytes, the entity has what it was last sent
        Err(error) if component_bytes::not_text(&error) => Ok(with(|core| {
            let entity = exact(key)?;
            core.sent(index).last_sent.get(&entity).cloned()
        })),
        Err(error) => Err(error),
    }
}

fn words(out: &mut Vec<u8>, words: &[u32]) {
    for word in words {
        out.extend_from_slice(&word.to_le_bytes());
    }
}

/// One CRDT message for a component, as the engine reads it.
fn frame(out: &mut Vec<u8>, component: u32, entity: u32, timestamp: u32, data: Option<&[u8]>) {
    match data {
        Some(data) => {
            let length = data.len() as u32;
            words(
                out,
                &[
                    24 + length,
                    PUT_COMPONENT,
                    entity,
                    component,
                    timestamp,
                    length,
                ],
            );
            out.extend_from_slice(data);
        }
        None => words(out, &[20, DELETE_COMPONENT, entity, component, timestamp]),
    }
}

/// `component(id, kind, data, dirty, resend)`: what an SDK that keeps its own stores asks, to
/// have the core write a component from the SDK's own `Map` and `Set`. The core reads none of
/// those: the answer is no, and that SDK writes the component itself.
pub fn take() -> bool {
    false
}

/// Keep, from now on, which entities' values of this component may have changed, for
/// `touched` to hand over. `arrived` says whether a value the engine sent counts, from its
/// bytes. False if the core does not write the component.
pub(crate) fn watch(id: u32, arrived: fn(Option<&[u8]>) -> bool) -> bool {
    with(|core| {
        let Some(index) = core.by_id.get(&id).copied() else {
            return false;
        };
        let Some(sent) = &mut core.components[index].sent else {
            return false;
        };
        if sent.watch.is_none() {
            sent.watch = Some(Watch {
                arrived,
                entities: Vec::new(),
                // whatever changed before anybody watched
                unnamed: true,
            });
        }
        true
    })
}

/// The entities whose value of a watched component may have changed since this was last
/// asked: those the core was told of as it wrote or received them, and those the component
/// has as changed at this moment, which stay as they are for the tick's messages.
pub(crate) fn touched(ctx: &Ctx<'_>, id: u32) -> Result<Touched> {
    let index = written(ctx, id)?;
    Ok(with(|core| {
        let component = &mut core.components[index];
        let watch = component.sent.as_mut().and_then(|sent| sent.watch.as_mut());
        let mut touched = match watch {
            Some(watch) => Touched {
                entities: std::mem::take(&mut watch.entities),
                unnamed: std::mem::take(&mut watch.unnamed),
            },
            None => Touched {
                entities: Vec::new(),
                unnamed: true,
            },
        };
        for key in component.resend.keys().chain(component.dirty.keys()) {
            match key.as_entity() {
                Some(entity) => touched.entities.push(entity),
                None => touched.unnamed = true,
            }
        }
        touched
    }))
}

/// Whether the entity has a value of the component, in the component's own table.
pub(crate) fn has(ctx: &Ctx<'_>, id: u32, entity: u32) -> Result<bool> {
    let index = written(ctx, id)?;
    Ok(with(|core| {
        core.components[index].values.contains(Key::entity(entity))
    }))
}

/// The message a component the core writes is written as, if it is one.
pub(crate) fn message_of(id: u32) -> Option<MessageDescriptor> {
    with(|core| {
        let index = *core.by_id.get(&id)?;
        match &core.components[index].sent.as_ref()?.writer {
            Writer::Message(descriptor) => Some(descriptor.clone()),
            Writer::Transform => None,
        }
    })
}

/// A value the core writes itself, for an entity whose value of this component it holds
/// rather than the SDK: the user interface's (`ui.rs`). Bytes that are the ones last written
/// change nothing; anything else takes the next timestamp and leaves with the next `flush` or
/// `updates`. No bytes: the entity no longer has the component.
pub(crate) fn put(id: u32, entity: u32, bytes: Option<&[u8]>) {
    with(|core| {
        let Some(index) = core.by_id.get(&id).copied() else {
            return;
        };
        let Some(component) = &mut core.components[index].sent else {
            return;
        };
        match bytes {
            Some(bytes) => {
                component.held.insert(entity);
                if component
                    .last_sent
                    .get(&entity)
                    .is_some_and(|sent| sent == bytes)
                {
                    return;
                }
                component.last_sent.insert(entity, bytes.to_vec());
            }
            None => {
                component.held.remove(&entity);
                component.last_sent.remove(&entity);
            }
        }
        let timestamp = component.timestamp(entity);
        *timestamp += 1;
        let timestamp = *timestamp;
        component
            .own
            .push((entity, timestamp, bytes.map(<[u8]>::to_vec)));
    })
}

/// `updates(id, only)`: the component's changes as message objects, for an SDK that has more
/// than the engine to tell: all of them, or those of the entities in `only`.
pub fn updates<'js>(ctx: Ctx<'js>, id: u32, only: Opt<Value<'js>>) -> Result<Array<'js>> {
    let index = written(&ctx, id)?;
    // An SDK with more than the engine to tell asks every component every tick, and nearly
    // all of them have nothing to say: nothing changed, nothing of the core's own to tell and
    // nothing to forget. That is said before anything is made for saying more.
    let nothing = with(|core| {
        let component = &core.components[index];
        component.dirty.is_empty()
            && component.resend.is_empty()
            && component
                .sent
                .as_ref()
                .is_some_and(|sent| sent.own.is_empty())
    });
    if nothing {
        return Array::new(ctx.clone());
    }
    let names = Names::new(&ctx)?;
    let messages = Array::new(ctx.clone())?;
    let mut failed = None;
    // (an SDK with a transport beside the engine's that is not one for peers has no entities
    // to name, and says so with `undefined`)
    let only = match only.0.as_ref().and_then(Value::as_object) {
        Some(only) => Some(entities(&ctx, only)?),
        None => None,
    };
    let mut tell = |entity: u32, timestamp: u32, data: Option<&[u8]>| {
        let message = || -> Result<()> {
            let message = Object::new(ctx.clone())?;
            message.set("componentId", id)?;
            message.set("entityId", entity)?;
            message.set("timestamp", timestamp)?;
            match data {
                Some(data) => {
                    message.set("type", PUT_COMPONENT)?;
                    message.set("data", TypedArray::new(ctx.clone(), data.to_vec())?)?;
                }
                None => message.set("type", DELETE_COMPONENT)?,
            }
            messages.set(messages.len(), message)
        };
        if let Err(error) = message() {
            failed = Some(error);
        }
    };
    for (entity, timestamp, data) in with(|core| core.sent(index).written(only.as_ref())) {
        tell(entity, timestamp, data.as_deref());
    }
    changes(
        &ctx,
        &names,
        index,
        only.as_ref(),
        &mut Vec::new(),
        &mut tell,
    )?;
    match failed {
        Some(error) => Err(error),
        None => Ok(messages),
    }
}

/// `receive(id, put, entity, timestamp, data)`: the last-write-wins rule for a message that
/// arrived. `[0]` changes nothing, `[1]` wins, `[2, timestamp, data]` loses to what is here.
pub fn receive<'js>(
    ctx: Ctx<'js>,
    id: u32,
    put: bool,
    entity_id: f64,
    timestamp: u32,
    data: Value<'js>,
) -> Result<Array<'js>> {
    let entity = entity(entity_id);
    let key = rquickjs::IntoJs::into_js(entity_id, &ctx)?;
    let theirs = match put {
        true => Some(crate::bytes(&data.get::<TypedArray<u8>>()?).to_vec()),
        false => None,
    };
    let answer = Array::new(ctx.clone())?;
    let index = written(&ctx, id)?;
    let ours = with(|core| core.sent(index).timestamps.get(&entity).copied());
    match arrived(&ctx, index, entity, &key, timestamp, theirs.as_deref())? {
        Arrived::Nothing => answer.set(0, 0)?,
        Arrived::Wins => answer.set(0, 1)?,
        Arrived::Loses => {
            answer.set(0, 2)?;
            answer.set(1, ours.unwrap_or(0))?;
            if let Some(current) = current(&ctx, index, &key)? {
                answer.set(2, TypedArray::new(ctx.clone(), current)?)?;
            }
        }
    }
    Ok(answer)
}

/// How a message that arrived stands against what is here.
enum Arrived {
    /// the same timestamp and the same bytes: it changes nothing
    Nothing,
    /// it is the value now: the timestamp and the bytes are kept, and whoever watches is told
    Wins,
    Loses,
}

/// The last-write-wins rule for a message that arrived for a component the core writes, by
/// its place. `theirs` is the value's bytes, none for a delete; `key` is the entity as the
/// SDK has it. When the message wins, everything the core keeps of it is updated here, and
/// the value itself is the caller's to store.
fn arrived<'js>(
    ctx: &Ctx<'js>,
    index: usize,
    entity: u32,
    key: &Value<'js>,
    timestamp: u32,
    theirs: Option<&[u8]>,
) -> Result<Arrived> {
    let ours = with(|core| core.sent(index).timestamps.get(&entity).copied());
    // the newer timestamp wins; between equals, the longer value, then the greater bytes
    let wins = match ours {
        None => true,
        Some(ours) if ours != timestamp => ours < timestamp,
        Some(_) => {
            let current = current(ctx, index, key)?;
            match (&current, theirs) {
                (None, None) => return Ok(Arrived::Nothing),
                (None, Some(_)) => true,
                (Some(_), None) => false,
                (Some(current), Some(theirs)) => {
                    let order = current
                        .len()
                        .cmp(&theirs.len())
                        .then_with(|| current.as_slice().cmp(theirs));
                    if order.is_eq() {
                        return Ok(Arrived::Nothing);
                    }
                    order.is_lt()
                }
            }
        }
    };
    if !wins {
        return Ok(Arrived::Loses);
    }
    with(|core| {
        // An SDK with authoritative puts forgets what it last sent once it has stored a value
        // that arrived, and not before: that is for whoever stores the value to do.
        let kept_as_sent = !core.authoritative_puts;
        let sent = core.sent(index);
        *sent.timestamp(entity) = timestamp;
        if let Some(watch) = &mut sent.watch {
            if (watch.arrived)(theirs) {
                watch.note(Some(entity));
            }
        }
        match theirs {
            Some(theirs) if kept_as_sent => sent.last_sent.insert(entity, theirs.to_vec()),
            Some(_) => None,
            None => sent.last_sent.remove(&entity),
        };
    });
    Ok(Arrived::Wins)
}

/// `builtWith(sdk)`: the engine is one for a bundle of another SDK, and `sdk` says what that
/// SDK does that the core has a part in. With `authoritativePuts` (the SDK for scenes with an
/// authoritative server): a value that arrives and wins is not kept as what was last sent, so
/// the same value set afterwards is sent; and a message the core fails to apply (`apply`) is
/// left for the SDK, which logs the failure and goes on, where otherwise it is thrown.
pub fn built_with(sdk: Object<'_>) -> Result<()> {
    let authoritative_puts = sdk.get::<_, Option<bool>>("authoritativePuts")?;
    with(|core| core.authoritative_puts = authoritative_puts == Some(true));
    Ok(())
}

/// Whether a message the core cannot apply goes back to the SDK (`built_with`).
pub(crate) fn hands_back_what_fails() -> bool {
    with(|core| core.authoritative_puts)
}

/// `force(id, entity, timestamp, data)`: an authoritative put is being applied by the SDK, which
/// stores its value: the entity's timestamp is the message's whatever it was, and what was last
/// sent stays as it is. `data` is the value's bytes, for whoever watches the component.
pub fn force<'js>(
    ctx: Ctx<'js>,
    id: u32,
    entity_id: f64,
    timestamp: u32,
    data: TypedArray<'js, u8>,
) -> Result<()> {
    let entity = entity(entity_id);
    let index = written(&ctx, id)?;
    with(|core| {
        let sent = core.sent(index);
        *sent.timestamp(entity) = timestamp;
        if let Some(watch) = &mut sent.watch {
            if (watch.arrived)(Some(crate::bytes(&data))) {
                watch.note(Some(entity));
            }
        }
    });
    Ok(())
}

/// The SDK's function from the bytes of a value of this component to the value. With it the
/// core can deal with what the engine sends for the component itself (`receive.rs`). Nothing
/// happens for a component the core does not write.
pub(crate) fn decoder(ctx: &Ctx<'_>, id: u32, decode: &Function<'_>) {
    with(|core| {
        let Some(index) = core.by_id.get(&id).copied() else {
            return;
        };
        let Some(sent) = &mut core.components[index].sent else {
            return;
        };
        if sent.decode.is_none() {
            // kept for as long as the interpreter is, as the component's own functions are
            let raw =
                unsafe { qjs::JS_DupValue(ctx.as_raw().as_ptr(), decode.as_value().as_raw()) };
            sent.decode = Some(raw);
        }
    })
}

/// Whether a put or a delete that arrived for this component and entity is the core's to deal
/// with alone: a component it writes and can decode, with nobody waiting to be called about
/// it, on an entity that has no value of either of `shared` (the two components that make an
/// entity one other peers know of, which the SDK then has more to do for). The answer is the
/// component's place and its decoder, for `apply`.
pub(crate) fn common(id: u32, entity: u32, shared: &[u32; 2]) -> Option<(usize, Raw)> {
    with(|core| {
        let index = *core.by_id.get(&id)?;
        let sent = core.components[index].sent.as_ref()?;
        if sent.notify {
            return None;
        }
        let decode = sent.decode?;
        let key = Key::entity(entity);
        let known_to_peers = shared.iter().any(|id| {
            core.by_id
                .get(id)
                .is_some_and(|&at| core.components[at].values.contains(key))
        });
        (!known_to_peers).then_some((index, decode))
    })
}

/// Who made the value of a message the core dealt with.
pub(crate) enum Made {
    /// nobody: the message lost, or took the value away
    Nothing,
    Core,
    Sdk,
}

/// What the SDK does with a message `common` said yes to: the rule, and for a message that
/// wins, its value made and stored, or the entity's value taken away. The value is made here
/// when the component is one the core is sure of and the bytes are (`decode.rs`), and by the
/// SDK's decoder otherwise. A message that loses changes nothing: the SDK makes a correction
/// of it that nothing reads.
pub(crate) fn apply<'js>(
    ctx: &Ctx<'js>,
    index: usize,
    decode: Raw,
    entity: u32,
    timestamp: u32,
    theirs: Option<Vec<u8>>,
) -> Result<Made> {
    let key = rquickjs::IntoJs::into_js(f64::from(entity), ctx)?;
    let (before, authoritative_puts) = with(|core| {
        let before = core.sent(index).timestamps.get(&entity).copied();
        (before, core.authoritative_puts)
    });
    if !matches!(
        arrived(ctx, index, entity, &key, timestamp, theirs.as_deref())?,
        Arrived::Wins
    ) {
        return Ok(Made::Nothing);
    }
    let raw = ctx.as_raw().as_ptr();
    let Some(theirs) = theirs else {
        unsafe { store::remove(raw, index, Key::entity(entity)) };
        return Ok(Made::Nothing);
    };
    let make = with(|core| core.sent(index).make.clone());
    let made = move || -> Result<(Value<'js>, Made)> {
        let made = match make {
            Some(make) => make.value(ctx, &theirs)?,
            None => None,
        };
        Ok(match made {
            Some(value) => (value, Made::Core),
            None => {
                let decode = kept(ctx, decode);
                let decode = decode
                    .as_function()
                    .ok_or_else(|| throw(ctx, "a component's decoder is not a function"))?;
                let value: Value = decode.call((TypedArray::new(ctx.clone(), theirs)?,))?;
                (value, Made::Sdk)
            }
        })
    };
    let (value, by) = match made() {
        Ok(made) => made,
        // The message is to go back to the SDK as it came (`hands_back_what_fails`), to win
        // there as it won here: the timestamp is what it was.
        Err(error) if authoritative_puts => {
            with(|core| core.sent(index).restore(entity, before));
            return Err(error);
        }
        Err(error) => return Err(error),
    };
    unsafe { store::set(raw, index, key.as_raw(), value.as_raw()) };
    if authoritative_puts {
        with(|core| core.sent(index).last_sent.remove(&entity));
    }
    Ok(by)
}

/// `bytes(id, entity)`: what the entity's value is written as, as it is now. The entity is
/// whatever the SDK has the value under: a scene can get a name that is no number past it.
pub fn value_bytes<'js>(
    ctx: Ctx<'js>,
    id: u32,
    entity: Value<'js>,
) -> Result<Option<TypedArray<'js, u8>>> {
    let index = written(&ctx, id)?;
    current(&ctx, index, &entity)?
        .map(|bytes| TypedArray::new(ctx.clone(), bytes))
        .transpose()
}

/// `differs(id, entity, bytes)`: whether the entity's value is written as anything else now.
/// It is how an SDK system that watches a component for changes does so without writing the
/// value out itself every tick.
pub fn differs<'js>(
    ctx: Ctx<'js>,
    id: u32,
    entity: Value<'js>,
    bytes: TypedArray<'js, u8>,
) -> Result<bool> {
    let index = written(&ctx, id)?;
    let current = current(&ctx, index, &entity)?;
    Ok(current.as_deref() != Some(crate::bytes(&bytes)))
}

/// `timestamps(id)`: `[entity, timestamp]` for every entity the component has a timestamp
/// for, in the order each got its first.
pub fn timestamps<'js>(ctx: Ctx<'js>, id: u32) -> Result<Array<'js>> {
    let index = written(&ctx, id)?;
    let timestamps: Vec<_> = with(|core| {
        let sent = core.sent(index);
        let stamped = sent.stamped.iter();
        stamped
            .map(|entity| vec![*entity, sent.timestamps[entity]])
            .collect()
    });
    let all = Array::new(ctx.clone())?;
    for (index, pair) in timestamps.into_iter().enumerate() {
        all.set(index, pair)?;
    }
    Ok(all)
}

/// `notify(id)`: report what `flush` writes for this component from now on.
pub fn notify(ctx: Ctx<'_>, id: u32) -> Result<()> {
    let index = written(&ctx, id)?;
    with(|core| core.sent(index).notify = true);
    Ok(())
}

/// The changes of the components at `places` written out, as `flush` sends them, and what is
/// to be reported of them: `component, entity, 1 for a put or 0 for a delete` for each message
/// of a component asked about with `notify`.
///
/// With `pausing`, it stops after the first component that has something to report, and the
/// last of the answer is the component to go on from: the callbacks for what was reported
/// are then called before a later component is written, as an SDK calls them. Without, and
/// at the end, that is 0.
fn write_changes(
    ctx: &Ctx<'_>,
    places: impl Iterator<Item = usize>,
    pausing: bool,
) -> Result<(Vec<u8>, Vec<u32>, usize)> {
    let names = Names::new(ctx)?;
    let mut out = Vec::new();
    let mut written = Vec::new();
    let mut scratch = Vec::new();
    // (by number, not as a list: writing a value can run a scene's code, which may define a
    // component)
    for index in places {
        let component = with(|core| {
            let component = core.components.get_mut(index)?;
            let id = component.id;
            // nothing is reported of these: the SDK has no value of its own to hand a callback
            Some(
                component
                    .sent
                    .as_mut()
                    .map(|sent| (id, sent.notify, sent.written(None))),
            )
        });
        let Some(component) = component else {
            break;
        };
        let Some((id, notify, own)) = component else {
            continue;
        };
        for (entity, timestamp, data) in own {
            frame(&mut out, id, entity, timestamp, data.as_deref());
        }
        changes(
            ctx,
            &names,
            index,
            None,
            &mut scratch,
            |entity, timestamp, data| {
                frame(&mut out, id, entity, timestamp, data);
                if notify {
                    written.extend([id, entity, data.is_some() as u32]);
                }
            },
        )?;
        if pausing && !written.is_empty() {
            return Ok((out, written, index + 1));
        }
    }
    Ok((out, written, 0))
}

/// `hold()`: write every component's changes now and keep them for the next `flush`, which
/// sends them as they are and looks for no others. For an SDK that has something to wait for
/// between working out a tick's messages and sending the engine its own (another transport's
/// send): what a scene changes while it waits is the next tick's, as it is without a core.
/// The answer is what `flush` would have reported as written.
///
/// It stops after the first component it has something to report of, so that the SDK can call
/// that component's callbacks before a later component is written: what a callback changes of
/// a later component then goes with this tick, and of an earlier one with the next, as without
/// a core. An answer that is not empty is to be followed by `hold(true)`, which goes on from
/// the next component; an empty one is the end.
///
/// `hold(false, id)` writes the one component's changes and keeps them with whatever is held:
/// for an SDK that writes some of every component itself, and goes through the components one
/// by one.
pub fn hold(ctx: Ctx<'_>, resume: Opt<bool>, only: Opt<u32>) -> Result<Vec<u32>> {
    let (out, written) = if let Some(id) = only.0 {
        let index = written(&ctx, id)?;
        let (out, reported, _) = write_changes(&ctx, index..index + 1, false)?;
        (out, reported)
    } else {
        let from = if resume.0 == Some(true) {
            HOLD_FROM.get()
        } else {
            0
        };
        let (out, reported, next) = write_changes(&ctx, from.., true)?;
        HOLD_FROM.set(next);
        (out, reported)
    };
    HELD.with(|held| {
        let mut held = held.borrow_mut();
        match held.as_mut() {
            // (of a tick that was not sent after all)
            Some(held) => held.extend_from_slice(&out),
            None => *held = Some(out),
        }
    });
    Ok(written)
}

/// `pending(holding)`: the numbers of the components the core writes that have anything to
/// tell, which is what `updates` looks for before it makes anything and what `hold` writes
/// from: entities changed, entities to send again, values the core wrote itself. An SDK that
/// goes through its components one by one asks this once and leaves out the rest, where it
/// would have asked each of them.
///
/// With `holding`, what is held is what the next `flush` sends, though nothing has been held
/// yet: as after a `hold` of one component that found nothing to write.
pub fn pending(holding: Opt<bool>) -> Vec<u32> {
    if holding.0 == Some(true) {
        HELD.with(|held| {
            held.borrow_mut().get_or_insert_with(Vec::new);
        });
    }
    with(|core| {
        core.components
            .iter()
            .filter(|component| {
                component.sent.as_ref().is_some_and(|sent| {
                    !(component.dirty.is_empty()
                        && component.resend.is_empty()
                        && sent.own.is_empty())
                })
            })
            .map(|component| component.id)
            .collect()
    })
}

/// `flush(deleted, extra)`: write every component's changes, the caller's own messages after
/// them and a delete for each removed entity, and send the lot to the engine.
pub fn flush<'js>(
    ctx: Ctx<'js>,
    deleted: Array<'js>,
    extra: TypedArray<'js, u8>,
) -> Result<Object<'js>> {
    let held = HELD.with(|held| held.borrow_mut().take());
    let (mut out, written) = match held {
        Some(held) => (held, Vec::new()),
        None => {
            let (out, written, _) = write_changes(&ctx, 0.., false)?;
            (out, written)
        }
    };
    out.extend_from_slice(crate::bytes(&extra));
    for removed in deleted.iter::<f64>() {
        words(&mut out, &[12, DELETE_ENTITY, entity(removed?)]);
    }

    let result = Object::new(ctx.clone())?;
    crate::engine_asked();
    let handle = unsafe { crate::crdt_send(out.as_ptr(), out.len()) };
    // (for an SDK that has the core receive, the reply stays here and `received` is empty)
    crate::receive::sent(handle);
    result.set("received", crate::waiting_on(&ctx, handle, None)?)?;
    result.set("written", written)?;
    Ok(result)
}
