//! The components' own collections, kept by the native core (`NativeStore` in `@dcl/ecs`,
//! `store` on the core).
//!
//! A last-write-wins component of the SDK keeps its values in a `Map` by entity and the
//! entities changed since the last tick in a `Set`, and every accessor a scene calls is
//! JavaScript over the two. Here both are tables of the core's, for every such component,
//! whether or not the core is also the one to write it as bytes (`ecs.rs`), and the accessors
//! a scene calls most (`has`, `get`, `getOrNull`, `getMutableOrNull`, `iterator`,
//! `dirtyIterator`, and the engine's `getEntitiesWith`) are functions of the core's over them.
//!
//! Nothing a scene can see is to change. So a table is what a `Map` is: its entries are in the
//! order they were first set in, an entry deleted and set again is at the end, and something
//! that is going through it when it changes reaches what was added and not what was taken
//! away. A value is the JavaScript value the SDK stored, kept and handed back, never copied or
//! read here. `get` answers with the SDK's own copy of it, made by the SDK's own function. A
//! key that is not an entity (a string, a fraction, `undefined`: a scene can get one past the
//! typings) is kept apart from every other, as a `Map` keeps it.
//!
//! The SDK's code for everything else (`create`, `deleteFrom`, writing a component the core
//! cannot write, receiving) runs as it is over `data` and `dirty` below, which are those tables
//! with a `Map`'s and a `Set`'s methods, as far as the SDK calls them.
//!
//! The core is never borrowed while JavaScript runs. Copying a value can run a scene's getter,
//! which can call any of these.

use std::{
    cell::Cell,
    collections::HashMap,
    ffi::{c_int, CStr},
    hash::{BuildHasherDefault, Hash, Hasher},
    rc::{Rc, Weak},
};

use rquickjs::{qjs, Array, Ctx, Function, Object, Result, Value};

use crate::ecs::{self, with, Component, Core};

/// A JavaScript value as the interpreter has it. One that is kept is owned: counted when it
/// was taken, and freed when it goes.
pub(crate) type Raw = qjs::JSValue;
pub(crate) type Context = *mut qjs::JSContext;

/// What a table has a value under: an entity, or the number the core gave a key that is not
/// one (`Odd`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Key(u64);

const ODD: u64 = 1 << 32;

impl Key {
    pub(crate) fn entity(entity: u32) -> Self {
        Self(u64::from(entity))
    }

    fn odd(id: u32) -> Self {
        Self(ODD | u64::from(id))
    }

    /// The entity it is, when it is one.
    pub(crate) fn as_entity(self) -> Option<u32> {
        (self.0 < ODD).then_some(self.0 as u32)
    }

    fn as_odd(self) -> Option<u32> {
        (self.0 >= ODD).then_some(self.0 as u32)
    }
}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.0)
    }
}

/// A hash for keys that are numbers already: entities, and pointers.
#[derive(Default)]
pub(crate) struct Mixed(u64);

impl Hasher for Mixed {
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn write_u64(&mut self, value: u64) {
        let mixed = value.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = mixed ^ (mixed >> 32);
    }

    fn write_u32(&mut self, value: u32) {
        self.write_u64(u64::from(value))
    }

    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64)
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

pub(crate) type Mix = BuildHasherDefault<Mixed>;

/// Where something that is going through a table has got to.
pub(crate) type Cursor = Rc<Cell<u32>>;

/// A `Map`, or with no values a `Set`: entries in the order they were added, and a place in
/// that order for whatever is going through them (`cursor`) that holds while entries come and
/// go.
pub(crate) struct Ordered<V> {
    // an entry that was removed leaves its slot empty, until there are enough of those to be
    // worth closing up
    slots: Vec<Option<(Key, V)>>,
    index: HashMap<Key, u32, Mix>,
    // the places of whatever is going through the entries, which move when the slots close up
    cursors: Vec<Weak<Cell<u32>>>,
    // how many cursors there may be before those that are done with are looked for
    prune_at: usize,
    // how many of the keys are not entities
    odd: u32,
}

impl<V: Copy> Ordered<V> {
    pub(crate) fn new() -> Self {
        Self {
            slots: Vec::new(),
            index: HashMap::default(),
            cursors: Vec::new(),
            prune_at: 16,
            odd: 0,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    pub(crate) fn contains(&self, key: Key) -> bool {
        self.index.contains_key(&key)
    }

    pub(crate) fn get(&self, key: Key) -> Option<V> {
        let at = *self.index.get(&key)?;
        self.slots[at as usize].map(|(_, value)| value)
    }

    /// `Map.set`: a key that is there keeps its place and has a new value, and the old one is
    /// the answer; any other goes at the end.
    pub(crate) fn insert(&mut self, key: Key, value: V) -> Option<V> {
        if let Some(at) = self.index.get(&key) {
            let slot = self.slots[*at as usize].as_mut()?;
            return Some(std::mem::replace(&mut slot.1, value));
        }
        self.index.insert(key, self.slots.len() as u32);
        self.slots.push(Some((key, value)));
        self.odd += u32::from(key.as_odd().is_some());
        None
    }

    /// `Map.delete`: the value that was there.
    pub(crate) fn remove(&mut self, key: Key) -> Option<V> {
        let at = self.index.remove(&key)?;
        let (_, value) = self.slots[at as usize].take()?;
        self.odd -= u32::from(key.as_odd().is_some());
        let empty = self.slots.len() - self.index.len();
        if empty >= 32 && empty > self.index.len() {
            self.close_up();
        }
        Some(value)
    }

    /// Take the empty slots out. Whatever is going through the entries is where it was: before
    /// the same entry, counted in those that are left.
    fn close_up(&mut self) {
        self.cursors.retain(|cursor| cursor.strong_count() > 0);
        if !self.cursors.is_empty() {
            let mut before = Vec::with_capacity(self.slots.len() + 1);
            let mut kept = 0;
            for slot in &self.slots {
                before.push(kept);
                kept += u32::from(slot.is_some());
            }
            before.push(kept);
            for cursor in self.cursors.iter().filter_map(Weak::upgrade) {
                cursor.set(before[(cursor.get() as usize).min(self.slots.len())]);
            }
        }
        self.slots.retain(Option::is_some);
        for (at, slot) in self.slots.iter().enumerate() {
            if let Some((key, _)) = slot {
                self.index.insert(*key, at as u32);
            }
        }
    }

    /// `Set.clear`. Whatever is going through the entries goes on to those added from now on.
    /// The answer is the keys it had that are not entities.
    pub(crate) fn clear(&mut self) -> Vec<Key> {
        let odd = match self.odd {
            0 => Vec::new(),
            _ => self.keys().filter(|key| key.as_odd().is_some()).collect(),
        };
        self.slots.clear();
        self.index.clear();
        self.odd = 0;
        self.cursors.retain(|cursor| cursor.strong_count() > 0);
        for cursor in self.cursors.iter().filter_map(Weak::upgrade) {
            cursor.set(0);
        }
        odd
    }

    /// The keys, in order.
    pub(crate) fn keys(&self) -> impl Iterator<Item = Key> + '_ {
        self.slots.iter().flatten().map(|(key, _)| *key)
    }

    /// A place to go through the entries from, at the first of them.
    pub(crate) fn cursor(&mut self) -> Cursor {
        if self.cursors.len() >= self.prune_at {
            self.cursors.retain(|cursor| cursor.strong_count() > 0);
            self.prune_at = (self.cursors.len() * 2).max(16);
        }
        let cursor = Rc::new(Cell::new(0));
        self.cursors.push(Rc::downgrade(&cursor));
        cursor
    }

    /// The entry at the cursor, which moves past it: as a `Map`'s iterator steps, so one added
    /// since it was last asked is reached and one removed is not.
    pub(crate) fn next(&self, cursor: &Cell<u32>) -> Option<(Key, V)> {
        let mut at = cursor.get() as usize;
        while at < self.slots.len() {
            let slot = self.slots[at];
            at += 1;
            if slot.is_some() {
                cursor.set(at as u32);
                return slot;
            }
        }
        cursor.set(at as u32);
        None
    }
}

/// The keys that are not entities, each under a number for as long as any table has it. Which
/// number a key has is a `Map` of the interpreter's own (`Js::ids`), so two keys are the same
/// key exactly when a `Map` says so.
#[derive(Default)]
pub(crate) struct Odd {
    // by number: the key as the scene gave it, and how many tables have it
    keys: HashMap<u32, (Raw, u32), Mix>,
    last: u32,
}

impl Core {
    /// A table has `key` that did not.
    pub(crate) fn kept(&mut self, key: Key) {
        let entry = key.as_odd().and_then(|id| self.odd.keys.get_mut(&id));
        if let Some((_, tables)) = entry {
            *tables += 1;
        }
    }

    /// A table no longer has `key`. When none has, the answer is the key as the scene gave it,
    /// for `forget` once the core is no longer borrowed.
    pub(crate) fn dropped(&mut self, key: Key) -> Option<Raw> {
        let id = key.as_odd()?;
        let (_, tables) = self.odd.keys.get_mut(&id)?;
        *tables = tables.saturating_sub(1);
        if *tables > 0 {
            return None;
        }
        self.odd.keys.remove(&id).map(|(raw, _)| raw)
    }

    /// The JavaScript value a key is, for the caller to keep or to free.
    pub(crate) unsafe fn key_value(&self, ctx: Context, key: Key) -> Raw {
        match (key.as_entity(), key.as_odd()) {
            (Some(entity), _) => qjs::JS_NewFloat64(f64::from(entity)),
            (None, Some(id)) => match self.odd.keys.get(&id) {
                Some((raw, _)) => qjs::JS_DupValue(ctx, *raw),
                None => qjs::JS_UNDEFINED,
            },
            (None, None) => qjs::JS_UNDEFINED,
        }
    }
}

/// What this module keeps of the interpreter.
struct Js {
    // the class of the iterators below, and the class of a plain object
    class: qjs::JSClassID,
    plain: qjs::JSClassID,
    // what `get` answers with for an entity that has no value in the table
    absent: Raw,
    // a `Map` of the core's own, from each odd key to its number, and `Map.prototype`'s
    // functions as they were before any scene ran
    ids: Raw,
    map_get: Raw,
    map_set: Raw,
    map_delete: Raw,
    // the global object, and `Object`, `Object.freeze`, `Array` and `Array.isArray` as they
    // were before any scene ran, with the name each is under
    global: Raw,
    builtins: [Raw; 4],
    names: [qjs::JSAtom; 4],
    // `Symbol.iterator`, and names
    iterator_symbol: qjs::JSAtom,
    value: qjs::JSAtom,
    done: qjs::JSAtom,
    get: qjs::JSAtom,
    has: qjs::JSAtom,
    iterator: qjs::JSAtom,
}

thread_local! {
    // made once, as the core is installed, and kept for as long as the interpreter is
    static JS: Cell<Option<&'static Js>> = const { Cell::new(None) };
}

fn js() -> &'static Js {
    JS.with(|js| js.get().expect("the store is installed with the core"))
}

unsafe fn tag(value: Raw) -> i32 {
    qjs::JS_VALUE_GET_TAG(value)
}

/// The entity a value is, when it is one as it stands: a whole number of thirty-two bits. (A
/// `Map` has -0 under 0, and so has this.)
pub(crate) unsafe fn entity_of(value: Raw) -> Option<u32> {
    let tag = tag(value);
    if tag == qjs::JS_TAG_INT {
        let number = qjs::JS_VALUE_GET_INT(value);
        return (number >= 0).then_some(number as u32);
    }
    if !qjs::JS_TAG_IS_FLOAT64(tag) {
        return None;
    }
    let number = qjs::JS_VALUE_GET_FLOAT64(value);
    let whole = number >= 0.0 && number <= f64::from(u32::MAX) && number.fract() == 0.0;
    whole.then_some(number as u32)
}

/// The key a value is, if any table has it.
pub(crate) unsafe fn key_of(ctx: Context, value: Raw) -> Option<Key> {
    if let Some(entity) = entity_of(value) {
        return Some(Key::entity(entity));
    }
    // (`Map.get` on a `Map` of the core's own: nothing of a scene's runs, and nothing throws)
    let js = js();
    let mut value = value;
    let id = qjs::JS_Call(ctx, js.map_get, js.ids, 1, &mut value);
    (tag(id) == qjs::JS_TAG_INT).then(|| Key::odd(qjs::JS_VALUE_GET_INT(id) as u32))
}

/// The key a value is, for a table that is about to have it.
unsafe fn key_for(ctx: Context, value: Raw) -> Key {
    if let Some(key) = key_of(ctx, value) {
        return key;
    }
    let id = with(|core| {
        core.odd.last = core.odd.last.wrapping_add(1) & (i32::MAX as u32);
        let kept = (qjs::JS_DupValue(ctx, value), 0);
        core.odd.keys.insert(core.odd.last, kept);
        core.odd.last
    });
    let js = js();
    let mut arguments = [value, qjs::JS_MKVAL(qjs::JS_TAG_INT, id as i32)];
    let answer = qjs::JS_Call(ctx, js.map_set, js.ids, 2, arguments.as_mut_ptr());
    qjs::JS_FreeValue(ctx, answer);
    Key::odd(id)
}

/// Forget keys that no table has any more: what `Core::dropped` answered with.
pub(crate) unsafe fn forget(ctx: Context, keys: impl IntoIterator<Item = Raw>) {
    for mut key in keys {
        let js = js();
        let answer = qjs::JS_Call(ctx, js.map_delete, js.ids, 1, &mut key);
        qjs::JS_FreeValue(ctx, answer);
        qjs::JS_FreeValue(ctx, key);
    }
}

unsafe fn argument(argc: c_int, argv: *mut Raw, at: usize) -> Raw {
    match (at as c_int) < argc {
        true => *argv.add(at),
        false => qjs::JS_UNDEFINED,
    }
}

fn boolean(value: bool) -> Raw {
    match value {
        true => qjs::JS_TRUE,
        false => qjs::JS_FALSE,
    }
}

impl Component {
    /// Whether the entity has a value: one the SDK stored, or one the core holds as bytes (a
    /// user interface's).
    fn has(&self, key: Key) -> bool {
        self.values.contains(key) || self.holds(key)
    }

    fn holds(&self, key: Key) -> bool {
        let (Some(entity), Some(sent)) = (key.as_entity(), &self.sent) else {
            return false;
        };
        sent.holds(entity)
    }
}

/// `data.set(key, value)`.
pub(crate) unsafe fn set(ctx: Context, table: usize, key: Raw, value: Raw) {
    let key = key_for(ctx, key);
    let value = qjs::JS_DupValue(ctx, value);
    let replaced = with(|core| {
        let replaced = core.components[table].values.insert(key, value);
        if replaced.is_none() {
            core.kept(key);
        }
        replaced
    });
    if let Some(replaced) = replaced {
        qjs::JS_FreeValue(ctx, replaced);
    }
}

/// `dirty.add(key)`, or `resend.add(key)`.
unsafe fn add(ctx: Context, table: usize, key: Raw, resend: bool) {
    let key = key_for(ctx, key);
    with(|core| {
        let component = &mut core.components[table];
        let set = match resend {
            true => &mut component.resend,
            false => &mut component.dirty,
        };
        if set.insert(key, ()).is_none() {
            core.kept(key);
        }
    });
}

/// The copy of a value that `get` hands a scene, as the SDK makes it (`deepReadonly`): a value
/// that is not an object is itself, and an object is copied one level deep and frozen. A plain
/// object is copied here (`frozen`); anything else that is an object (a list, a proxy) is the
/// SDK's own function's to copy. Takes `value`, which is the one kept at `of`.
unsafe fn copied(ctx: Context, value: Raw, copy: Raw, of: (usize, Key)) -> Raw {
    if tag(value) != qjs::JS_TAG_OBJECT {
        return value;
    }
    let copied = match qjs::JS_GetClassID(value) == js().plain && builtins_are_intact(ctx) {
        true => crate::copies::reused(ctx, of, value),
        false => {
            let mut argument = value;
            qjs::JS_Call(ctx, copy, qjs::JS_UNDEFINED, 1, &mut argument)
        }
    };
    qjs::JS_FreeValue(ctx, value);
    copied
}

/// Whether what the SDK's copy calls is still what the interpreter started with. A scene can
/// put functions of its own in the place of `Object.freeze` and `Array.isArray`, or objects
/// of its own in the place of `Object` and `Array`, and the SDK's copy then calls those: so
/// then the copy is the SDK's to make.
unsafe fn builtins_are_intact(ctx: Context) -> bool {
    let js = js();
    let is = |of: Raw, name: qjs::JSAtom, what: Raw| {
        let found = qjs::JS_GetProperty(ctx, of, name);
        qjs::JS_FreeValue(ctx, found);
        found == what
    };
    is(js.global, js.names[0], js.builtins[0])
        && is(js.builtins[0], js.names[1], js.builtins[1])
        && is(js.global, js.names[2], js.builtins[2])
        && is(js.builtins[2], js.names[3], js.builtins[3])
}

/// `Object.freeze({ ...value })` of a plain object, as the interpreter does the two: the
/// object's own enumerable fields, names and symbols, each read in turn (which is where a
/// getter runs) and put in a new object. The new object's fields are made as a frozen
/// object's are to begin with, and it is closed to more, in place of freezing it afterwards.
pub(crate) unsafe fn frozen(ctx: Context, value: Raw) -> Raw {
    let mut names = std::ptr::null_mut();
    let mut count = 0;
    let which = qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_SYMBOL_MASK | qjs::JS_GPN_ENUM_ONLY;
    if qjs::JS_GetOwnPropertyNames(ctx, &mut names, &mut count, value, which as c_int) < 0 {
        return qjs::JS_EXCEPTION;
    }
    let copy = qjs::JS_NewObject(ctx);
    let mut failed = qjs::JS_IsException(copy);
    for at in 0..count as usize {
        if failed {
            break;
        }
        let name = (*names.add(at)).atom;
        let field = qjs::JS_GetProperty(ctx, value, name);
        let flags = qjs::JS_PROP_ENUMERABLE as c_int;
        failed = qjs::JS_IsException(field)
            || qjs::JS_DefinePropertyValue(ctx, copy, name, field, flags) < 0;
    }
    qjs::JS_FreePropertyEnum(ctx, names, count);
    if failed || qjs::JS_PreventExtensions(ctx, copy) < 0 {
        qjs::JS_FreeValue(ctx, copy);
        return qjs::JS_EXCEPTION;
    }
    copy
}

/// The value the table has for the key that is the first argument, counted for the caller,
/// the component's `copy`, and the key.
unsafe fn stored(
    ctx: Context,
    argc: c_int,
    argv: *mut Raw,
    table: c_int,
) -> Option<(Raw, Raw, Key)> {
    let key = key_of(ctx, argument(argc, argv, 0))?;
    with(|core| {
        let component = &core.components[table as usize];
        let value = component.values.get(key)?;
        Some((qjs::JS_DupValue(ctx, value), component.copy, key))
    })
}

/// `has(entity)`.
unsafe extern "C" fn has(ctx: Context, _: Raw, argc: c_int, argv: *mut Raw, table: c_int) -> Raw {
    let Some(key) = key_of(ctx, argument(argc, argv, 0)) else {
        return qjs::JS_FALSE;
    };
    boolean(with(|core| core.components[table as usize].has(key)))
}

/// `get(entity)`: the SDK's copy of the value, or `absent`, when what to do is the SDK's to
/// say (a value the core holds as bytes; the error).
unsafe extern "C" fn get(ctx: Context, _: Raw, argc: c_int, argv: *mut Raw, table: c_int) -> Raw {
    match stored(ctx, argc, argv, table) {
        Some((value, copy, key)) => copied(ctx, value, copy, (table as usize, key)),
        None => qjs::JS_DupValue(ctx, js().absent),
    }
}

/// `getOrNull(entity)`: as `get`, and null for an entity with no value anywhere.
unsafe extern "C" fn get_or_null(
    ctx: Context,
    _: Raw,
    argc: c_int,
    argv: *mut Raw,
    table: c_int,
) -> Raw {
    if let Some((value, copy, key)) = stored(ctx, argc, argv, table) {
        return copied(ctx, value, copy, (table as usize, key));
    }
    let held = key_of(ctx, argument(argc, argv, 0))
        .is_some_and(|key| with(|core| core.components[table as usize].holds(key)));
    match held {
        true => qjs::JS_DupValue(ctx, js().absent),
        false => qjs::JS_NULL,
    }
}

/// `getMutableOrNull(entity)`: the value itself, and the entity is marked as changed.
unsafe extern "C" fn get_mutable_or_null(
    ctx: Context,
    _: Raw,
    argc: c_int,
    argv: *mut Raw,
    table: c_int,
) -> Raw {
    let Some(key) = key_of(ctx, argument(argc, argv, 0)) else {
        return qjs::JS_NULL;
    };
    let value = with(|core| {
        let component = &mut core.components[table as usize];
        let value = component.values.get(key)?;
        if component.dirty.insert(key, ()).is_none() {
            core.kept(key);
        }
        Some(qjs::JS_DupValue(ctx, value))
    });
    value.unwrap_or(qjs::JS_NULL)
}

/// `data.has(key)`: a `Map`'s, which knows nothing of what the core holds as bytes.
unsafe extern "C" fn data_has(
    ctx: Context,
    _: Raw,
    argc: c_int,
    argv: *mut Raw,
    table: c_int,
) -> Raw {
    let Some(key) = key_of(ctx, argument(argc, argv, 0)) else {
        return qjs::JS_FALSE;
    };
    boolean(with(|core| {
        core.components[table as usize].values.contains(key)
    }))
}

/// `data.get(key)`.
unsafe extern "C" fn data_get(
    ctx: Context,
    _: Raw,
    argc: c_int,
    argv: *mut Raw,
    table: c_int,
) -> Raw {
    match stored(ctx, argc, argv, table) {
        Some((value, ..)) => value,
        None => qjs::JS_UNDEFINED,
    }
}

/// `data.set(key, value)`.
unsafe extern "C" fn data_set(
    ctx: Context,
    _: Raw,
    argc: c_int,
    argv: *mut Raw,
    table: c_int,
) -> Raw {
    let (key, value) = (argument(argc, argv, 0), argument(argc, argv, 1));
    set(ctx, table as usize, key, value);
    qjs::JS_UNDEFINED
}

/// `data.delete(key)`.
unsafe extern "C" fn data_delete(
    ctx: Context,
    _: Raw,
    argc: c_int,
    argv: *mut Raw,
    table: c_int,
) -> Raw {
    let Some(key) = key_of(ctx, argument(argc, argv, 0)) else {
        return qjs::JS_FALSE;
    };
    boolean(remove(ctx, table as usize, key))
}

/// `data.delete(key)`, for a key some table has: whether this one had it.
pub(crate) unsafe fn remove(ctx: Context, table: usize, key: Key) -> bool {
    let removed = with(|core| {
        let component = &mut core.components[table];
        let value = component.values.remove(key)?;
        let copy = component.copies.remove(&key);
        Some((value, copy, core.dropped(key)))
    });
    let Some((value, _copy, gone)) = removed else {
        return false;
    };
    qjs::JS_FreeValue(ctx, value);
    forget(ctx, gone);
    true
}

/// `dirty.add(key)`.
unsafe extern "C" fn dirty_add(
    ctx: Context,
    _: Raw,
    argc: c_int,
    argv: *mut Raw,
    table: c_int,
) -> Raw {
    add(ctx, table as usize, argument(argc, argv, 0), false);
    qjs::JS_UNDEFINED
}

/// `resend.add(key)`.
unsafe extern "C" fn resend_add(
    ctx: Context,
    _: Raw,
    argc: c_int,
    argv: *mut Raw,
    table: c_int,
) -> Raw {
    add(ctx, table as usize, argument(argc, argv, 0), true);
    qjs::JS_UNDEFINED
}

/// `unchanged()`: whether no entity is marked as changed. For an SDK that would otherwise make
/// what it goes through the changed entities with, to find there are none.
unsafe extern "C" fn unchanged(_: Context, _: Raw, _: c_int, _: *mut Raw, table: c_int) -> Raw {
    boolean(with(|core| {
        core.components[table as usize].dirty.is_empty()
    }))
}

/// `dirty.clear()`.
unsafe extern "C" fn dirty_clear(ctx: Context, _: Raw, _: c_int, _: *mut Raw, table: c_int) -> Raw {
    let gone = with(|core| core.cleared(table as usize, false));
    forget(ctx, gone);
    qjs::JS_UNDEFINED
}

impl Core {
    /// Empty a component's changed set, or its `resend`. The answer is for `forget`.
    pub(crate) fn cleared(&mut self, table: usize, resend: bool) -> Vec<Raw> {
        let component = &mut self.components[table];
        let odd = match resend {
            true => component.resend.clear(),
            false => component.dirty.clear(),
        };
        odd.into_iter()
            .filter_map(|key| self.dropped(key))
            .collect()
    }
}

/// What an iterator goes through.
enum Kind {
    /// A component's values: `[entity, value]`, the value as it is stored.
    Entries,
    /// The entities a component has as changed.
    Changed,
    /// `getEntitiesWith`: the entities of the first component that have every other, each as
    /// `[entity, ...values]`, the values as `get` answers with them. These are the others'
    /// tables.
    Query(Box<[u16]>),
}

/// One of the core's iterators, as a scene has it: what the SDK's generators were. It is over
/// when it has reached the end once, been told to `return`, or thrown.
struct Iteration {
    kind: Kind,
    table: usize,
    // none: it is over
    cursor: Option<Cursor>,
    // it is in the middle of a step, in a scene's own code (a getter, as a value is copied)
    running: bool,
}

/// The most components a query of the core's goes through. One of more is the SDK's own.
const MOST_QUERIED: usize = 8;

unsafe fn iterate(ctx: Context, kind: Kind, table: usize) -> Raw {
    let object = qjs::JS_NewObjectClass(ctx, js().class);
    if qjs::JS_IsException(object) {
        return object;
    }
    let cursor = with(|core| {
        let component = &mut core.components[table];
        match kind {
            Kind::Changed => component.dirty.cursor(),
            Kind::Entries | Kind::Query(_) => component.values.cursor(),
        }
    });
    let iteration = Box::new(Iteration {
        kind,
        table,
        cursor: Some(cursor),
        running: false,
    });
    qjs::JS_SetOpaque(object, Box::into_raw(iteration).cast());
    object
}

/// `iterator()`, and `data[Symbol.iterator]()`.
unsafe extern "C" fn entries(ctx: Context, _: Raw, _: c_int, _: *mut Raw, table: c_int) -> Raw {
    iterate(ctx, Kind::Entries, table as usize)
}

/// `dirtyIterator()`, and `dirty[Symbol.iterator]()`.
unsafe extern "C" fn changed(ctx: Context, _: Raw, _: c_int, _: *mut Raw, table: c_int) -> Raw {
    iterate(ctx, Kind::Changed, table as usize)
}

/// The iterator `this` is, unless it is in the middle of a step: a generator that is running
/// cannot be asked for anything, and neither can this.
unsafe fn iteration(ctx: Context, this: Raw) -> std::result::Result<*mut Iteration, Raw> {
    let iteration = qjs::JS_GetOpaque(this, js().class).cast::<Iteration>();
    if iteration.is_null() {
        let message = c"not an iterator of the native core";
        return Err(qjs::JS_ThrowTypeError(ctx, message.as_ptr()));
    }
    if (*iteration).running {
        let message = c"the iterator is already running";
        return Err(qjs::JS_ThrowTypeError(ctx, message.as_ptr()));
    }
    Ok(iteration)
}

/// `next()`. The interpreter's own loops are handed the value alone (`done` says whether there
/// was one); a scene that calls it gets `{ value, done }`, which the interpreter makes.
unsafe extern "C" fn next(
    ctx: Context,
    this: Raw,
    _: c_int,
    _: *mut Raw,
    done: *mut c_int,
    _: c_int,
) -> Raw {
    *done = 1;
    let iteration = match iteration(ctx, this) {
        Ok(iteration) => iteration,
        Err(thrown) => return thrown,
    };
    let Some(cursor) = (*iteration).cursor.clone() else {
        return qjs::JS_UNDEFINED;
    };
    let table = (*iteration).table;
    let value = match &(*iteration).kind {
        Kind::Entries => {
            let entry = with(|core| {
                let (key, value) = core.components[table].values.next(&cursor)?;
                Some([core.key_value(ctx, key), qjs::JS_DupValue(ctx, value)])
            });
            entry.map(|entry| qjs::JS_NewArrayFrom(ctx, 2, entry.as_ptr()))
        }
        Kind::Changed => with(|core| {
            let (key, ()) = core.components[table].dirty.next(&cursor)?;
            Some(core.key_value(ctx, key))
        }),
        Kind::Query(others) => {
            (*iteration).running = true;
            let row = row(ctx, &cursor, table, others);
            (*iteration).running = false;
            row
        }
    };
    match value {
        Some(value) if !qjs::JS_IsException(value) => {
            *done = 0;
            value
        }
        // the end, or what a scene's getter threw: over either way
        Some(thrown) => {
            (*iteration).cursor = None;
            thrown
        }
        None => {
            (*iteration).cursor = None;
            qjs::JS_UNDEFINED
        }
    }
}

/// A query's next row, `[entity, ...values]`, or nothing at the end.
///
/// As the SDK's own does it: the next entity of the first component that every other has
/// (`has`, so a value the core holds as bytes counts), and then each component's `get` for it
/// in turn. Each value is looked up when its turn comes, because the copy before it may have
/// run a scene's getter; and one that is not in its table by then is the SDK's `get` to answer
/// for, with the bytes the core holds or its error.
unsafe fn row(ctx: Context, cursor: &Cell<u32>, first: usize, others: &[u16]) -> Option<Raw> {
    let (key, entity) = with(|core| loop {
        let (key, _) = core.components[first].values.next(cursor)?;
        let mut others = others.iter();
        if others.all(|other| core.components[usize::from(*other)].has(key)) {
            return Some((key, core.key_value(ctx, key)));
        }
    })?;
    let mut row = [qjs::JS_UNDEFINED; MOST_QUERIED + 1];
    row[0] = entity;
    let mut filled = 1;
    let tables = std::iter::once(first).chain(others.iter().map(|other| usize::from(*other)));
    for table in tables {
        let value = got(ctx, table, key, entity);
        if qjs::JS_IsException(value) {
            for value in &row[..filled] {
                qjs::JS_FreeValue(ctx, *value);
            }
            return Some(value);
        }
        row[filled] = value;
        filled += 1;
    }
    Some(qjs::JS_NewArrayFrom(ctx, filled as c_int, row.as_ptr()))
}

/// What a component's `get` answers for an entity a query has come to: the value in its table,
/// as `get` hands one out, or the SDK's `get` itself for one that is not there.
unsafe fn got(ctx: Context, table: usize, key: Key, entity: Raw) -> Raw {
    let (value, copy, get) = with(|core| {
        let component = &core.components[table];
        let value = component.values.get(key);
        (
            value.map(|value| qjs::JS_DupValue(ctx, value)),
            component.copy,
            component.own[GET],
        )
    });
    match value {
        Some(value) => copied(ctx, value, copy, (table, key)),
        None => {
            let mut entity = entity;
            qjs::JS_Call(ctx, get, qjs::JS_UNDEFINED, 1, &mut entity)
        }
    }
}

/// `return(value)`: what a loop that is left early calls. `{ value, done: true }`, and it is
/// over.
unsafe extern "C" fn finish(ctx: Context, this: Raw, argc: c_int, argv: *mut Raw) -> Raw {
    let iteration = match iteration(ctx, this) {
        Ok(iteration) => iteration,
        Err(thrown) => return thrown,
    };
    (*iteration).cursor = None;
    let js = js();
    let result = qjs::JS_NewObject(ctx);
    let value = qjs::JS_DupValue(ctx, argument(argc, argv, 0));
    let flags = qjs::JS_PROP_C_W_E as c_int;
    qjs::JS_DefinePropertyValue(ctx, result, js.value, value, flags);
    qjs::JS_DefinePropertyValue(ctx, result, js.done, qjs::JS_TRUE, flags);
    result
}

/// `throw(error)`: it is over, and the error is thrown.
unsafe extern "C" fn throw(ctx: Context, this: Raw, argc: c_int, argv: *mut Raw) -> Raw {
    let iteration = match iteration(ctx, this) {
        Ok(iteration) => iteration,
        Err(thrown) => return thrown,
    };
    (*iteration).cursor = None;
    qjs::JS_Throw(ctx, qjs::JS_DupValue(ctx, argument(argc, argv, 0)))
}

unsafe extern "C" fn finalize(_: *mut qjs::JSRuntime, iterator: Raw) {
    let iteration = qjs::JS_GetOpaque(iterator, js().class).cast::<Iteration>();
    if !iteration.is_null() {
        drop(Box::from_raw(iteration));
    }
}

// which of a component's own functions is which, in `Component::own`
const ITERATOR: usize = 0;
const HAS: usize = 1;
const GET: usize = 2;

/// What an object is, to tell one function from another.
unsafe fn identity(value: Raw) -> usize {
    match tag(value) == qjs::JS_TAG_OBJECT {
        true => qjs::JS_VALUE_GET_PTR(value) as usize,
        false => 0,
    }
}

/// The table of a component a query was given, if the query is the core's to answer: the
/// component is one whose store the core has, and what the SDK's query would call on it
/// (`iterator` on the first, `has` on the others, `get` on all) are still the functions it
/// handed over, not a scene's in their place.
///
/// Nothing of a scene's runs to find that out: a component is a plain object with those as
/// fields of its own, and one that is anything else (a proxy, a field that is a getter) is
/// left to the SDK's query, which asks it for each as it comes to need it.
unsafe fn table_of(ctx: Context, component: Raw, first: bool) -> Option<u16> {
    let js = js();
    if tag(component) != qjs::JS_TAG_OBJECT || qjs::JS_GetClassID(component) != js.plain {
        return None;
    }
    let (which, name) = match first {
        true => (ITERATOR, js.iterator),
        false => (HAS, js.has),
    };
    let functions = [field(ctx, component, js.get), field(ctx, component, name)];
    with(|core| {
        let table = *core.by_get.get(&functions[0])?;
        let own = &core.components[usize::from(table)].own;
        (identity(own[which]) == functions[1]).then_some(table)
    })
}

/// What a plain object has as a field of its own under `name`, as `identity` has it: nothing
/// (which is no object's) for a field that is not there, or is a getter.
unsafe fn field(ctx: Context, object: Raw, name: qjs::JSAtom) -> usize {
    let mut found = std::mem::zeroed::<qjs::JSPropertyDescriptor>();
    if qjs::JS_GetOwnProperty(ctx, &mut found, object, name) <= 0 {
        return 0;
    }
    // (looked at once it is freed: a function the core knows, the core keeps)
    for value in [found.value, found.getter, found.setter] {
        qjs::JS_FreeValue(ctx, value);
    }
    match found.flags as u32 & qjs::JS_PROP_GETSET {
        0 => identity(found.value),
        _ => 0,
    }
}

/// `query(components)`: `engine.getEntitiesWith(...components)` as an iterator of the core's,
/// or nothing when it is the SDK's to answer.
unsafe extern "C" fn query(ctx: Context, _: Raw, argc: c_int, argv: *mut Raw) -> Raw {
    let components = argument(argc, argv, 0);
    let mut length = 0;
    if !qjs::JS_IsArray(components) || qjs::JS_GetLength(ctx, components, &mut length) < 0 {
        return qjs::JS_UNDEFINED;
    }
    if length < 1 || length > MOST_QUERIED as i64 {
        return qjs::JS_UNDEFINED;
    }
    let mut tables = [0; MOST_QUERIED];
    for (at, slot) in tables.iter_mut().enumerate().take(length as usize) {
        let component = qjs::JS_GetPropertyUint32(ctx, components, at as u32);
        let table = table_of(ctx, component, at == 0);
        qjs::JS_FreeValue(ctx, component);
        match table {
            Some(table) => *slot = table,
            None => return qjs::JS_UNDEFINED,
        }
    }
    let others = tables[1..length as usize].into();
    iterate(ctx, Kind::Query(others), usize::from(tables[0]))
}

/// `first(component, name, value)`: the entity a loop over `query([component])` comes to
/// first whose value has `value` under `name` (`===`), or null when it comes to none: what
/// `engine.getEntityOrNullByName` looks for, with no row made for each entity on the way.
/// Nothing when that query is not the core's to answer, and the loop is the SDK's.
///
/// Each value is what the query's row would hold, read as the loop reads it: so a scene's
/// getter runs here as it would there, and what it throws is thrown.
unsafe extern "C" fn first(ctx: Context, _: Raw, argc: c_int, argv: *mut Raw) -> Raw {
    let Some(table) = table_of(ctx, argument(argc, argv, 0), true) else {
        return qjs::JS_UNDEFINED;
    };
    let table = usize::from(table);
    let name = qjs::JS_ValueToAtom(ctx, argument(argc, argv, 1));
    if name == qjs::JS_ATOM_NULL {
        return qjs::JS_EXCEPTION;
    }
    let wanted = argument(argc, argv, 2);
    let cursor = with(|core| core.components[table].values.cursor());
    let found = loop {
        let next = with(|core| {
            let (key, _) = core.components[table].values.next(&cursor)?;
            Some((key, core.key_value(ctx, key)))
        });
        let Some((key, entity)) = next else {
            break qjs::JS_NULL;
        };
        let value = got(ctx, table, key, entity);
        let held = match qjs::JS_IsException(value) {
            true => value,
            false => {
                let held = qjs::JS_GetProperty(ctx, value, name);
                qjs::JS_FreeValue(ctx, value);
                held
            }
        };
        if qjs::JS_IsException(held) {
            qjs::JS_FreeValue(ctx, entity);
            break held;
        }
        let same = qjs::JS_IsStrictEqual(ctx, held, wanted);
        qjs::JS_FreeValue(ctx, held);
        if same {
            break entity;
        }
        qjs::JS_FreeValue(ctx, entity);
    };
    qjs::JS_FreeAtom(ctx, name);
    found
}

type Generic = unsafe extern "C" fn(Context, Raw, c_int, *mut Raw) -> Raw;
type OfTable = unsafe extern "C" fn(Context, Raw, c_int, *mut Raw, c_int) -> Raw;
type Next = unsafe extern "C" fn(Context, Raw, c_int, *mut Raw, *mut c_int, c_int) -> Raw;

/// A function of a table's, which it is told by number.
unsafe fn of_table(ctx: Context, call: OfTable, name: &CStr, length: c_int, table: usize) -> Raw {
    // (the interpreter calls it as what it is: the kind says so)
    let call = std::mem::transmute::<OfTable, Generic>(call);
    let kind = qjs::JSCFunctionEnum_JS_CFUNC_generic_magic;
    qjs::JS_NewCFunction2(ctx, Some(call), name.as_ptr(), length, kind, table as c_int)
}

unsafe fn define(ctx: Context, object: Raw, name: &CStr, value: Raw) {
    let flags = qjs::JS_PROP_C_W_E as c_int;
    qjs::JS_DefinePropertyValueStr(ctx, object, name.as_ptr(), value, flags);
}

/// What the SDK is handed for a component whose store the core has taken (`NativeTable`).
unsafe fn handle(ctx: Context, table: usize, written: bool) -> Raw {
    let flags = qjs::JS_PROP_C_W_E as c_int;
    let symbol = js().iterator_symbol;
    let method = |object: Raw, name: &CStr, call: OfTable, length: c_int| {
        define(ctx, object, name, of_table(ctx, call, name, length, table));
    };

    let data = qjs::JS_NewObject(ctx);
    method(data, c"has", data_has, 1);
    method(data, c"get", data_get, 1);
    method(data, c"set", data_set, 2);
    method(data, c"delete", data_delete, 1);
    let iterator = of_table(ctx, entries, c"entries", 0, table);
    qjs::JS_DefinePropertyValue(ctx, data, symbol, iterator, flags);

    let dirty = qjs::JS_NewObject(ctx);
    method(dirty, c"add", dirty_add, 1);
    method(dirty, c"clear", dirty_clear, 0);
    let iterator = of_table(ctx, changed, c"values", 0, table);
    qjs::JS_DefinePropertyValue(ctx, dirty, symbol, iterator, flags);

    let resend = qjs::JS_NewObject(ctx);
    method(resend, c"add", resend_add, 1);

    let handle = qjs::JS_NewObject(ctx);
    define(ctx, handle, c"written", boolean(written));
    define(ctx, handle, c"data", data);
    define(ctx, handle, c"dirty", dirty);
    define(ctx, handle, c"resend", resend);
    method(handle, c"has", has, 1);
    method(handle, c"get", get, 1);
    method(handle, c"getOrNull", get_or_null, 1);
    method(handle, c"getMutableOrNull", get_mutable_or_null, 1);
    method(handle, c"iterator", entries, 0);
    method(handle, c"dirtyIterator", changed, 0);
    method(handle, c"unchanged", unchanged, 0);
    handle
}

/// `take(id, kind, data, dirty, definition, copy)`: take a component's store over.
///
/// `data` and `dirty` are the component's `Map` and `Set` as they are, whose entries are the
/// tables' from now on, in their order. `kind` is `'transform'` or the name of the
/// component's protobuf message, when the core may also be the one to write it. `definition`
/// has the component's own `iterator`, `has` and `get`, which is how a query knows the
/// component again, and `copy` is the SDK's copy of a value, which `get` answers with.
///
/// The answer is the component's `NativeTable`, or nothing if the core already has a
/// component of that number (a second engine's, or one defined again), which then stays as it
/// is.
pub fn take<'js>(
    ctx: Ctx<'js>,
    id: u32,
    kind: Value<'js>,
    data: Object<'js>,
    dirty: Object<'js>,
    definition: Object<'js>,
    copy: Function<'js>,
) -> Result<Value<'js>> {
    let sent = match kind.as_string() {
        Some(kind) => ecs::Sent::of(&kind.to_string()?),
        None => None,
    };
    let own: [Function; 3] = [
        definition.get("iterator")?,
        definition.get("has")?,
        definition.get("get")?,
    ];
    let from: Function = ctx.globals().get::<_, Object>("Array")?.get("from")?;
    let values: Array = from.call((data,))?;
    let changed: Array = from.call((dirty,))?;

    let raw = ctx.as_raw().as_ptr();
    let written = sent.is_some();
    let table = with(|core| {
        if core.by_id.contains_key(&id) || core.components.len() >= i16::MAX as usize {
            return None;
        }
        let table = core.components.len();
        let keep = |function: &Function<'js>| unsafe {
            qjs::JS_DupValue(raw, function.as_value().as_raw())
        };
        core.by_id.insert(id, table);
        core.by_get.insert(
            unsafe { identity(own[GET].as_value().as_raw()) },
            table as u16,
        );
        core.components.push(Component {
            id,
            values: Ordered::new(),
            dirty: Ordered::new(),
            resend: Ordered::new(),
            own: [keep(&own[ITERATOR]), keep(&own[HAS]), keep(&own[GET])],
            copy: keep(&copy),
            copies: HashMap::default(),
            sent,
        });
        Some(table)
    });
    let Some(table) = table else {
        return Ok(Value::new_undefined(ctx));
    };
    for entry in values.iter::<Array>() {
        let entry = entry?;
        let (key, value): (Value, Value) = (entry.get(0)?, entry.get(1)?);
        unsafe { set(raw, table, key.as_raw(), value.as_raw()) };
    }
    for key in changed.iter::<Value>() {
        unsafe { add(raw, table, key?.as_raw(), false) };
    }
    Ok(unsafe { Value::from_raw(ctx.clone(), handle(raw, table, written)) })
}

/// What a cooperating SDK finds as `store` on the core.
pub fn install<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    // a `Map` for the odd keys' numbers and its functions, the prototype every iterator of
    // the interpreter's has, and `Symbol.iterator`
    let parts: Array = ctx.eval(
        "[new Map(), Map.prototype.get, Map.prototype.set, Map.prototype.delete, \
         Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]())), Symbol.iterator, \
         globalThis, Object, Object.freeze, Array, Array.isArray]",
    )?;
    let raw = ctx.as_raw().as_ptr();
    let part = |at: usize| -> Result<Raw> {
        let part: Value = parts.get(at)?;
        Ok(unsafe { qjs::JS_DupValue(raw, part.as_raw()) })
    };
    let absent = Object::new(ctx.clone())?;
    let store = Object::new(ctx.clone())?;
    store.set("absent", absent.clone())?;
    store.set("take", Function::new(ctx.clone(), take)?)?;

    unsafe {
        let runtime = qjs::JS_GetRuntime(raw);
        let mut class = 0;
        qjs::JS_NewClassID(runtime, &mut class);
        let definition = qjs::JSClassDef {
            class_name: c"NativeCoreIterator".as_ptr(),
            finalizer: Some(finalize),
            gc_mark: None,
            call: None,
            exotic: std::ptr::null_mut(),
        };
        qjs::JS_NewClass(runtime, class, &definition);
        let prototype = qjs::JS_NewObjectProto(raw, part(4)?);
        let step = qjs::JS_NewCFunction2(
            raw,
            Some(std::mem::transmute::<Next, Generic>(next)),
            c"next".as_ptr(),
            0,
            qjs::JSCFunctionEnum_JS_CFUNC_iterator_next,
            0,
        );
        define(raw, prototype, c"next", step);
        let generic = qjs::JSCFunctionEnum_JS_CFUNC_generic;
        for (name, call) in [(c"return", finish as Generic), (c"throw", throw as Generic)] {
            let function = qjs::JS_NewCFunction2(raw, Some(call), name.as_ptr(), 1, generic, 0);
            define(raw, prototype, name, function);
        }
        qjs::JS_SetClassProto(raw, class, prototype);

        let function = qjs::JS_NewCFunction2(raw, Some(query), c"query".as_ptr(), 1, generic, 0);
        define(raw, store.as_value().as_raw(), c"query", function);
        let function = qjs::JS_NewCFunction2(raw, Some(first), c"first".as_ptr(), 3, generic, 0);
        define(raw, store.as_value().as_raw(), c"first", function);

        let atom = |name: &CStr| qjs::JS_NewAtom(raw, name.as_ptr());
        JS.with(|js| -> Result<()> {
            js.set(Some(Box::leak(Box::new(Js {
                class,
                plain: qjs::JS_GetClassID(absent.as_value().as_raw()),
                absent: qjs::JS_DupValue(raw, absent.as_value().as_raw()),
                ids: part(0)?,
                map_get: part(1)?,
                map_set: part(2)?,
                map_delete: part(3)?,
                global: part(6)?,
                builtins: [part(7)?, part(8)?, part(9)?, part(10)?],
                names: [
                    atom(c"Object"),
                    atom(c"freeze"),
                    atom(c"Array"),
                    atom(c"isArray"),
                ],
                iterator_symbol: qjs::JS_ValueToAtom(raw, part(5)?),
                value: atom(c"value"),
                done: atom(c"done"),
                get: atom(c"get"),
                has: atom(c"has"),
                iterator: atom(c"iterator"),
            }))));
            Ok(())
        })?;
    }
    Ok(store)
}
