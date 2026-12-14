//! A JavaScript scene's user interface, rendered here in place of React's reconciler and the
//! SDK's adapter to it (`NativeUi` in `@dcl/ecs`, offered to the SDK as `ui` on the native core).
//!
//! A scene keeps `React.createElement` and React's hooks. Once a tick each of the SDK's UI
//! systems hands over its root element (`render`), and this does what happens to an element
//! tree afterwards:
//! it matches each element against what was rendered the tick before, as React does (by key
//! where there is one, by position otherwise, and only when the type is the same), calls the
//! functions that are components, and mounts and unmounts. An `entity` element becomes a node
//! of the node layer (the `ui-nodes` crate), which writes the UI components and keeps the order
//! of siblings.
//!
//! The SDK's own components (`UiEntity`, `Label`, `Button`, `Input`, `Dropdown` and the two
//! areas, which it hands over by identity) are not called: an element of one becomes a node
//! as an `entity` does, its props read as the creator wrote them (`ui_props.rs`) and handed to
//! the node layer, which knows what the component makes of them. Any other function is
//! called, one that wraps one of these included.
//!
//! What stays in JavaScript, on the SDK's side, is reached through the functions it gave
//! `start`: the bookkeeping of hooks (this says which component is rendering, and when its
//! effects are due), the entity container, and the pointer-event and input-result machinery
//! that callbacks are registered with. The callbacks themselves are kept here, as the latest
//! props of each entity that has any.
//!
//! Anything of React's that is not a function component, a fragment, a context provider or an
//! `entity` raises an error naming it.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

use prost_reflect::MessageDescriptor;
use rquickjs::{
    atom::PredefinedAtom, convert::Coerced, function::Opt, qjs, Array, Atom, Ctx, Exception,
    Function, IntoJs, Object, Persistent, Result, Value,
};

use ui_nodes::{
    props::{Canvas, Env, Insets},
    Nodes, Part, Sink, PARTS, ROOT,
};

use crate::{
    component_bytes, ecs, places,
    ui_props::{self, truthy as given, Keys, Sdk, RAW, SDK},
};

// The props of an `entity` that are components, in the order of `Part`.
const COMPONENTS: [&str; PARTS] = [
    "uiTransform",
    "uiText",
    "uiBackground",
    "uiInput",
    "uiDropdown",
    "uiInputBinding",
];
const LISTENERS: [&str; 7] = [
    "onMouseDown",
    "onMouseUp",
    "onMouseEnter",
    "onMouseLeave",
    "onMouseDrag",
    "onMouseDragLocked",
    "onMouseDragEnd",
];
// the listeners, each by its place in `LISTENERS`
const EVERY_LISTENER: [usize; 7] = [0, 1, 2, 3, 4, 5, 6];

// What the SDK's hooks say of the component being rendered (`mark`).
const HOOKED: u32 = 1;
const PASSIVE: u32 = 2;

type Kept<T> = Persistent<T>;

/// The SDK's side: the functions it handed to `start`.
struct Host {
    call: Kept<Function<'static>>,
    add_entity: Kept<Function<'static>>,
    remove_entity: Kept<Function<'static>>,
    listen: Kept<Function<'static>>,
    results: Kept<Function<'static>>,
    provide: Kept<Function<'static>>,
    restore: Kept<Function<'static>>,
    effects: Kept<Function<'static>>,
    // the SDK's own components, in the order of `SDK`: none from an SDK that hands none over
    sdk: Vec<Kept<Value<'static>>>,
}

/// What was rendered: one of these per element that made something, in the element's place.
struct Fiber {
    key: Option<String>,
    // where it is among its siblings, counting those that made nothing
    index: u32,
    kind: Kind,
    children: Vec<Fiber>,
}

enum Kind {
    /// A string or a number: it holds its place and makes nothing.
    Text,
    /// A fragment, or an array among children.
    Fragment,
    /// A function of the scene's or of the SDK's. `id` is how the SDK's hooks know it.
    Component {
        function: Kept<Value<'static>>,
        id: u32,
        hooked: bool,
    },
    Provider {
        provider: Kept<Value<'static>>,
    },
    Entity(Entity),
    /// One of the SDK's own components, which is an entity too.
    Sdk(Sdk, Entity),
}

struct Entity {
    node: ui_nodes::Id,
    entity: u32,
    // which of `LISTENERS` it has, a bit each
    listeners: u8,
    // the SDK is listening for the engine's input or dropdown result on it
    results: bool,
    // its latest props are in `LATEST`
    kept: bool,
    input: Option<Input>,
}

/// An input's `value` as its props last gave it, and as the engine was last told. They part
/// when the props say what the engine itself reported: sending that back would overwrite what
/// the player has typed since.
struct Input {
    seen: Option<Option<String>>,
    shown: Option<String>,
}

struct Ui {
    host: Host,
    names: Names,
    elem_fields: places::Fields<4>,
    keys: Keys,
    components: [u32; PARTS],
    messages: [MessageDescriptor; PARTS],
    tree: Vec<Fiber>,
    nodes: Nodes,
    last_id: u32,
}

thread_local! {
    // One for each renderer that was started: a scene can have more than one UI system, each
    // with a tree of its own. One is taken out for the length of its pass, so nothing here is
    // borrowed while a scene's code runs.
    static UI: RefCell<Vec<Option<Ui>>> = const { RefCell::new(Vec::new()) };
    static MARKS: Cell<u32> = const { Cell::new(0) };
    // The latest props of each entity with a callback, by entity, and whether an input's or
    // a dropdown's callbacks are among them (`Input`) rather than inside one (`uiInput`).
    static LATEST: RefCell<HashMap<u32, (Kept<Object<'static>>, bool)>> = RefCell::default();
    // what the engine last reported as typed into each input, by entity
    static REPORTED: RefCell<HashMap<u32, Option<String>>> = RefCell::default();
}

fn throw(ctx: &Ctx<'_>, message: &str) -> rquickjs::Error {
    Exception::throw_message(ctx, message)
}

fn unsupported(ctx: &Ctx<'_>, what: &str) -> rquickjs::Error {
    throw(ctx, &format!("{what} is not supported by the native UI"))
}

fn text(value: &Value<'_>) -> Result<Option<String>> {
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    let string = value.get::<Coerced<rquickjs::String>>()?.0;
    Ok(Some(match ui_props::utf8(&string)? {
        Ok(text) => text.as_str().to_owned(),
        // not text (half of a surrogate pair on its own), and still a key that is itself and
        // no other: its bytes as the interpreter has them, written out
        Err(bytes) => bytes.iter().fold("\u{fffd}".to_owned(), |mut key, byte| {
            key.push_str(&format!("{byte:02x}"));
            key
        }),
    }))
}

/// The names and marks an element is read by, made once per renderer and kept for the life of
/// the interpreter.
struct Names {
    type_of: qjs::JSAtom,
    kind: qjs::JSAtom,
    key: qjs::JSAtom,
    props: qjs::JSAtom,
    children: qjs::JSAtom,
    value: qjs::JSAtom,
    on_change: qjs::JSAtom,
    on_submit: qjs::JSAtom,
    components: [qjs::JSAtom; PARTS],
    listeners: [qjs::JSAtom; 7],
    element: Kept<Value<'static>>,
    fragment: Kept<Value<'static>>,
    provider: Kept<Value<'static>>,
    // `Array.from`, for children that are some other iterable
    from: Kept<Function<'static>>,
}

impl Names {
    fn new(ctx: &Ctx<'_>) -> Result<Self> {
        let symbol: Function = ctx.globals().get::<_, Object>("Symbol")?.get("for")?;
        let symbol = |name: &str| -> Result<Kept<Value<'static>>> {
            Ok(Persistent::save(ctx, symbol.call::<_, Value>((name,))?))
        };
        let element = symbol("react.element")?;
        let fragment = symbol("react.fragment")?;
        let provider = symbol("react.provider")?;
        let from = Persistent::save(
            ctx,
            ctx.globals()
                .get::<_, Object>("Array")?
                .get::<_, Function>("from")?,
        );
        let atom = |name| places::atom(ctx, name);
        let [transform, text, background, input, dropdown, binding] = COMPONENTS;
        Ok(Self {
            type_of: atom("$$typeof"),
            kind: atom("type"),
            key: atom("key"),
            props: atom("props"),
            children: atom("children"),
            value: atom("value"),
            on_change: atom("onChange"),
            on_submit: atom("onSubmit"),
            components: [
                atom(transform),
                atom(text),
                atom(background),
                atom(input),
                atom(dropdown),
                atom(binding),
            ],
            listeners: [
                atom(LISTENERS[0]),
                atom(LISTENERS[1]),
                atom(LISTENERS[2]),
                atom(LISTENERS[3]),
                atom(LISTENERS[4]),
                atom(LISTENERS[5]),
                atom(LISTENERS[6]),
            ],
            element,
            fragment,
            provider,
            from,
        })
    }
}

/// What an element is an element of.
enum Type<'js> {
    Fragment,
    Entity,
    Sdk(Sdk),
    Component(Value<'js>),
    Provider(Value<'js>),
}

struct Element<'js> {
    kind: Type<'js>,
    key: Option<String>,
    props: Object<'js>,
}

/// One of a component's or an element's children, as React tells them apart.
enum Child<'js> {
    /// `null`, `undefined`, a boolean: nothing is made, and the place is still taken.
    Nothing,
    Text,
    List(Array<'js>),
    Element(Element<'js>),
}

/// A child that makes something, with what was in its place before, if that can be kept.
struct Slot<'js> {
    old: Option<Fiber>,
    child: Child<'js>,
    index: u32,
}

/// Passes what the node layer writes on to the core's components.
struct Out {
    components: [u32; PARTS],
}

impl Sink for Out {
    fn put(&mut self, part: Part, entity: u32, bytes: Option<&[u8]>) {
        ecs::put(self.components[part as usize], entity, bytes);
    }
}

/// A `UiTransform`'s bytes without `parent` and `rightOf`: fields 1 and 2, both numbers, and
/// the first written. Where a node is decides those, whatever its props say.
fn without_place(mut bytes: &[u8]) -> &[u8] {
    for tag in [0x08, 0x10] {
        if bytes.first() == Some(&tag) {
            let end = bytes[1..]
                .iter()
                .position(|byte| byte & 0x80 == 0)
                .map_or(bytes.len(), |end| end + 2);
            bytes = &bytes[end..];
        }
    }
    bytes
}

/// One rendering of the tree.
struct Pass<'a, 'js> {
    ctx: &'a Ctx<'js>,
    names: &'a Names,
    elem_fields: &'a places::Fields<4>,
    keys: &'a Keys,
    element: Value<'js>,
    fragment: Value<'js>,
    provider: Value<'js>,
    sdk: Vec<Value<'js>>,
    messages: &'a [MessageDescriptor; PARTS],
    nodes: &'a mut Nodes,
    last_id: &'a mut u32,
    out: Out,
    call: Function<'js>,
    add_entity: Function<'js>,
    listen: Function<'js>,
    results: Function<'js>,
    provide: Function<'js>,
    restore: Function<'js>,
    // the nodes made so far under the entity being rendered, in order
    collected: Vec<ui_nodes::Id>,
    // components whose effects are to be cleaned up (a negative number: every effect of one
    // that is gone), and those with effects to run, each in the order React keeps
    before: Vec<i32>,
    after: Vec<i32>,
    // entities to release, once every new one has been made
    removed: Vec<u32>,
    bytes: Vec<u8>,
}

impl<'js> Pass<'_, 'js> {
    fn classify(&self, value: Value<'js>) -> Result<Child<'js>> {
        let Some(object) = value.as_object() else {
            let text = value.is_number() || value.as_string().is_some_and(ui_props::filled);
            return Ok(if text { Child::Text } else { Child::Nothing });
        };
        if let Some(array) = value.as_array() {
            return Ok(Child::List(array.clone()));
        }
        if value.is_function() {
            return Ok(Child::Nothing);
        }
        let raw_obj = object.as_raw();
        let field = |slot: usize, name: qjs::JSAtom| -> Result<Value<'js>> {
            match self.elem_fields.value(raw_obj, slot) {
                Some(raw) => Ok(places::held(self.ctx, raw)),
                None => places::get(self.ctx, object, name),
            }
        };
        let mark: Value = field(0, self.names.type_of)?;
        if mark != self.element {
            if mark.is_symbol() {
                return Err(unsupported(self.ctx, &described(&mark)));
            }
            let iterator: Value = object.get(PredefinedAtom::SymbolIterator)?;
            if iterator.is_function() {
                let from = self.names.from.clone().restore(self.ctx)?;
                return Ok(Child::List(from.call((value.clone(),))?));
            }
            return Err(throw(self.ctx, "Objects are not valid as a React child"));
        }
        let kind: Value = field(1, self.names.kind)?;
        let kind = if kind.is_string() {
            Type::Entity
        } else if kind == self.fragment {
            Type::Fragment
        } else if kind.is_function() {
            match self.sdk.iter().position(|component| *component == kind) {
                Some(which) => Type::Sdk(SDK[which]),
                None => Type::Component(kind),
            }
        } else if kind.is_symbol() {
            return Err(unsupported(self.ctx, &described(&kind)));
        } else if let Some(exotic) = kind.as_object() {
            let mark = places::get(self.ctx, exotic, self.names.type_of)?;
            if mark != self.provider {
                return Err(unsupported(self.ctx, &described(&mark)));
            }
            Type::Provider(kind)
        } else {
            return Err(throw(
                self.ctx,
                "an element whose type is nothing a UI can render",
            ));
        };
        let key_val = field(2, self.names.key)?;
        let props: Object = field(3, self.names.props)?.get()?;
        Ok(Child::Element(Element {
            kind,
            key: text(&key_val)?,
            props,
        }))
    }

    /// Whether what was rendered can stay for this child: the same sort of thing, and for a
    /// function the same function. Keys are the caller's to compare.
    fn keeps(&self, old: &Fiber, child: &Child<'js>) -> Result<bool> {
        Ok(match (&old.kind, child) {
            (Kind::Text, Child::Text) | (Kind::Fragment, Child::List(_)) => true,
            (kind, Child::Element(element)) => match (kind, &element.kind) {
                (Kind::Fragment, Type::Fragment) | (Kind::Entity(_), Type::Entity) => true,
                (Kind::Sdk(was, _), Type::Sdk(is)) => was == is,
                (Kind::Component { function, .. }, Type::Component(new)) => {
                    function.clone().restore(self.ctx)? == *new
                }
                (Kind::Provider { provider }, Type::Provider(new)) => {
                    provider.clone().restore(self.ctx)? == *new
                }
                _ => false,
            },
            _ => false,
        })
    }

    /// Children that are a list. Positions are walked in step with what was there while keys
    /// agree; from the first that does not, what is left is found by key, or by position for
    /// a child without one. What nothing claimed is unmounted.
    fn plan_list(
        &self,
        old: Vec<Fiber>,
        list: &Array<'js>,
        gone: &mut Vec<Fiber>,
    ) -> Result<Vec<Slot<'js>>> {
        let count = list.len();
        let mut slots = Vec::with_capacity(count);
        let mut old = old.into_iter().peekable();
        let mut at = 0;
        // a child read and not yet placed
        let mut read = None;
        while at < count {
            let Some(candidate) = old.peek() else {
                break;
            };
            let child = self.classify(list.get(at)?)?;
            // nothing was rendered at this position if the next that was is further on
            let here = candidate.index as usize <= at;
            let key = candidate.key.as_deref().filter(|_| here);
            let fits = match &child {
                Child::Nothing => false,
                Child::Text | Child::List(_) => key.is_none(),
                Child::Element(element) => element.key.as_deref() == key,
            };
            if !fits {
                read = Some(child);
                break;
            }
            let mut kept = None;
            if here {
                let candidate = old.next().expect("peeked");
                match self.keeps(&candidate, &child)? {
                    true => kept = Some(candidate),
                    false => gone.push(candidate),
                }
            }
            slots.push(Slot {
                old: kept,
                child,
                index: at as u32,
            });
            at += 1;
        }

        let mut rest: Vec<Option<Fiber>> = old.map(Some).collect();
        let mut by_key = HashMap::new();
        let mut by_index = HashMap::new();
        for (place, fiber) in rest.iter().flatten().enumerate() {
            match &fiber.key {
                Some(key) => by_key.insert(key.clone(), place),
                None => by_index.insert(fiber.index, place),
            };
        }
        while at < count {
            let child = match read.take() {
                Some(child) => child,
                None => self.classify(list.get(at)?)?,
            };
            let index = at as u32;
            at += 1;
            let place = match &child {
                Child::Nothing => continue,
                Child::Text | Child::List(_) => by_index.get(&index),
                Child::Element(element) => match &element.key {
                    Some(key) => by_key.get(key),
                    None => by_index.get(&index),
                },
            };
            let mut kept = None;
            if let Some(place) = place {
                if let Some(found) = &rest[*place] {
                    if self.keeps(found, &child)? {
                        kept = rest[*place].take();
                    }
                }
            }
            slots.push(Slot {
                old: kept,
                child,
                index,
            });
        }
        gone.extend(rest.into_iter().flatten());
        Ok(slots)
    }

    /// What `old` becomes for the children `value` describes: an element's `children`, or what
    /// a component returned.
    fn children(&mut self, old: Vec<Fiber>, value: Value<'js>) -> Result<Vec<Fiber>> {
        let mut child = self.classify(value)?;
        // a fragment without a key, alone, is its children
        if let Child::Element(Element {
            kind: Type::Fragment,
            key: None,
            props,
        }) = &child
        {
            child = self.classify(places::get(self.ctx, props, self.names.children)?)?;
        }
        let mut gone = Vec::new();
        let slots = match child {
            Child::Nothing => {
                gone = old;
                Vec::new()
            }
            Child::List(list) => self.plan_list(old, &list, &mut gone)?,
            // one child: the first that was there under its key stays, if it is the same sort
            child => {
                let mut kept = None;
                let mut found = false;
                for fiber in old {
                    let same_key = match &child {
                        Child::Element(element) => element.key == fiber.key,
                        _ => true,
                    };
                    if !found && same_key {
                        found = true;
                        if self.keeps(&fiber, &child)? {
                            kept = Some(fiber);
                            continue;
                        }
                    }
                    gone.push(fiber);
                }
                vec![Slot {
                    old: kept,
                    child,
                    index: 0,
                }]
            }
        };
        for fiber in gone {
            self.unmount(fiber, false);
        }
        slots.into_iter().map(|slot| self.update(slot)).collect()
    }

    fn unmount(&mut self, fiber: Fiber, inside_an_entity: bool) {
        let mut inside = inside_an_entity;
        match &fiber.kind {
            Kind::Component {
                id, hooked: true, ..
            } => self.before.push(-(*id as i32)),
            Kind::Entity(entity) | Kind::Sdk(_, entity) => {
                // the node layer takes what is under a node with it
                if !inside {
                    self.nodes.remove(entity.node, &mut self.out);
                }
                inside = true;
                self.removed.push(entity.entity);
                LATEST.with(|latest| latest.borrow_mut().remove(&entity.entity));
                REPORTED.with(|reported| reported.borrow_mut().remove(&entity.entity));
            }
            _ => (),
        }
        for child in fiber.children {
            self.unmount(child, inside);
        }
    }

    fn update(&mut self, slot: Slot<'js>) -> Result<Fiber> {
        let Slot { old, child, index } = slot;
        let (key, kind, children) = match child {
            Child::Nothing | Child::Text => (None, Kind::Text, Vec::new()),
            Child::List(list) => {
                let old = old.map_or_else(Vec::new, |old| old.children);
                (None, Kind::Fragment, self.children(old, list.into_value())?)
            }
            Child::Element(Element { kind, key, props }) => {
                let (kind, children) = match kind {
                    Type::Fragment => {
                        let old = old.map_or_else(Vec::new, |old| old.children);
                        let children = places::get(self.ctx, &props, self.names.children)?;
                        (Kind::Fragment, self.children(old, children)?)
                    }
                    Type::Entity => self.entity(old, None, &props)?,
                    Type::Sdk(which) => self.entity(old, Some(which), &props)?,
                    Type::Component(function) => self.component(old, function, props)?,
                    Type::Provider(provider) => self.provider(old, provider, &props)?,
                };
                (key, kind, children)
            }
        };
        Ok(Fiber {
            key,
            index,
            kind,
            children,
        })
    }

    fn component(
        &mut self,
        old: Option<Fiber>,
        function: Value<'js>,
        props: Object<'js>,
    ) -> Result<(Kind, Vec<Fiber>)> {
        let (kept, id, mut hooked, old) = match old {
            Some(Fiber {
                kind:
                    Kind::Component {
                        function,
                        id,
                        hooked,
                    },
                children,
                ..
            }) => (function, id, hooked, children),
            _ => {
                let prototype: Value =
                    function.as_object().expect("a function").get("prototype")?;
                let class = match prototype.as_object() {
                    Some(prototype) => given(&prototype.get("isReactComponent")?),
                    None => false,
                };
                if class {
                    return Err(unsupported(self.ctx, "A class component"));
                }
                *self.last_id += 1;
                (
                    Persistent::save(self.ctx, function.clone()),
                    *self.last_id,
                    false,
                    Vec::new(),
                )
            }
        };
        MARKS.set(0);
        let returned: Value = self.call.call((function, props, id))?;
        let marks = MARKS.replace(0);
        hooked |= marks & HOOKED != 0;
        let children = self.children(old, returned)?;
        // after everything under it, which is the order effects run in
        if marks & PASSIVE != 0 {
            self.before.push(id as i32);
            self.after.push(id as i32);
        }
        Ok((
            Kind::Component {
                function: kept,
                id,
                hooked,
            },
            children,
        ))
    }

    fn provider(
        &mut self,
        old: Option<Fiber>,
        provider: Value<'js>,
        props: &Object<'js>,
    ) -> Result<(Kind, Vec<Fiber>)> {
        let (kept, old) = match old {
            Some(Fiber {
                kind: Kind::Provider { provider },
                children,
                ..
            }) => (provider, children),
            _ => (Persistent::save(self.ctx, provider.clone()), Vec::new()),
        };
        let value = places::get(self.ctx, props, self.names.value)?;
        let before: Value = self.provide.call((provider.clone(), value))?;
        let children = places::get(self.ctx, props, self.names.children)
            .and_then(|children| self.children(old, children));
        self.restore.call::<_, ()>((provider, before))?;
        Ok((Kind::Provider { provider: kept }, children?))
    }

    /// An `entity` element, or one of the SDK's own components (`which`), which is one with
    /// its props still as the creator wrote them.
    fn entity(
        &mut self,
        old: Option<Fiber>,
        which: Option<Sdk>,
        props: &Object<'js>,
    ) -> Result<(Kind, Vec<Fiber>)> {
        let (state, old) = match old {
            Some(Fiber {
                kind: Kind::Entity(state) | Kind::Sdk(_, state),
                children,
                ..
            }) => (Some(state), children),
            _ => (None, Vec::new()),
        };
        // Props that are not read here as the SDK's component takes them are put to the
        // component, and what it answers with stands in for the element: an `entity` with its
        // components made, or for an area a `UiEntity`, which is read in its turn. What was
        // rendered stays what the scene wrote, so the element is the same one a tick later
        // whichever way its props were read.
        let wrote = which;
        let (mut which, mut props) = (which, props.clone());
        let read = loop {
            let Some(kind) = which else {
                break None;
            };
            match self.keys.read(self.ctx, kind, &props)? {
                Some(read) => break Some(read),
                None => (which, props) = self.ask(kind, &props)?,
            }
        };
        let props = &props;
        let inside = match (&read, which) {
            (None, _) => places::get(self.ctx, props, self.names.children)?,
            // only a `UiEntity` and the areas put their children inside themselves
            (Some(read), Some(which)) if which.is_entity() => read
                .children
                .clone()
                .unwrap_or_else(|| Value::new_undefined(self.ctx.clone())),
            _ => Value::new_undefined(self.ctx.clone()),
        };
        let start = self.collected.len();
        let children = self.children(old, inside)?;
        // An entity is made once everything under it has been, which is the order React makes
        // them in and so the numbers they get.
        let new = state.is_none();
        let mut state = match state {
            Some(state) => state,
            None => {
                let entity = self.add_entity.call::<_, f64>(())? as u32;
                Entity {
                    node: self.nodes.create(entity),
                    entity,
                    listeners: 0,
                    results: false,
                    kept: false,
                    input: None,
                }
            }
        };
        match (read, which) {
            (Some(read), Some(which)) => self.write_sdk(&mut state, which, read, props, new)?,
            _ => self.write(&mut state, props, new)?,
        }

        // put the nodes made under this one in the order they came
        let mut at = self.nodes.first_child(state.node);
        for index in start..self.collected.len() {
            let wanted = self.collected[index];
            match at == Some(wanted) {
                true => at = self.nodes.next(wanted),
                false => self.nodes.insert(state.node, wanted, at),
            }
        }
        self.collected.truncate(start);
        self.collected.push(state.node);
        let kind = match wrote {
            Some(wrote) => Kind::Sdk(wrote, state),
            None => Kind::Entity(state),
        };
        Ok((kind, children))
    }

    /// What one of the SDK's own components makes of its props: the element it returns, as
    /// which of the SDK's components it is (none: an `entity`) and its props.
    fn ask(&self, which: Sdk, props: &Object<'js>) -> Result<(Option<Sdk>, Object<'js>)> {
        let at = SDK
            .iter()
            .position(|kind| *kind == which)
            .expect("one of the SDK's");
        // no number: none of them has hooks
        let returned: Value = self.call.call((self.sdk[at].clone(), props.clone(), 0))?;
        let not_an_element = || {
            throw(
                self.ctx,
                "a component of the SDK's did not return an element",
            )
        };
        let element = returned.as_object().ok_or_else(not_an_element)?;
        let kind = places::get(self.ctx, element, self.names.kind)?;
        let which = match kind.is_string() {
            true => None,
            false => match self.sdk.iter().position(|component| *component == kind) {
                Some(at) => Some(SDK[at]),
                None => return Err(not_an_element()),
            },
        };
        let props = places::get(self.ctx, element, self.names.props)?;
        Ok((which, props.into_object().ok_or_else(not_an_element)?))
    }

    /// The components and callbacks of one of the SDK's own components, from what was read
    /// of its props.
    fn write_sdk(
        &mut self,
        state: &mut Entity,
        which: Sdk,
        mut read: ui_props::Element<'js>,
        props: &Object<'js>,
        new: bool,
    ) -> Result<()> {
        let env = self.nodes.env;
        match which {
            Sdk::ScreenInsetArea => read.transform.rest.fill(&env.screen_inset, &env),
            Sdk::InteractableArea => read.transform.rest.fill(&env.interactable, &env),
            _ => (),
        }
        let mut listeners = read.listeners;
        let transform = read.transform.view();
        let mut background = read.background.as_ref().map(ui_props::BackgroundRead::view);
        let (node, out) = (state.node, &mut self.out);
        match which {
            Sdk::UiEntity | Sdk::ScreenInsetArea | Sdk::InteractableArea => {
                if !read.not_text {
                    let text = read.has_text.then(|| read.text());
                    self.nodes.text(node, text.as_ref(), out);
                }
            }
            Sdk::Label => {
                if !read.not_text {
                    self.nodes.text(node, Some(&read.text()), out);
                }
            }
            Sdk::Button => {
                let mut text = read.text();
                read.button.dim(&mut text, &mut background);
                if !read.not_text {
                    self.nodes.text(node, Some(&text), out);
                }
                // a disabled button is not pressed
                if read.button.disabled {
                    listeners &= !0b11;
                }
            }
            Sdk::Input => {
                if !read.not_text {
                    let shown = shown(state, &read.typed);
                    self.nodes
                        .input(node, Some(&read.input(shown.as_deref())), out);
                }
            }
            Sdk::Dropdown => {
                if !read.not_text {
                    let options = read.options();
                    self.nodes
                        .dropdown(node, Some(&read.dropdown(&options)), out);
                }
            }
        }
        // (a component that had a text in it that is not text stays as the node has it)
        if !read.transform_not_text {
            self.nodes.transform(node, &transform, out);
        }
        if !read.background_not_text {
            self.nodes.background(node, background.as_ref(), out);
        }

        // the engine's own components given to a `UiEntity`, written as an `entity`'s are
        if which.is_entity() {
            for (part, value) in RAW.into_iter().zip(&read.raw) {
                match value {
                    Some(value) if given(value) => self.raw(state, part, value)?,
                    _ => {
                        if part == Part::Input {
                            state.input = None;
                        }
                        self.nodes.set(state.node, part, None, &mut self.out);
                    }
                }
            }
        }

        let mut order = EVERY_LISTENER;
        order.sort_by_key(|which| read.listener_at[*which]);
        self.listen(state, listeners, new.then_some(order))?;
        if !state.results {
            let flat = match which {
                Sdk::Input => read.results.then_some(false),
                Sdk::Dropdown => read.results.then_some(true),
                _ => None,
            };
            match flat {
                Some(dropdown) => {
                    self.results.call::<_, ()>((state.entity, dropdown))?;
                    state.results = true;
                }
                None => self.results_inside(state, [read.raw[0].as_ref(), read.raw[1].as_ref()])?,
            }
        }
        self.keep(state, props, matches!(which, Sdk::Input | Sdk::Dropdown));
        Ok(())
    }

    /// One of an entity's components from a value that is the component already.
    fn raw(&mut self, state: &mut Entity, part: Part, value: &Value<'js>) -> Result<()> {
        self.bytes.clear();
        let messages = self.messages;
        let message = &messages[part as usize];
        let written = match part {
            Part::Input => {
                let shown = self.input(state, value)?;
                component_bytes::message(self.ctx, message, &shown, &mut self.bytes)
            }
            _ => component_bytes::message(self.ctx, message, value, &mut self.bytes),
        };
        match written {
            Ok(()) => {}
            // a text in it is not text: the component stays as the node has it
            Err(error) if component_bytes::not_text(&error) => return Ok(()),
            Err(error) => return Err(error),
        }
        let bytes = match part {
            Part::Transform => without_place(&self.bytes),
            _ => &self.bytes,
        };
        self.nodes.set(state.node, part, Some(bytes), &mut self.out);
        Ok(())
    }

    /// The SDK registers with its pointer events once for each listener that appears, and
    /// asks for the function when the event comes (`callback`). `order` is for a new entity:
    /// its listeners are registered in the order its props give them, and the engine is told
    /// of them in that order.
    fn listen(
        &mut self,
        state: &mut Entity,
        listeners: u8,
        order: Option<[usize; 7]>,
    ) -> Result<()> {
        let changed = listeners ^ state.listeners;
        if changed == 0 {
            return Ok(());
        }
        for which in order.unwrap_or(EVERY_LISTENER) {
            if changed & (1 << which) != 0 {
                let on = listeners & (1 << which) != 0;
                self.listen
                    .call::<_, ()>((state.entity, which as u32, on))?;
            }
        }
        state.listeners = listeners;
        Ok(())
    }

    /// Likewise once for an input's or a dropdown's result, when either first has an
    /// `onChange` or an `onSubmit`: `inside` is the `uiInput` and the `uiDropdown`.
    fn results_inside(
        &mut self,
        state: &mut Entity,
        inside: [Option<&Value<'js>>; 2],
    ) -> Result<()> {
        for (dropdown, component) in [false, true].into_iter().zip(inside) {
            let Some(component) = component.and_then(Value::as_object) else {
                continue;
            };
            if places::has(self.ctx, component, self.names.on_change)?
                || places::has(self.ctx, component, self.names.on_submit)?
            {
                self.results.call::<_, ()>((state.entity, dropdown))?;
                state.results = true;
                break;
            }
        }
        Ok(())
    }

    /// Keep the props of an entity that has a callback, for `callback` to find it in.
    fn keep(&mut self, state: &mut Entity, props: &Object<'js>, flat: bool) {
        if state.listeners != 0 || state.results {
            let props = Persistent::save(self.ctx, props.clone());
            LATEST.with(|latest| latest.borrow_mut().insert(state.entity, (props, flat)));
            state.kept = true;
        } else if std::mem::take(&mut state.kept) {
            LATEST.with(|latest| latest.borrow_mut().remove(&state.entity));
        }
    }

    /// An entity's components, and its callbacks, from its props.
    fn write(&mut self, state: &mut Entity, props: &Object<'js>, new: bool) -> Result<()> {
        let mut values = Vec::with_capacity(PARTS);
        for &name in &self.names.components {
            values.push(places::get(self.ctx, props, name)?);
        }
        for (part, value) in [
            Part::Transform,
            Part::Text,
            Part::Background,
            Part::Input,
            Part::Dropdown,
            Part::InputBinding,
        ]
        .into_iter()
        .zip(&values)
        {
            if !given(value) {
                if part == Part::Input {
                    state.input = None;
                }
                self.nodes.set(state.node, part, None, &mut self.out);
                continue;
            }
            self.raw(state, part, value)?;
        }

        let mut listeners = 0;
        for (which, &name) in self.names.listeners.iter().enumerate() {
            if given(&places::get(self.ctx, props, name)?) {
                listeners |= 1 << which;
            }
        }
        let mut order = None;
        if new && (listeners ^ state.listeners).count_ones() > 1 {
            let keys = props.keys::<String>().collect::<Result<Vec<_>>>()?;
            let mut by_place = EVERY_LISTENER;
            by_place.sort_by_key(|which| keys.iter().position(|key| key == LISTENERS[*which]));
            order = Some(by_place);
        }
        self.listen(state, listeners, order)?;

        if !state.results {
            let inside = [
                Some(&values[Part::Input as usize]),
                Some(&values[Part::Dropdown as usize]),
            ];
            self.results_inside(state, inside)?;
        }
        self.keep(state, props, false);
        Ok(())
    }

    /// The `uiInput` to write: the one given, unless its `value` is what the engine itself
    /// last reported, in which case the value the engine was last told stays.
    fn input(&mut self, state: &mut Entity, given: &Value<'js>) -> Result<Value<'js>> {
        let Some(object) = given.as_object() else {
            return Ok(given.clone());
        };
        let value = places::get(self.ctx, object, self.names.value)?;
        // one that is not text is not written at all (`raw`), and the engine is told nothing
        if let Some(Err(_)) = value.as_string().map(ui_props::utf8).transpose()? {
            return Ok(given.clone());
        }
        let value = match places::has(self.ctx, object, self.names.value)? {
            true => Some(text(&value)?),
            false => None,
        };
        let shown = shown(state, &value);
        if shown == value.flatten() {
            return Ok(given.clone());
        }
        let copy = Object::new(self.ctx.clone())?;
        for key in object.keys::<Atom>() {
            let key = key?;
            copy.set(key.clone(), object.get::<_, Value>(key)?)?;
        }
        places::set(self.ctx, &copy, self.names.value, shown.into_js(self.ctx)?)?;
        Ok(copy.into_value())
    }
}

/// The value an input is to be written with, for the `value` its props have now (none if
/// they have no such prop, nothing if it is `undefined`): that value, unless it is what the
/// engine itself last reported, in which case what the engine was last told stays.
fn shown(state: &mut Entity, value: &Option<Option<String>>) -> Option<String> {
    let now = value.clone().flatten();
    let reported = REPORTED.with(|reported| reported.borrow().get(&state.entity).cloned());
    let echo = reported.is_some_and(|reported| reported == now);
    let empty = |value: &Option<String>| value.as_deref().is_none_or(str::is_empty);
    match &mut state.input {
        None => {
            let shown = if echo { None } else { now.clone() };
            state.input = Some(Input {
                seen: value.clone(),
                shown,
            });
        }
        Some(input) => {
            // as the SDK's adapter compares one tick's props with the next's
            let changed = match (&input.seen, value) {
                (None, None) => false,
                (None, Some(now)) => now.is_some(),
                (Some(seen), None) => !empty(seen),
                (Some(seen), Some(now)) => !(empty(seen) && empty(now)) && seen != now,
            };
            if changed && !echo {
                input.shown = now.clone();
            }
            input.seen = value.clone();
        }
    }
    state.input.as_ref().expect("just set").shown.clone()
}

fn described(mark: &Value<'_>) -> String {
    mark.as_symbol()
        .and_then(|symbol| symbol.description().ok())
        .and_then(|description| description.get::<String>().ok())
        .unwrap_or("An element of this type".to_owned())
}

impl Ui {
    fn pass<'js>(&mut self, ctx: &Ctx<'js>, root: Value<'js>) -> Result<()> {
        let host = &self.host;
        let function = |kept: &Kept<Function<'static>>| kept.clone().restore(ctx);
        let sdk = host
            .sdk
            .iter()
            .map(|component| component.clone().restore(ctx));
        let mut pass = Pass {
            ctx,
            names: &self.names,
            elem_fields: &self.elem_fields,
            keys: &self.keys,
            element: self.names.element.clone().restore(ctx)?,
            fragment: self.names.fragment.clone().restore(ctx)?,
            provider: self.names.provider.clone().restore(ctx)?,
            sdk: sdk.collect::<Result<_>>()?,
            messages: &self.messages,
            nodes: &mut self.nodes,
            last_id: &mut self.last_id,
            out: Out {
                components: self.components,
            },
            call: function(&host.call)?,
            add_entity: function(&host.add_entity)?,
            listen: function(&host.listen)?,
            results: function(&host.results)?,
            provide: function(&host.provide)?,
            restore: function(&host.restore)?,
            collected: Vec::new(),
            before: Vec::new(),
            after: Vec::new(),
            removed: Vec::new(),
            bytes: Vec::new(),
        };
        let remove_entity = function(&host.remove_entity)?;
        // A component that throws ends the pass and the scene's tick with its error. Nothing
        // is left rendered then, as nothing is by React: there is no half-changed tree to go
        // on from, and the next tick starts again.
        match pass.children(std::mem::take(&mut self.tree), root) {
            Ok(tree) => self.tree = tree,
            Err(error) => {
                let Pass {
                    mut out,
                    mut removed,
                    ..
                } = pass;
                removed.extend(self.nodes.clear(&mut out));
                for entity in removed {
                    LATEST.with(|latest| latest.borrow_mut().remove(&entity));
                    REPORTED.with(|reported| reported.borrow_mut().remove(&entity));
                    remove_entity.call::<_, ()>((entity,))?;
                }
                return Err(error);
            }
        }

        let mut at = pass.nodes.first_child(ROOT);
        for wanted in std::mem::take(&mut pass.collected) {
            match at == Some(wanted) {
                true => at = pass.nodes.next(wanted),
                false => pass.nodes.insert(ROOT, wanted, at),
            }
        }
        let Pass {
            mut out,
            before,
            after,
            removed,
            ..
        } = pass;
        for entity in removed {
            remove_entity.call::<_, ()>((entity,))?;
        }
        self.nodes.flush(&mut out);
        // every time, so that the SDK knows the rendering is over
        function(&host.effects)?.call::<_, ()>((before, after))
    }
}

/// `start(components, host, sdk)`: a renderer, with nothing rendered, and the number to
/// `render` with. `components` are the numbers of `UiTransform`, `UiText`, `UiBackground`,
/// `UiInput`, `UiDropdown` and `UiInputBinding`. Nothing if the core has not taken all six.
/// `sdk` is the SDK's own components, which are then not called: `UiEntity`, `Label`,
/// `Button`, `Input`, `Dropdown`, `ScreenInsetArea` and `InteractableArea`, in that order.
/// Without them every function is called.
pub fn start<'js>(
    ctx: Ctx<'js>,
    components: Vec<u32>,
    host: Object<'js>,
    sdk: Opt<Vec<Value<'js>>>,
) -> Result<Option<u32>> {
    let Ok(components) = <[u32; PARTS]>::try_from(components) else {
        return Ok(None);
    };
    let Some(messages) = components
        .iter()
        .map(|id| ecs::message_of(*id))
        .collect::<Option<Vec<_>>>()
        .and_then(|messages| <[MessageDescriptor; PARTS]>::try_from(messages).ok())
    else {
        return Ok(None);
    };
    let function = |name: &str| -> Result<Kept<Function<'static>>> {
        Ok(Persistent::save(&ctx, host.get::<_, Function>(name)?))
    };
    let host = Host {
        call: function("call")?,
        add_entity: function("addEntity")?,
        remove_entity: function("removeEntity")?,
        listen: function("listen")?,
        results: function("results")?,
        provide: function("provide")?,
        restore: function("restore")?,
        effects: function("effects")?,
        sdk: match sdk.0 {
            Some(sdk) if sdk.len() == SDK.len() => sdk
                .into_iter()
                .map(|component| Persistent::save(&ctx, component))
                .collect(),
            _ => Vec::new(),
        },
    };
    let names = Names::new(&ctx)?;
    let elem_fields = places::Fields::new(&ctx, ["$$typeof", "type", "key", "props"]);
    let keys = Keys::new(&ctx, &messages[Part::Transform as usize]);
    let ui = Ui {
        host,
        names,
        elem_fields,
        keys,
        components,
        messages,
        tree: Vec::new(),
        nodes: Nodes::default(),
        last_id: 0,
    };
    Ok(Some(UI.with(|all| {
        let mut all = all.borrow_mut();
        all.push(Some(ui));
        all.len() as u32 - 1
    })))
}

/// `render(renderer, root, screen)`: one pass over the tree `root` describes, for the renderer
/// `start` answered with. `screen` is what the SDK's own components read of the screen, as it
/// is for this pass: the UI scale factor, the canvas's width and height (NaN when the engine
/// has not said), and the top, left, right and bottom of the screen's inset area and of the
/// interactable area. Without it there is no scale, no canvas and no inset.
pub fn render<'js>(
    ctx: Ctx<'js>,
    renderer: u32,
    root: Value<'js>,
    screen: Opt<Vec<f64>>,
) -> Result<()> {
    let taken = UI.with(|all| {
        all.borrow_mut()
            .get_mut(renderer as usize)
            .and_then(Option::take)
    });
    let Some(mut ui) = taken else {
        return Err(throw(
            &ctx,
            "this native UI was not started, or is rendering already",
        ));
    };
    let insets = |edges: &[f64]| Insets {
        top: edges[0],
        left: edges[1],
        right: edges[2],
        bottom: edges[3],
    };
    ui.nodes.env = match screen.0.as_deref() {
        Some(&[scale, width, height, ref areas @ ..]) if areas.len() == 8 => Env {
            scale,
            canvas: (!width.is_nan() && !height.is_nan()).then_some(Canvas { width, height }),
            screen_inset: insets(&areas[..4]),
            interactable: insets(&areas[4..]),
        },
        _ => Env::default(),
    };
    let result = ui.pass(&ctx, root);
    UI.with(|all| all.borrow_mut()[renderer as usize] = Some(ui));
    result
}

/// `mark(what)`: from the SDK's hooks, about the component being rendered. 1: it has hooks, and
/// the SDK is to hear when it is unmounted. 2: it has an effect to run after this pass.
pub fn mark(what: u32) {
    MARKS.set(MARKS.get() | what);
}

/// `callback(entity, name, of)`: the function an entity's latest props have under `name`, or
/// under `name` of the component prop `of` (`onChange` of `uiInput`).
pub fn callback<'js>(
    ctx: Ctx<'js>,
    entity: f64,
    name: String,
    of: Opt<String>,
) -> Result<Value<'js>> {
    let props = LATEST.with(|latest| latest.borrow().get(&(entity as u32)).cloned());
    let Some((props, flat)) = props else {
        return Ok(Value::new_undefined(ctx));
    };
    let mut props = props.restore(&ctx)?;
    if let Some(of) = of.0.filter(|_| !flat) {
        match props.get::<_, Value>(of)?.into_object() {
            Some(component) => props = component,
            None => return Ok(Value::new_undefined(ctx)),
        }
    }
    props.get(name)
}

/// `reported(entity, value)`: what the engine says is typed into an input.
pub fn reported(entity: f64, value: Value<'_>) -> Result<()> {
    let value = text(&value)?;
    REPORTED.with(|reported| reported.borrow_mut().insert(entity as u32, value));
    Ok(())
}
