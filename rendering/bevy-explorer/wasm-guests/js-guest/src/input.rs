//! The pointer results a scene is sent, counted as they arrive (`NativeInput` in `@dcl/ecs`,
//! `input` on the native core).
//!
//! The SDK keeps the results and answers every question about them. Nearly every question a
//! scene or the SDK's own pointer events ask, every tick, is about an entity that has had no
//! result this frame, and the SDK answers it by copying and searching the entity's whole list.
//! What is kept here is enough to say "nothing that could match has arrived" without looking:
//! for each entity, the button and state of each result whose timestamp is past the one an
//! input system's last frame ended at. Anything else, the SDK's own code runs as it always has.
//!
//! So every answer from here errs one way. "It may" costs the SDK a search it would have made
//! anyway; "it cannot" has to be exactly right. Where that is in doubt (a result that is not
//! made of numbers, more results in a frame than are kept, a question that is not made of
//! numbers) the answer is "it may".
//!
//! A scene can have more than one input system and more than one pointer-event system: the
//! asset packs the Creator Hub adds to a scene make their own of each beside the SDK's. Each
//! input system has a frame of its own and each pointer-event system its own place in the list
//! of deleted entities, and each says which it is when it asks (`asks`).

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
};

use rquickjs::{function::Opt, Array, Ctx, IntoJs, Object, Result, Value};

/// The most results kept. A player makes a handful a tick; past this the answers are "it may"
/// until the frames have moved past what was left out.
const MOST: usize = 1024;

/// The most deleted entities kept for the pointer-event systems, which take them every tick:
/// as many as there are entity numbers, so a system that is running never misses one.
const MOST_DELETED: usize = 1 << 16;

struct Recent {
    button: f64,
    state: f64,
    timestamp: f64,
}

enum Asker {
    /// An input system, and the timestamp its last frame ended at.
    Input { previous: f64 },
    /// A pointer-event system: how many deletions there had been when it last asked, and
    /// whether there have been any since that the list does not name.
    Pointers { taken: u64, unnamed: bool },
}

#[derive(Default)]
struct Input {
    askers: Vec<Asker>,
    // by entity, the results that arrived with a timestamp past `floor`
    recent: HashMap<u32, Vec<Recent>>,
    kept: usize,
    // No result at or before this is in `recent`: it is behind the frame of every input system
    // that has kept up. One that has not (a new one, whose first frame is everything there has
    // ever been) is answered "it may" until its frames reach here. It only ever rises.
    floor: f64,
    // the latest timestamp of a result left out of `recent` for want of room
    left_out: f64,
    // how many results have been appended, ever
    appended: f64,
    // a result arrived whose button, state or timestamp is not a number, or a frame ended at
    // a timestamp that is not one: nothing is known of results from then on
    unknown: bool,
    // the entities deleted that some pointer-event system has yet to take, and how many were
    // deleted before the first of them
    deleted: VecDeque<u32>,
    deleted_before: u64,
}

thread_local! {
    static INPUT: RefCell<Input> = RefCell::default();
}

// No JavaScript runs while the input is borrowed: every function here reads what it was
// handed first.
fn with<T>(with: impl FnOnce(&mut Input) -> T) -> T {
    INPUT.with(|input| with(&mut input.borrow_mut()))
}

/// A number that is one: not NaN or infinite, which compare with nothing as numbers do.
fn number(value: &Value<'_>) -> Option<f64> {
    value.as_number().filter(|number| number.is_finite())
}

/// An argument that may be left out: nothing, a number, or (the error) something else.
fn optional(value: &Opt<Value<'_>>) -> std::result::Result<Option<f64>, ()> {
    match &value.0 {
        Some(value) if !value.is_undefined() => number(value).map(Some).ok_or(()),
        _ => Ok(None),
    }
}

fn field(value: &Value<'_>, name: &str) -> Option<f64> {
    // a getter that throws is the scene's own: what it would have said is not known
    number(&value.as_object()?.get::<_, Value>(name).ok()?)
}

/// The asker of that number, if there is one.
fn index(asker: &Value<'_>) -> Option<usize> {
    let index = number(asker).filter(|index| *index >= 0.0 && index.fract() == 0.0)?;
    Some(index as usize)
}

impl Input {
    /// Where the frame of the input system `asker` begins, if `recent` has every result past
    /// it.
    fn frame_of(&self, asker: Option<usize>) -> Option<f64> {
        match self.askers.get(asker?)? {
            Asker::Input { previous } if *previous >= self.floor && *previous >= self.left_out => {
                Some(*previous)
            }
            _ => None,
        }
    }

    /// Drop what is behind every input system that has kept up.
    fn forget(&mut self) {
        let kept_up = self.askers.iter().filter_map(|asker| match asker {
            Asker::Input { previous } if *previous >= self.floor => Some(*previous),
            _ => None,
        });
        let floor = kept_up.fold(f64::INFINITY, f64::min);
        if !floor.is_finite() || floor <= self.floor {
            return;
        }
        self.floor = floor;
        self.recent.retain(|_, results| {
            results.retain(|result| result.timestamp > floor);
            !results.is_empty()
        });
        self.kept = self.recent.values().map(Vec::len).sum();
    }
}

/// `asks(kind)`: an input system (0) or a pointer-event system (1) is going to ask, and this
/// is its number to ask with.
pub fn asks<'js>(kind: Value<'js>) -> usize {
    let pointers = number(&kind) == Some(1.0);
    with(|input| {
        input.askers.push(match pointers {
            // its first frame starts from nothing, as the system's own count does
            false => Asker::Input { previous: 0.0 },
            // and it is handed every deletion still in the list
            true => Asker::Pointers {
                taken: input.deleted_before,
                unnamed: false,
            },
        });
        input.askers.len() - 1
    })
}

/// `result(entity, value)`: a value appended to `PointerEventsResult`.
pub fn result<'js>(ctx: Ctx<'js>, entity: Value<'js>, value: Value<'js>) {
    let read = (
        field(&value, "button"),
        field(&value, "state"),
        field(&value, "timestamp"),
    );
    // an error a getter raised is not this call's to pass on
    let _ = ctx.catch();
    with(|input| {
        input.appended += 1.0;
        let (Some(button), Some(state), Some(timestamp)) = read else {
            input.unknown = true;
            return;
        };
        if timestamp <= input.floor {
            // behind the frame of every input system that `recent` is kept for
            return;
        }
        if input.kept >= MOST {
            input.left_out = input.left_out.max(timestamp);
            return;
        }
        input.kept += 1;
        // an entity that is no number is asked about as one that is no number, which is
        // answered "it may" whatever is here
        let entity = crate::ecs::entity(entity.as_number().unwrap_or(0.0));
        input.recent.entry(entity).or_default().push(Recent {
            button,
            state,
            timestamp,
        });
    })
}

/// `deleted(entity)`: an entity's components have been told it is being removed, or with no
/// entity, entities were removed without that.
///
/// The entity's results stay in `recent` until the frames move on: its number here is what
/// its key was cut down to, which another key (one that is not whole) may share.
pub fn deleted<'js>(entity: Opt<Value<'js>>) {
    let entity = entity.0.as_ref().and_then(number);
    with(|input| {
        let Some(entity) = entity else {
            for asker in &mut input.askers {
                if let Asker::Pointers { unnamed, .. } = asker {
                    *unnamed = true;
                }
            }
            return;
        };
        if input.deleted.len() == MOST_DELETED {
            // whoever has yet to take the oldest is told there were some it was not given
            input.deleted.pop_front();
            input.deleted_before += 1;
        }
        input.deleted.push_back(crate::ecs::entity(entity));
    })
}

/// `frame(asker, previous)`: an input system starts a frame, of the results past `previous`.
/// Answers with how many results have ever been appended, which is what it was answered the
/// last time if there is nothing new for it to find; NaN, which is never what it was answered,
/// when that cannot be said.
pub fn frame<'js>(asker: Value<'js>, previous: Value<'js>) -> f64 {
    let (asker, told) = (index(&asker), number(&previous));
    with(|input| {
        let Some(Asker::Input { previous }) = asker.and_then(|asker| input.askers.get_mut(asker))
        else {
            return f64::NAN;
        };
        match told {
            Some(told) => *previous = told,
            None => input.unknown = true,
        }
        input.forget();
        match input.unknown {
            true => f64::NAN,
            false => input.appended,
        }
    })
}

/// `has(asker, entity, state, button)`: whether the entity may have a result of that state in
/// the input system's frame, and of that button if one is given; with no state, any result at
/// all; with no entity, whether any entity may.
pub fn has<'js>(
    asker: Value<'js>,
    entity: Opt<Value<'js>>,
    state: Opt<Value<'js>>,
    button: Opt<Value<'js>>,
) -> bool {
    let asker = index(&asker);
    let (Ok(entity), Ok(state), Ok(button)) =
        (optional(&entity), optional(&state), optional(&button))
    else {
        return true;
    };
    with(|input| {
        if input.unknown {
            return true;
        }
        let Some(from) = input.frame_of(asker) else {
            return true;
        };
        let matches = |result: &Recent| {
            result.timestamp > from
                && state.map_or(true, |state| result.state == state)
                && button.map_or(true, |button| result.button == button)
        };
        match entity {
            Some(entity) => input
                .recent
                .get(&crate::ecs::entity(entity))
                .is_some_and(|results| results.iter().any(matches)),
            None => input.recent.values().flatten().any(matches),
        }
    })
}

/// `deletions(asker)`: the entities deleted since the pointer-event system last asked. False:
/// none. True: some that cannot be named.
pub fn deletions<'js>(ctx: Ctx<'js>, asker: Value<'js>) -> Result<Value<'js>> {
    let asker = index(&asker);
    let taken = with(|input| {
        let first = input.deleted_before;
        let all = first + input.deleted.len() as u64;
        let Some(Asker::Pointers { taken, unnamed }) =
            asker.and_then(|asker| input.askers.get_mut(asker))
        else {
            return None;
        };
        // what fell off the front of the list before it was taken is not named either
        let unnamed = std::mem::take(unnamed) || *taken < first;
        let from = (*taken).max(first);
        *taken = all;
        let entities = match unnamed {
            true => Vec::new(),
            false => input
                .deleted
                .iter()
                .skip((from - first) as usize)
                .copied()
                .collect(),
        };
        // and what every pointer-event system has taken is nobody's to take
        let least = input.askers.iter().filter_map(|asker| match asker {
            Asker::Pointers { taken, .. } => Some(*taken),
            Asker::Input { .. } => None,
        });
        let gone = (least.min().unwrap_or(first).saturating_sub(first)) as usize;
        input.deleted.drain(..gone.min(input.deleted.len()));
        input.deleted_before += gone as u64;
        Some((unnamed, entities))
    });
    match taken {
        // not a pointer-event system that said it would ask: it has to look for itself
        None | Some((true, _)) => true.into_js(&ctx),
        Some((false, entities)) if entities.is_empty() => false.into_js(&ctx),
        Some((false, entities)) => {
            let array = Array::new(ctx.clone())?;
            for (index, entity) in entities.into_iter().enumerate() {
                array.set(index, entity)?;
            }
            Ok(array.into_value())
        }
    }
}

/// `deleting(asker)`: whether an entity has been deleted since the pointer-event system last
/// asked for `deletions`.
pub fn deleting<'js>(asker: Value<'js>) -> bool {
    let asker = index(&asker);
    with(|input| {
        let all = input.deleted_before + input.deleted.len() as u64;
        match asker.and_then(|asker| input.askers.get(asker)) {
            Some(Asker::Pointers { taken, unnamed }) => *unnamed || *taken < all,
            _ => true,
        }
    })
}

/// What a cooperating SDK finds as `input` on the core.
pub fn install<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    use rquickjs::Function;
    let input = Object::new(ctx.clone())?;
    input.set("asks", Function::new(ctx.clone(), asks)?)?;
    input.set("result", Function::new(ctx.clone(), result)?)?;
    input.set("deleted", Function::new(ctx.clone(), deleted)?)?;
    input.set("frame", Function::new(ctx.clone(), frame)?)?;
    input.set("has", Function::new(ctx.clone(), has)?)?;
    input.set("deletions", Function::new(ctx.clone(), deletions)?)?;
    input.set("deleting", Function::new(ctx.clone(), deleting)?)?;
    Ok(input)
}
