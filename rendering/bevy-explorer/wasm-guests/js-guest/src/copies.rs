//! `get` handing back the copy it made last time (the `reuse-copies` feature; a trial).
//!
//! The SDK's `get` makes a new frozen copy of the value every time it is asked. Most of the
//! time the value is what it was the time before, and the copy made then would do: it is
//! frozen, so nothing a scene did to it can have changed it. With this feature that copy is
//! what `get` answers with, when the value's own fields are, one for one and in order, what
//! they were when it was made. A scene can change a value through a reference it kept, with
//! nothing said to the component, so that is found out every time.
//!
//! THE ONE THING A SCENE CAN TELL: two `get`s of a value that has not changed answer with the
//! same object, where the SDK's answer with two that are equal. Everything else is as it was.
//!
//! It is found out in one of two ways.
//!
//! - By looking at the object as the interpreter keeps it (`quickjs-plain-fields.patch`): its
//!   list of fields and their values, compared bit for bit with what they were when the copy
//!   was made. Nothing is read through the interpreter and nothing of a scene's runs. That
//!   they are the same bits says every field has the name and the very value it had, so a
//!   copy made now would be the one kept. This is only for a value whose fields are all plain
//!   data, which reading cannot disturb.
//! - Otherwise, and whenever the bits differ, by reading the fields once, in order, as a copy
//!   reads them (a getter runs once, as it did) and comparing each with what the kept copy
//!   has, as `Object.is` would. An equal string that is another string is the same value and
//!   not the same bits, as is a field that the copy leaves out. A new copy is made from what
//!   was read when anything differs.
//!
//! Only a copy the core makes itself is kept (`store::copied`): of a plain object, of no more
//! than `MOST_FIELDS` fields. A list, a proxy, or any value while a scene has its own function
//! in the place of `Object.freeze` is copied by the SDK's function, every time.

use std::{cell::RefCell, ffi::c_int, rc::Rc};

use rquickjs::qjs;

use crate::{
    ecs::with,
    store::{frozen, Context, Key, Raw},
};

// `quickjs-plain-fields.patch`
extern "C" {
    fn JS_PlainFieldCount(object: Raw) -> c_int;
    fn JS_ReadPlainFields(ctx: Context, object: Raw, names: *mut u64, values: *mut Raw);
    fn JS_SamePlainFields(object: Raw, count: c_int, names: *const u64, values: *const Raw)
        -> bool;
}

/// The copy `get` last made of an entity's value, and what the value's fields were then.
pub(crate) struct Last {
    ctx: Context,
    // kept, and freed with this
    copy: Raw,
    // each field's name and value, in the value's order. They are the copy's own, which is
    // frozen: for as long as the copy is kept, so are they.
    fields: Box<[(qjs::JSAtom, Raw)]>,
    // the value as the interpreter kept it when it was last found to be what the copy is of
    seen: RefCell<Seen>,
}

/// An object's own fields as the interpreter keeps them: its list of them, and their values.
#[derive(Default)]
struct Seen {
    // The object is one to look at this way: every field it has is plain data, and there
    // are no more places for them than `MOST_SEEN`.
    plain: bool,
    // one for each place the object has for a field
    names: Vec<u64>,
    // kept, each of them: a value that has gone could have another at its address
    values: Vec<Raw>,
}

/// The most places for fields an object may have to be looked at as the interpreter keeps it.
/// (More than `MOST_FIELDS`: a field that was deleted, or that a copy leaves out, has one.)
const MOST_SEEN: usize = 80;

impl Seen {
    /// The object as it stands. Nothing of a scene's runs.
    unsafe fn of(ctx: Context, value: Raw) -> Self {
        let count = JS_PlainFieldCount(value);
        if count < 0 || count as usize > MOST_SEEN {
            return Self::default();
        }
        let mut seen = Self {
            plain: true,
            names: vec![0; count as usize],
            values: vec![qjs::JS_UNDEFINED; count as usize],
        };
        JS_ReadPlainFields(
            ctx,
            value,
            seen.names.as_mut_ptr(),
            seen.values.as_mut_ptr(),
        );
        seen
    }

    /// Whether the object is, bit for bit, what was seen.
    unsafe fn is(&self, value: Raw) -> bool {
        let count = self.values.len() as c_int;
        self.plain && JS_SamePlainFields(value, count, self.names.as_ptr(), self.values.as_ptr())
    }

    unsafe fn free(&mut self, ctx: Context) {
        for value in self.values.drain(..) {
            qjs::JS_FreeValue(ctx, value);
        }
        self.plain = false;
    }
}

impl Drop for Last {
    fn drop(&mut self) {
        unsafe {
            self.seen.get_mut().free(self.ctx);
            qjs::JS_FreeValue(self.ctx, self.copy);
        }
    }
}

/// The most fields a value may have for its copy to be kept. One of more is copied every time.
const MOST_FIELDS: usize = 64;

/// Whether two values are the same value, as `Object.is` has it: a number is the number it
/// is however the interpreter holds it, a string is its text, and an object is itself.
unsafe fn same(ctx: Context, one: Raw, other: Raw) -> bool {
    one == other || qjs::JS_IsSameValue(ctx, one, other)
}

/// The copy of a plain object that `get` answers with (`store::frozen`), which is the one made
/// last time if the value's fields are what they were. `of` is where the value is kept.
pub(crate) unsafe fn reused(ctx: Context, (table, key): (usize, Key), value: Raw) -> Raw {
    // Ours for as long as this takes: reading a field can run a scene's getter, which can ask
    // for this same value and leave another copy in this one's place.
    let last = with(|core| core.components[table].copies.get(&key).cloned());
    if let Some(last) = &last {
        if last.seen.borrow().is(value) {
            return qjs::JS_DupValue(ctx, last.copy);
        }
    }

    let mut names = std::ptr::null_mut();
    let mut count = 0;
    let which = qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_SYMBOL_MASK | qjs::JS_GPN_ENUM_ONLY;
    if qjs::JS_GetOwnPropertyNames(ctx, &mut names, &mut count, value, which as c_int) < 0 {
        return qjs::JS_EXCEPTION;
    }
    if count as usize > MOST_FIELDS {
        // (nothing of the value has been read yet)
        qjs::JS_FreePropertyEnum(ctx, names, count);
        return frozen(ctx, value);
    }

    // The value as it stands, to know it by next time: taken before anything is read of it.
    // If its fields are all plain data, nothing of a scene's runs as they are read and this
    // is what is read. If any is not (a getter can leave anything behind it, itself as plain
    // data included), the value is not looked at this way at all.
    let mut seen = Seen::of(ctx, value);

    let name = |at: usize| (*names.add(at)).atom;
    let mut read = [qjs::JS_UNDEFINED; MOST_FIELDS];
    let read = &mut read[..count as usize];
    let mut unchanged = last
        .as_ref()
        .is_some_and(|last| last.fields.len() == read.len());
    for at in 0..read.len() {
        let field = qjs::JS_GetProperty(ctx, value, name(at));
        if qjs::JS_IsException(field) {
            for field in &read[..at] {
                qjs::JS_FreeValue(ctx, *field);
            }
            qjs::JS_FreePropertyEnum(ctx, names, count);
            seen.free(ctx);
            return field;
        }
        read[at] = field;
        if let Some(last) = last.as_ref().filter(|_| unchanged) {
            let (was_named, was) = last.fields[at];
            unchanged = was_named == name(at) && same(ctx, was, field);
        }
    }
    if let Some(last) = last.as_ref().filter(|_| unchanged) {
        for field in read.iter() {
            qjs::JS_FreeValue(ctx, *field);
        }
        qjs::JS_FreePropertyEnum(ctx, names, count);
        let mut before = last.seen.replace(seen);
        before.free(ctx);
        return qjs::JS_DupValue(ctx, last.copy);
    }

    // A new copy, of what was read: as `store::frozen` makes one.
    let copy = qjs::JS_NewObject(ctx);
    let mut failed = qjs::JS_IsException(copy);
    let mut fields = Vec::with_capacity(read.len());
    for (at, field) in read.iter().enumerate() {
        if failed {
            qjs::JS_FreeValue(ctx, *field);
            continue;
        }
        fields.push((name(at), *field));
        let flags = qjs::JS_PROP_ENUMERABLE as c_int;
        failed = qjs::JS_DefinePropertyValue(ctx, copy, name(at), *field, flags) < 0;
    }
    qjs::JS_FreePropertyEnum(ctx, names, count);
    if failed || qjs::JS_PreventExtensions(ctx, copy) < 0 {
        seen.free(ctx);
        qjs::JS_FreeValue(ctx, copy);
        return qjs::JS_EXCEPTION;
    }
    let made = Rc::new(Last {
        ctx,
        copy: qjs::JS_DupValue(ctx, copy),
        fields: fields.into(),
        seen: RefCell::new(seen),
    });
    // (the entity may have lost its value as the fields were read: then nothing is kept)
    let replaced = with(|core| {
        let component = &mut core.components[table];
        match component.values.contains(key) {
            true => component.copies.insert(key, made),
            false => Some(made),
        }
    });
    drop(replaced);
    drop(last);
    copy
}
