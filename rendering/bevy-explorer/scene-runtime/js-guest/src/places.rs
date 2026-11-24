//! A scene's objects read by where the interpreter keeps their fields.
//!
//! Native code that takes the place of a library's method reads the same few fields of many
//! objects that were made alike: a vector's `x`, `y` and `z`, of every vector of every body.
//! Asking for each by name finds it afresh every time. Objects made alike keep a field at
//! the same place (`quickjs-plain-places.patch`), so here the place one object had a field
//! at is tried on the next, and the name is looked up only where that was not it.
//!
//! What is read this way is a field the object has for itself, that is an ordinary one: a
//! field it has from its prototype, a getter, a proxy, a list that was written past its end
//! are not, and for those every function here answers that it cannot say. The caller then
//! asks by name as it did before, so nothing is read differently for an object of any kind:
//! it is only read sooner for the usual one.
//!
//! Every read and every write looks at the object afresh, so nothing here goes by what was
//! true of an object earlier. A value one of these functions answers with is its owner's
//! still: it is good until a script's code next runs or the caller lets go of a value, and
//! is to be used before either.

use std::{cell::Cell, ffi::c_int};

use rquickjs::{qjs, Ctx, Value};

pub(crate) type Raw = qjs::JSValue;

// `quickjs-plain-places.patch`
extern "C" {
    fn JS_FieldPlace(object: Raw, name: qjs::JSAtom) -> c_int;
    fn JS_FieldNumber(object: Raw, place: c_int, name: qjs::JSAtom, number: *mut f64) -> bool;
    fn JS_FieldValue(object: Raw, place: c_int, name: qjs::JSAtom, value: *mut Raw) -> bool;
    fn JS_PutFieldNumber(object: Raw, place: c_int, name: qjs::JSAtom, number: f64) -> bool;
    fn JS_InheritedValue(object: Raw, name: qjs::JSAtom, value: *mut Raw) -> bool;
    fn JS_MadeAlike(one: Raw, other: Raw) -> bool;
    fn JS_RowCount(list: Raw) -> c_int;
    fn JS_RowNumber(list: Raw, at: u32, number: *mut f64) -> bool;
    fn JS_RowValue(list: Raw, at: u32, value: *mut Raw) -> bool;
    fn JS_PutRowNumber(list: Raw, at: u32, number: f64) -> bool;
}

/// One kind of object that is read: the names of the fields of it that are, each asked for
/// by its number among them, and where the last object that had each kept it.
pub(crate) struct Kind<'js, const N: usize> {
    ctx: Ctx<'js>,
    names: [qjs::JSAtom; N],
    last: [Cell<c_int>; N],
}

impl<'js, const N: usize> Kind<'js, N> {
    pub(crate) fn new(ctx: &Ctx<'js>, names: [&str; N]) -> Self {
        let raw = ctx.as_raw().as_ptr();
        let names = names
            .map(|name| unsafe { qjs::JS_NewAtomLen(raw, name.as_ptr().cast(), name.len() as _) });
        Self {
            ctx: ctx.clone(),
            names,
            last: std::array::from_fn(|_| Cell::new(0)),
        }
    }

    /// What `ask` answers for the object's field at the place the last object had it, or
    /// else at the place this one has it.
    fn at<T>(
        &self,
        object: Raw,
        field: usize,
        mut ask: impl FnMut(c_int, qjs::JSAtom) -> Option<T>,
    ) -> Option<T> {
        let name = self.names[field];
        let last = self.last[field].get();
        if let Some(found) = ask(last, name) {
            return Some(found);
        }
        let place = unsafe { JS_FieldPlace(object, name) };
        if place < 0 || place == last {
            return None;
        }
        self.last[field].set(place);
        ask(place, name)
    }

    /// The number in a field: nothing for a field that is not an ordinary one of the object's
    /// own, or holds anything else.
    pub(crate) fn number(&self, object: Raw, field: usize) -> Option<f64> {
        self.at(object, field, |place, name| {
            let mut number = 0.0;
            unsafe { JS_FieldNumber(object, place, name, &mut number) }.then_some(number)
        })
    }

    /// What a field holds, which is the object's still: nothing for a field that is not an
    /// ordinary one of the object's own.
    pub(crate) fn value(&self, object: Raw, field: usize) -> Option<Raw> {
        self.at(object, field, |place, name| {
            let mut value = qjs::JS_UNDEFINED;
            unsafe { JS_FieldValue(object, place, name, &mut value) }.then_some(value)
        })
    }

    /// Puts a number in a field that holds one: false, with nothing put, for a field that is
    /// not an ordinary one of the object's own or holds anything else.
    pub(crate) fn put(&self, object: Raw, field: usize, number: f64) -> bool {
        self.at(object, field, |place, name| {
            unsafe { JS_PutFieldNumber(object, place, name, number) }.then_some(())
        })
        .is_some()
    }

    /// What asking the object for the name answers with, where that is an ordinary field of
    /// its own or of what it inherits from, as a method of its class is: nothing where
    /// asking would run a getter or ask a proxy, or find nothing. The object's, or its
    /// class's, still.
    pub(crate) fn inherited(&self, object: Raw, field: usize) -> Option<Raw> {
        let mut value = qjs::JS_UNDEFINED;
        unsafe { JS_InheritedValue(object, self.names[field], &mut value) }.then_some(value)
    }
}

impl<const N: usize> Drop for Kind<'_, N> {
    fn drop(&mut self) {
        let raw = self.ctx.as_raw().as_ptr();
        for name in self.names {
            unsafe { qjs::JS_FreeAtom(raw, name) };
        }
    }
}

/// A value one of these functions answered with, for the caller to keep: its own from here.
pub(crate) fn held<'js>(ctx: &Ctx<'js>, value: Raw) -> Value<'js> {
    unsafe { Value::from_raw(ctx.clone(), qjs::JS_DupValue(ctx.as_raw().as_ptr(), value)) }
}

/// Whether two objects were made alike: they keep fields of the same names at the same
/// places and inherit from the same object, so what `inherited` answers for a name that is
/// no field of the one's own, it answers for the other.
pub(crate) fn alike(one: Raw, other: Raw) -> bool {
    unsafe { JS_MadeAlike(one, other) }
}

/// A number that is an object's and no other's for as long as the object is held.
pub(crate) fn which(object: Raw) -> u64 {
    object
}

/// How many entries a list has, where it keeps them all in a row: nothing for what is not
/// such a list.
pub(crate) fn listed(list: Raw) -> Option<usize> {
    let count = unsafe { JS_RowCount(list) };
    (count >= 0).then_some(count as usize)
}

/// The number that is an entry of a list: nothing for an entry the list does not keep in a
/// row, or that is anything else.
pub(crate) fn entry_number(list: Raw, at: usize) -> Option<f64> {
    let mut number = 0.0;
    (at <= u32::MAX as usize && unsafe { JS_RowNumber(list, at as u32, &mut number) })
        .then_some(number)
}

/// An entry of a list, which is the list's still: nothing for one it does not keep in a row.
pub(crate) fn entry(list: Raw, at: usize) -> Option<Raw> {
    let mut value = qjs::JS_UNDEFINED;
    (at <= u32::MAX as usize && unsafe { JS_RowValue(list, at as u32, &mut value) })
        .then_some(value)
}

/// Puts a number where an entry of a list is a number: false, with nothing put, otherwise.
pub(crate) fn put_entry(list: Raw, at: usize, number: f64) -> bool {
    at <= u32::MAX as usize && unsafe { JS_PutRowNumber(list, at as u32, number) }
}
