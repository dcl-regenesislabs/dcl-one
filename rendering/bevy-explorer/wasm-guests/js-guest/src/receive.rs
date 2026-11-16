//! What the engine sends back, dealt with in the core (`receiving` on the core; `NativeReceiving`
//! in `@dcl/ecs`).
//!
//! Without this the SDK reads every message of a reply into an object, twice over, and works
//! through them at the start of the next tick. Here the reply to the core's own send (`flush`)
//! stays in the core. At the start of the next tick the SDK asks for what is `next`, and the core
//! goes through the replies in the order they came: a message that is the common case it deals
//! with itself, and anything else it hands back as the bytes it arrived in, for the SDK's own
//! code to read and act on as it does without a core.
//!
//! The common case is a put or a delete of a component the core writes (`ecs::common`), for an
//! entity the SDK has said is in use, when nothing but the SDK's network transport is beside the
//! engine's. Everything about such a message is the core's already (the rule, the timestamp,
//! the bytes kept), but for the value, which the core makes where it is sure of making what
//! the SDK's own decoder makes (`decode.rs`), and which that decoder makes otherwise.
//!
//! An entity is known to be in use only because the SDK said so (`used`), which it does as it
//! deals with a message for one itself; so the first message for any entity is the SDK's.
//!
//! Messages the SDK reads itself (another transport's, or the engine's when they reach it some
//! other way) are counted into the same queue (`mark`), so that the order across all of them is
//! the order they arrived in.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    ops::Range,
};

use rquickjs::{Ctx, Function, IntoJs, Object, Result, TypedArray, Value};

use crate::{
    ecs,
    store::{Mix, Raw},
};

const PUT_COMPONENT: u32 = 1;
const DELETE_COMPONENT: u32 = 2;
const DELETE_ENTITY: u32 = 3;
const APPEND_VALUE: u32 = 4;

enum Queued {
    /// a reply of the engine's, as it arrived
    Reply(Vec<u8>),
    /// that many messages the SDK read itself and has in a queue of its own
    Theirs(u32),
}

#[derive(Default)]
struct Receiving {
    // an SDK asked for this: replies to `flush` stay here
    on: bool,
    // the sends whose reply has yet to come
    awaited: HashSet<i32>,
    queue: VecDeque<Queued>,
    // how far into the first reply of the queue `next` has got
    at: usize,
    // the entities the SDK has said are in use: the version, by the entity's number
    used: HashMap<u16, u16, Mix>,
    // the numbers of the two components that make an entity one other peers know of
    shared: [u32; 2],
    // how many messages the core has dealt with itself, and how many times it has handed
    // messages back: for a test to tell that it deals with any (`counts`)
    dealt: u32,
    handed_back: u32,
    // of the values of the messages it dealt with, how many the core made itself and how many
    // it had the SDK's decoder make: for a test to tell that it makes any
    made: u32,
    made_by_sdk: u32,
    // how many messages it began to deal with, could not apply and handed back as they came,
    // which it does for a bundle whose SDK logs such a failure and goes on (`ecs::built_with`)
    failed: u32,
    #[cfg(feature = "count-received")]
    counted: counted::Counted,
}

thread_local! {
    static RECEIVING: RefCell<Receiving> = RefCell::default();
}

/// `flush` sent the tick's messages: when an SDK has the core receive, the reply is the core's.
pub(crate) fn sent(handle: i32) {
    RECEIVING.with(|receiving| {
        let receiving = &mut *receiving.borrow_mut();
        if receiving.on {
            receiving.awaited.insert(handle);
        }
    })
}

/// Whether the reply to this send is the core's to keep. Asked once, as the reply (or an error
/// in its place) arrives.
pub(crate) fn awaited(handle: i32) -> bool {
    RECEIVING.with(|receiving| receiving.borrow_mut().awaited.remove(&handle))
}

/// A reply the core keeps.
pub(crate) fn reply(bytes: Vec<u8>) {
    if bytes.is_empty() {
        return;
    }
    RECEIVING.with(|receiving| receiving.borrow_mut().queue.push_back(Queued::Reply(bytes)))
}

/// What a message is, as far as its first words say.
enum Shape {
    /// no message: fewer bytes than a header, or than the header says. The SDK's reader stops.
    End,
    /// a put or a delete of a component, laid out as one is
    Component {
        entity: u32,
        component: u32,
        timestamp: u32,
        // where the value's bytes are, for a put
        data: Option<Range<usize>>,
        length: usize,
    },
    /// an appended value or an entity's removal, laid out as one is, of that length
    Other(usize),
    /// anything else, which is the SDK's reader's to make what it can of, with all that follows
    Rest,
}

fn shape(bytes: &[u8], at: usize) -> Shape {
    let word = |offset: usize| -> Option<u32> {
        let from = at.checked_add(offset)?;
        let word = bytes.get(from..from.checked_add(4)?)?;
        Some(u32::from_le_bytes([word[0], word[1], word[2], word[3]]))
    };
    let (Some(length), Some(kind)) = (word(0), word(4)) else {
        return Shape::End;
    };
    let length = length as usize;
    if bytes.len().saturating_sub(at) < length {
        return Shape::End;
    }
    // (a length less than a header's is no message of a kind below, and so is `Rest`)
    let holds_value = length >= 24 && word(20) == Some((length - 24) as u32);
    let data = match kind {
        PUT_COMPONENT if holds_value => Some(at + 24..at + length),
        DELETE_COMPONENT if length == 20 => None,
        APPEND_VALUE if holds_value => return Shape::Other(length),
        DELETE_ENTITY if length == 12 => return Shape::Other(length),
        _ => return Shape::Rest,
    };
    match (word(8), word(12), word(16)) {
        (Some(entity), Some(component), Some(timestamp)) => Shape::Component {
            entity,
            component,
            timestamp,
            data,
            length,
        },
        _ => Shape::Rest,
    }
}

fn known(used: &HashMap<u16, u16, Mix>, entity: u32) -> bool {
    used.get(&(entity as u16)) == Some(&((entity >> 16) as u16))
}

/// The component's place and decoder if the message at `at` is the core's to deal with alone.
fn common(
    used: &HashMap<u16, u16, Mix>,
    shared: &[u32; 2],
    alone: bool,
    shape: &Shape,
) -> Option<(usize, Raw)> {
    let Shape::Component {
        entity, component, ..
    } = shape
    else {
        return None;
    };
    if !alone || !known(used, *entity) {
        return None;
    }
    ecs::common(*component, *entity, shared)
}

enum Step {
    Done,
    Theirs(u32),
    Sdk(Vec<u8>),
    Common {
        index: usize,
        decode: Raw,
        entity: u32,
        timestamp: u32,
        data: Option<Vec<u8>>,
        // how long the message is, which is how far `next` has gone past where it starts
        length: usize,
    },
}

/// `next(alone)`: go on through what has arrived, until there is something for the SDK to do
/// or nothing is left.
///
/// A number: that many of the messages the SDK read itself come next. Bytes: messages of the
/// engine's that are the SDK's to read and deal with. Undefined: that is all.
///
/// `alone` says that nothing but the SDK's own network transport is beside the engine's, which
/// is when a message for an entity no peer knows of has nowhere to be passed on to.
pub fn next<'js>(ctx: Ctx<'js>, alone: bool) -> Result<Value<'js>> {
    loop {
        // (nothing of the queue is borrowed while a message is dealt with: storing a value
        // calls the SDK's decoder, and comparing with the current one can run a scene's getter)
        let step = RECEIVING.with(|receiving| {
            let Receiving {
                queue,
                at,
                used,
                shared,
                dealt,
                handed_back,
                #[cfg(feature = "count-received")]
                counted,
                ..
            } = &mut *receiving.borrow_mut();
            loop {
                let bytes = match queue.front() {
                    None => return Step::Done,
                    Some(Queued::Theirs(count)) => {
                        let count = *count;
                        queue.pop_front();
                        return Step::Theirs(count);
                    }
                    Some(Queued::Reply(bytes)) => bytes,
                };
                let first = shape(bytes, *at);
                if let Shape::End = first {
                    queue.pop_front();
                    *at = 0;
                    continue;
                }
                #[cfg(feature = "count-received")]
                counted.message(bytes, *at, &first);
                if let Some((index, decode)) = common(used, shared, alone, &first) {
                    let Shape::Component {
                        entity,
                        timestamp,
                        data,
                        length,
                        ..
                    } = first
                    else {
                        unreachable!("only a component's message is common");
                    };
                    let data = data.map(|data| bytes[data].to_vec());
                    *at += length;
                    *dealt += 1;
                    return Step::Common {
                        index,
                        decode,
                        entity,
                        timestamp,
                        data,
                        length,
                    };
                }
                // the SDK's, with every message after it that is the SDK's too as things stand
                let from = *at;
                let mut end = from;
                let mut message = first;
                loop {
                    end = match message {
                        Shape::Component { length, .. } | Shape::Other(length) => end + length,
                        Shape::Rest | Shape::End => bytes.len(),
                    };
                    message = shape(bytes, end);
                    if matches!(message, Shape::End)
                        || common(used, shared, alone, &message).is_some()
                    {
                        break;
                    }
                    #[cfg(feature = "count-received")]
                    counted.message(bytes, end, &message);
                }
                let run = bytes[from..end].to_vec();
                *at = end;
                *handed_back += 1;
                #[cfg(feature = "count-received")]
                counted.handed_back();
                return Step::Sdk(run);
            }
        });
        match step {
            Step::Done => {
                #[cfg(feature = "count-received")]
                RECEIVING.with(|receiving| receiving.borrow_mut().counted.tick());
                return Ok(Value::new_undefined(ctx));
            }
            Step::Theirs(count) => return count.into_js(&ctx),
            Step::Sdk(bytes) => return Ok(TypedArray::new(ctx.clone(), bytes)?.into_value()),
            Step::Common {
                index,
                decode,
                entity,
                timestamp,
                data,
                length,
            } => {
                let made = match ecs::apply(&ctx, index, decode, entity, timestamp, data) {
                    Ok(made) => made,
                    // For a bundle of an SDK that logs what applying a message throws and goes
                    // on: the message is the SDK's after all, as it arrived, to fail there.
                    Err(_) if ecs::hands_back_what_fails() => {
                        ctx.catch();
                        let message = RECEIVING.with(|receiving| {
                            let receiving = &mut *receiving.borrow_mut();
                            receiving.dealt -= 1;
                            receiving.handed_back += 1;
                            receiving.failed += 1;
                            match receiving.queue.front() {
                                Some(Queued::Reply(bytes)) => bytes
                                    .get(receiving.at.saturating_sub(length)..receiving.at)
                                    .map(<[u8]>::to_vec),
                                _ => None,
                            }
                        });
                        match message {
                            Some(message) => {
                                return Ok(TypedArray::new(ctx.clone(), message)?.into_value())
                            }
                            None => continue,
                        }
                    }
                    Err(error) => return Err(error),
                };
                RECEIVING.with(|receiving| {
                    let receiving = &mut *receiving.borrow_mut();
                    match made {
                        ecs::Made::Core => receiving.made += 1,
                        ecs::Made::Sdk => receiving.made_by_sdk += 1,
                        ecs::Made::Nothing => {}
                    }
                })
            }
        }
    }
}

/// What a cooperating SDK finds as `receiving` on the core.
pub fn install<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    let receiving = Object::new(ctx.clone())?;
    // `start(networkEntity, syncComponents)`: from now on the replies to `flush` stay in the
    // core. The numbers are those of the two components that make an entity one other peers
    // know of.
    receiving.set(
        "start",
        Function::new(ctx.clone(), |network_entity: u32, sync_components: u32| {
            RECEIVING.with(|receiving| {
                let receiving = &mut *receiving.borrow_mut();
                receiving.on = true;
                receiving.shared = [network_entity, sync_components];
            })
        })?,
    )?;
    // `decoder(component, decode)`: how a value of the component is made from its bytes
    receiving.set(
        "decoder",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, id: u32, decode: Function<'js>| ecs::decoder(&ctx, id, &decode),
        )?,
    )?;
    // `mark(count)`: the SDK read that many messages itself, which come here in the order
    receiving.set(
        "mark",
        Function::new(ctx.clone(), |count: u32| {
            RECEIVING.with(|receiving| {
                let receiving = &mut *receiving.borrow_mut();
                let queue = &mut receiving.queue;
                match queue.back_mut() {
                    Some(Queued::Theirs(waiting)) => *waiting += count,
                    _ if count > 0 => queue.push_back(Queued::Theirs(count)),
                    _ => {}
                }
            })
        })?,
    )?;
    // `used(entity)`: the entity is in use, as the SDK's entity container has it. No other
    // version of that entity's number is, as far as the core will say.
    receiving.set(
        "used",
        Function::new(ctx.clone(), |entity: f64| {
            let entity = ecs::entity(entity);
            RECEIVING.with(|receiving| {
                let receiving = &mut *receiving.borrow_mut();
                receiving.used.insert(entity as u16, (entity >> 16) as u16);
            })
        })?,
    )?;
    // `removed(entity)`: the entity is no longer in use, nor is any earlier version of it
    receiving.set(
        "removed",
        Function::new(ctx.clone(), |entity: f64| {
            let entity = ecs::entity(entity);
            RECEIVING.with(|receiving| {
                let receiving = &mut *receiving.borrow_mut();
                let used = &mut receiving.used;
                let number = entity as u16;
                if used
                    .get(&number)
                    .is_some_and(|version| *version <= (entity >> 16) as u16)
                {
                    used.remove(&number);
                }
            })
        })?,
    )?;
    receiving.set("next", Function::new(ctx.clone(), next)?)?;
    // `counts()`: how many messages the core has dealt with itself, how many times it has
    // handed messages back, of the values of those it dealt with, how many it made itself
    // and how many it had the SDK's decoder make, and how many messages it handed back for
    // failing to apply them. For tests.
    receiving.set(
        "counts",
        Function::new(ctx.clone(), || {
            RECEIVING.with(|receiving| {
                let receiving = receiving.borrow();
                vec![
                    receiving.dealt,
                    receiving.handed_back,
                    receiving.made,
                    receiving.made_by_sdk,
                    receiving.failed,
                ]
            })
        })?,
    )?;
    Ok(receiving)
}

/// MEASUREMENT ONLY (design document 7.36, step 0): what the engine sends, counted as `next`
/// goes through it, and logged every three hundred ticks as `received: ...`, a tick's worth:
/// how many messages and bytes, how many the core dealt with itself and how many times it
/// handed messages back to the SDK, and the eight components with the most messages, by number.
#[cfg(feature = "count-received")]
mod counted {
    use std::collections::HashMap;

    use super::Shape;

    const TICKS: u32 = 300;

    #[derive(Default)]
    pub(super) struct Counted {
        ticks: u32,
        messages: u32,
        bytes: usize,
        handed_back: u32,
        // by the kind of message, 0 for one that is not laid out as any
        kinds: [u32; 8],
        // by component: puts and deletes, and appended values
        components: HashMap<u32, (u32, u32)>,
    }

    impl Counted {
        pub(super) fn message(&mut self, bytes: &[u8], at: usize, shape: &Shape) {
            let word = |offset: usize| -> u32 {
                bytes.get(at + offset..at + offset + 4).map_or(0, |word| {
                    u32::from_le_bytes([word[0], word[1], word[2], word[3]])
                })
            };
            self.messages += 1;
            match shape {
                Shape::Component {
                    component, length, ..
                } => {
                    self.bytes += length;
                    self.kinds[(word(4) as usize).min(7)] += 1;
                    self.components.entry(*component).or_default().0 += 1;
                }
                Shape::Other(length) => {
                    self.bytes += length;
                    self.kinds[(word(4) as usize).min(7)] += 1;
                    if word(4) == super::APPEND_VALUE {
                        self.components.entry(word(12)).or_default().1 += 1;
                    }
                }
                Shape::Rest | Shape::End => {
                    self.bytes += bytes.len().saturating_sub(at);
                    self.kinds[0] += 1;
                }
            }
        }

        pub(super) fn handed_back(&mut self) {
            self.handed_back += 1;
        }

        pub(super) fn tick(&mut self) {
            self.ticks += 1;
            if self.ticks < TICKS {
                return;
            }
            let a_tick = |count: u32| f64::from(count) / f64::from(TICKS);
            let mut components: Vec<_> = self.components.iter().collect();
            components
                .sort_by_key(|(id, (puts, appends))| (std::cmp::Reverse(puts + appends), **id));
            let components: Vec<_> = components
                .iter()
                .take(8)
                .map(|(id, (puts, appends))| {
                    format!(
                        "{id}: {:.2} + {:.2} appended",
                        a_tick(*puts),
                        a_tick(*appends)
                    )
                })
                .collect();
            let line = format!(
                "received: a tick {:.2} messages, {:.0} bytes, handed back {:.2} times; puts {:.2}, \
                 deletes {:.2}, entity deletes {:.2}, appended {:.2}, other {:.2}; by component {}",
                a_tick(self.messages),
                self.bytes as f64 / f64::from(TICKS),
                a_tick(self.handed_back),
                a_tick(self.kinds[1]),
                a_tick(self.kinds[2]),
                a_tick(self.kinds[3]),
                a_tick(self.kinds[4]),
                a_tick(self.kinds[0] + self.kinds[5] + self.kinds[6] + self.kinds[7]),
                components.join(" | "),
            );
            unsafe { crate::log(0, line.as_ptr(), line.len()) };
            *self = Self::default();
        }
    }
}
