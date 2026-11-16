//! Which tweens a tween system has to look at (`NativeTween` in `@dcl/ecs`, `tween` on the
//! native core).
//!
//! The SDK keeps a record of every tween for `tweenSystem.tweenCompleted`, and brings it up to
//! date once a tick by going through every entity that has one: it writes the tween out as
//! bytes to see whether it is still the tween it has on record, and reads its `TweenState` to
//! see whether it has completed. A second system goes through them all again for the completed
//! ones that have a `TweenSequence`. For nearly every tween in nearly every tick both find
//! what they found the tick before.
//!
//! The record, the tweens and every decision stay with the SDK. What is kept here is enough to
//! say which entities it need not look at, because nothing it reads of them can have changed
//! since it last did: the three components are the core's to write and to receive, so it knows
//! which entities' values were marked as changed, replaced, deleted, or sent by the engine.
//!
//! So every answer from here errs one way. An entity named for nothing costs the SDK the look
//! it would have had anyway, and changes nothing, since looking twice at a tween that has not
//! changed is what the SDK does every tick today. An entity left out has to be one the look
//! would have done nothing for. Where that is in doubt (an entity that is not a whole number,
//! more changes than are kept) the answer is "all of them".
//!
//! What it cannot know is a value changed through a reference the scene kept, with nothing
//! said to the component. The engine is never sent such a change either.
//!
//! An engine can have more than one tween system (a second copy of `@dcl/ecs` in a bundle makes
//! its own), each with its own record: each says which it is when it asks (`asks`).

use std::{cell::RefCell, collections::BTreeSet};

use rquickjs::{Array, Ctx, IntoJs, Object, Result, Value};

use crate::ecs;

/// The most entities kept for a tween system that has stopped asking. Past that it is told to
/// look at every tween when it next does.
const MOST: usize = 1 << 16;

struct Asker {
    // the numbers of `Tween`, `TweenState` and `TweenSequence`
    tween: u32,
    state: u32,
    sequence: u32,
    // every tween is to be looked at: nothing is known of them yet, or changes were lost
    all: bool,
    // The system has as completed an entity the core cannot name. From then on it is told to
    // look at everything, always.
    unknown: bool,
    // the entities whose `Tween` or `TweenState` may have changed since the system last asked
    look: BTreeSet<u32>,
    // the entities the system's record has as completed
    completed: BTreeSet<u32>,
    // and those of them that have a `TweenSequence`
    acting: BTreeSet<u32>,
}

thread_local! {
    static TWEENS: RefCell<Vec<Asker>> = const { RefCell::new(Vec::new()) };
}

/// The asker of that number, if there is one.
fn index(asker: &Value<'_>) -> Option<usize> {
    let index = ecs::exact(asker)? as usize;
    TWEENS.with(|tweens| (index < tweens.borrow().len()).then_some(index))
}

/// Whether a `TweenState` the engine sent may be one the tween systems have to hear of.
///
/// All they make of a state is whether its `state` is "completed". A tween that is moving is
/// sent a state every frame, to say how far it has got, and none of those is anything to them:
/// to look at every moving tween in every tick for that would be to look at them all. So a
/// state that can be read here, in the two ways an engine writes one, and is not "completed",
/// is no news. Anything else is: one taken away, and any bytes that are not plainly a state.
fn may_complete(bytes: Option<&[u8]>) -> bool {
    const COMPLETED: u8 = 1;
    let Some(mut bytes) = bytes else {
        return true;
    };
    let mut state = 0;
    while !bytes.is_empty() {
        bytes = match bytes {
            // `state`: a number of one byte
            [0x08, value, rest @ ..] if *value < 0x80 => {
                state = *value;
                rest
            }
            // `current_time`: a float
            [0x15, _, _, _, _, rest @ ..] => rest,
            _ => return true,
        };
    }
    state == COMPLETED
}

/// Take the entities whose tween or state may have changed since any tween system last asked,
/// and give them to every one that reads those components.
fn gather_tweens(ctx: &Ctx<'_>, tween: u32, state: u32) -> Result<()> {
    let touched = [ecs::touched(ctx, tween)?, ecs::touched(ctx, state)?];
    TWEENS.with(|tweens| {
        let mut tweens = tweens.borrow_mut();
        let reading = tweens
            .iter_mut()
            .filter(|asker| asker.tween == tween && asker.state == state);
        for asker in reading {
            for touched in &touched {
                asker.look.extend(touched.entities.iter().copied());
                asker.all |= touched.unnamed;
            }
            if asker.look.len() > MOST {
                asker.all = true;
            }
            if asker.all {
                asker.look.clear();
            }
        }
    });
    Ok(())
}

/// Take the entities whose sequence may have come or gone since any tween system last asked,
/// and put right which of each system's completed entities have one.
fn gather_sequences(ctx: &Ctx<'_>, sequence: u32) -> Result<()> {
    let touched = ecs::touched(ctx, sequence)?;
    if touched.entities.is_empty() && !touched.unnamed {
        return Ok(());
    }
    // Which of the entities whose sequence changed have one now. Only an entity some tween
    // system has as completed is anything to it, and a scene that writes its sequences every
    // tick has few of those.
    let completed = |entity: &u32| {
        TWEENS.with(|tweens| {
            let tweens = tweens.borrow();
            let mut reading = tweens.iter().filter(|asker| asker.sequence == sequence);
            reading.any(|asker| asker.completed.contains(entity))
        })
    };
    let mut with_sequence = Vec::new();
    for entity in touched.entities.iter().filter(|entity| completed(entity)) {
        with_sequence.push((*entity, ecs::has(ctx, sequence, *entity)?));
    }
    // and, where the changes cannot be named, which of the completed ones do
    let mut recounted = Vec::new();
    if touched.unnamed {
        let completed = TWEENS.with(|tweens| {
            let tweens = tweens.borrow();
            let reading = tweens.iter().filter(|asker| asker.sequence == sequence);
            reading
                .flat_map(|asker| asker.completed.iter().copied())
                .collect::<BTreeSet<_>>()
        });
        for entity in completed {
            if ecs::has(ctx, sequence, entity)? {
                recounted.push(entity);
            }
        }
    }
    TWEENS.with(|tweens| {
        let mut tweens = tweens.borrow_mut();
        for asker in tweens.iter_mut().filter(|asker| asker.sequence == sequence) {
            if touched.unnamed {
                asker.acting = recounted
                    .iter()
                    .copied()
                    .filter(|entity| asker.completed.contains(entity))
                    .collect();
            }
            for (entity, has) in &with_sequence {
                match *has && asker.completed.contains(entity) {
                    true => asker.acting.insert(*entity),
                    false => asker.acting.remove(entity),
                };
            }
        }
    });
    Ok(())
}

fn components(asker: usize) -> (u32, u32, u32) {
    TWEENS.with(|tweens| {
        let asker = &tweens.borrow()[asker];
        (asker.tween, asker.state, asker.sequence)
    })
}

fn entities<'js>(ctx: &Ctx<'js>, entities: impl Iterator<Item = u32>) -> Result<Value<'js>> {
    let array = Array::new(ctx.clone())?;
    for (index, entity) in entities.enumerate() {
        array.set(index, entity)?;
    }
    Ok(array.into_value())
}

/// `asks(tween, state, sequence)`: a tween system is going to ask, and those are the numbers of
/// the three components it reads. Its number to ask with, or nothing if the core has not taken
/// all three.
pub fn asks<'js>(tween: Value<'js>, state: Value<'js>, sequence: Value<'js>) -> Option<usize> {
    let (tween, state, sequence) = (
        ecs::exact(&tween)?,
        ecs::exact(&state)?,
        ecs::exact(&sequence)?,
    );
    let taken = ecs::watch(tween, |_| true)
        && ecs::watch(state, may_complete)
        && ecs::watch(sequence, |_| true);
    if !taken {
        return None;
    }
    TWEENS.with(|tweens| {
        let mut tweens = tweens.borrow_mut();
        tweens.push(Asker {
            tween,
            state,
            sequence,
            // its record is empty, or is not the core's to know
            all: true,
            unknown: false,
            look: BTreeSet::new(),
            completed: BTreeSet::new(),
            acting: BTreeSet::new(),
        });
        Some(tweens.len() - 1)
    })
}

/// `look(asker)`: the entities whose `Tween` or `TweenState` may have changed since the tween
/// system last asked. False: none. True: any may have.
pub fn look<'js>(ctx: Ctx<'js>, asker: Value<'js>) -> Result<Value<'js>> {
    let Some(asker) = index(&asker) else {
        // not a tween system that said it would ask: it has to look for itself
        return true.into_js(&ctx);
    };
    let (tween, state, _) = components(asker);
    gather_tweens(&ctx, tween, state)?;
    let look = TWEENS.with(|tweens| {
        let asker = &mut tweens.borrow_mut()[asker];
        let all = std::mem::take(&mut asker.all) || asker.unknown;
        let look = std::mem::take(&mut asker.look);
        (!all).then_some(look)
    });
    match look {
        None => true.into_js(&ctx),
        Some(look) if look.is_empty() => false.into_js(&ctx),
        Some(look) => entities(&ctx, look.into_iter()),
    }
}

/// `completed(asker, entity, completed)`: the tween system's record of the entity now says its
/// tween has completed, or no longer says so.
pub fn completed<'js>(
    ctx: Ctx<'js>,
    asker: Value<'js>,
    entity: Value<'js>,
    completed: Value<'js>,
) -> Result<()> {
    let Some(asker) = index(&asker) else {
        return Ok(());
    };
    let completed = completed.as_bool() == Some(true);
    let Some(entity) = ecs::exact(&entity) else {
        // an entity under a name that is no number: whether it has a sequence is the SDK's to
        // find out, every tick
        TWEENS.with(|tweens| tweens.borrow_mut()[asker].unknown = true);
        return Ok(());
    };
    let (_, _, sequence) = components(asker);
    let acting = completed && ecs::has(&ctx, sequence, entity)?;
    TWEENS.with(|tweens| {
        let asker = &mut tweens.borrow_mut()[asker];
        match completed {
            true => asker.completed.insert(entity),
            false => asker.completed.remove(&entity),
        };
        match acting {
            true => asker.acting.insert(entity),
            false => asker.acting.remove(&entity),
        };
    });
    Ok(())
}

/// `sequences(asker)`: the entities the tween system has as completed that have a
/// `TweenSequence`. False: none. True: the core cannot say.
pub fn sequences<'js>(ctx: Ctx<'js>, asker: Value<'js>) -> Result<Value<'js>> {
    let Some(asker) = index(&asker) else {
        return true.into_js(&ctx);
    };
    let (_, _, sequence) = components(asker);
    gather_sequences(&ctx, sequence)?;
    let acting = TWEENS.with(|tweens| {
        let asker = &tweens.borrow()[asker];
        match asker.unknown {
            true => None,
            false => Some(asker.acting.iter().copied().collect::<Vec<_>>()),
        }
    });
    match acting {
        None => true.into_js(&ctx),
        Some(acting) if acting.is_empty() => false.into_js(&ctx),
        Some(acting) => entities(&ctx, acting.into_iter()),
    }
}

/// What a cooperating SDK finds as `tween` on the core.
pub fn install<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    use rquickjs::Function;
    let tween = Object::new(ctx.clone())?;
    tween.set("asks", Function::new(ctx.clone(), asks)?)?;
    tween.set("look", Function::new(ctx.clone(), look)?)?;
    tween.set("completed", Function::new(ctx.clone(), completed)?)?;
    tween.set("sequences", Function::new(ctx.clone(), sequences)?)?;
    Ok(tween)
}
