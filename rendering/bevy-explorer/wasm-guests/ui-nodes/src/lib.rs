//! The user interface's nodes: one per UI entity, and what the engine is told of each.
//!
//! This knows nothing of React or of any component model. It is told what a renderer is told:
//! make a node, here are its components, put it under that node before this sibling, remove it.
//! From that it keeps where each node is in the tree, writes `parent` and `rightOf` into the
//! node's `UiTransform`, and passes on only the components whose bytes changed. Whatever decides
//! what changed (the interpreter guest's `ui.rs` for a scene's JavaScript) sits on top of it.
//!
//! A component arrives as what the SDK's UI components take, as types (`props`), and is
//! written here as the bytes the SDK writes for the same props (`write`): its defaults, the
//! scale factor on what is given in pixels, a button's colours. Or it arrives already written,
//! from a front end that has the component itself rather than props (`set`).
//!
//! No dependencies, and nothing of JavaScript: a Rust scene's interface would be rendered
//! through this too.

pub mod props;
mod wire;
pub mod write;

use props::{Background, Dropdown, Env, Input, Text, Transform};

/// A node. `ROOT` is the canvas, which is always there and is never written.
pub type Id = u32;
pub const ROOT: Id = 0;
const NONE: Id = u32::MAX;

/// The components a UI entity can have.
#[derive(Clone, Copy, PartialEq)]
pub enum Part {
    Transform,
    Text,
    Background,
    Input,
    Dropdown,
    InputBinding,
}

pub const PARTS: usize = 6;

/// Where what is written goes: a component's new bytes for an entity, or none when the entity
/// no longer has it.
pub trait Sink {
    fn put(&mut self, part: Part, entity: u32, bytes: Option<&[u8]>);
}

struct Node {
    entity: u32,
    parent: Id,
    previous: Id,
    next: Id,
    first: Id,
    last: Id,
    // the node's `UiTransform` but for `parent` and `rightOf`, which are fields 1 and 2 and
    // so are written ahead of it
    layout: Vec<u8>,
    // the other components as they were last passed on, by `Part`
    parts: [Option<Vec<u8>>; PARTS],
    // the `UiTransform` has been written, and has to be again
    placed: bool,
    moved: bool,
}

impl Node {
    // The entity has none of the components that were written for it.
    fn unwrite(&self, out: &mut impl Sink) {
        if self.placed {
            out.put(Part::Transform, self.entity, None);
        }
        for part in [
            Part::Text,
            Part::Background,
            Part::Input,
            Part::Dropdown,
            Part::InputBinding,
        ] {
            if self.parts[part as usize].is_some() {
                out.put(part, self.entity, None);
            }
        }
    }
}

pub struct Nodes {
    nodes: Vec<Option<Node>>,
    free: Vec<Id>,
    moved: Vec<Id>,
    /// What is known of the screen, for the props set from now on. A front end says before
    /// each rendering.
    pub env: Env,
    scratch: Vec<u8>,
}

fn varint(out: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

impl Default for Nodes {
    fn default() -> Self {
        let mut nodes = Self {
            nodes: Vec::new(),
            free: Vec::new(),
            moved: Vec::new(),
            env: Env::default(),
            scratch: Vec::new(),
        };
        nodes.create(0);
        nodes
    }
}

impl Nodes {
    fn node(&mut self, id: Id) -> &mut Node {
        self.nodes[id as usize]
            .as_mut()
            .expect("a node that is there")
    }

    /// A node for `entity`, under nothing yet.
    pub fn create(&mut self, entity: u32) -> Id {
        let node = Node {
            entity,
            parent: NONE,
            previous: NONE,
            next: NONE,
            first: NONE,
            last: NONE,
            layout: Vec::new(),
            parts: Default::default(),
            placed: false,
            moved: false,
        };
        match self.free.pop() {
            Some(id) => {
                self.nodes[id as usize] = Some(node);
                id
            }
            None => {
                self.nodes.push(Some(node));
                self.nodes.len() as Id - 1
            }
        }
    }

    /// The node's component as it is now. For the transform, `parent` and `rightOf` are left
    /// out: they follow from where the node is.
    pub fn set(&mut self, id: Id, part: Part, bytes: Option<&[u8]>, out: &mut impl Sink) {
        if part == Part::Transform {
            let bytes = bytes.unwrap_or(&[]);
            if self.node(id).layout != bytes {
                let node = self.node(id);
                node.layout.clear();
                node.layout.extend_from_slice(bytes);
                self.touch(id);
            }
            return;
        }
        let node = self.node(id);
        let kept = &mut node.parts[part as usize];
        if kept.as_deref() == bytes {
            return;
        }
        match (kept.as_mut(), bytes) {
            (Some(kept), Some(bytes)) => {
                kept.clear();
                kept.extend_from_slice(bytes);
            }
            _ => *kept = bytes.map(<[u8]>::to_vec),
        }
        out.put(part, node.entity, bytes);
    }

    /// The node's layout from its props.
    pub fn transform(&mut self, id: Id, transform: &Transform, out: &mut impl Sink) {
        let mut bytes = std::mem::take(&mut self.scratch);
        bytes.clear();
        write::transform(transform, &self.env, &mut bytes);
        self.set(id, Part::Transform, Some(&bytes), out);
        self.scratch = bytes;
    }

    /// The node's text from its props, or that it has none.
    pub fn text(&mut self, id: Id, text: Option<&Text>, out: &mut impl Sink) {
        let env = self.env;
        self.written(
            id,
            Part::Text,
            text.map(|text| move |bytes: &mut Vec<u8>| write::text(text, &env, bytes)),
            out,
        );
    }

    pub fn background(&mut self, id: Id, background: Option<&Background>, out: &mut impl Sink) {
        let write =
            background.map(|background| |bytes: &mut Vec<u8>| write::background(background, bytes));
        self.written(id, Part::Background, write, out);
    }

    pub fn input(&mut self, id: Id, input: Option<&Input>, out: &mut impl Sink) {
        let env = self.env;
        self.written(
            id,
            Part::Input,
            input.map(|input| move |bytes: &mut Vec<u8>| write::input(input, &env, bytes)),
            out,
        );
    }

    pub fn dropdown(&mut self, id: Id, dropdown: Option<&Dropdown>, out: &mut impl Sink) {
        let env = self.env;
        let write = dropdown
            .map(|dropdown| move |bytes: &mut Vec<u8>| write::dropdown(dropdown, &env, bytes));
        self.written(id, Part::Dropdown, write, out);
    }

    fn written(
        &mut self,
        id: Id,
        part: Part,
        write: Option<impl FnOnce(&mut Vec<u8>)>,
        out: &mut impl Sink,
    ) {
        let Some(write) = write else {
            return self.set(id, part, None, out);
        };
        let mut bytes = std::mem::take(&mut self.scratch);
        bytes.clear();
        write(&mut bytes);
        self.set(id, part, Some(&bytes), out);
        self.scratch = bytes;
    }

    // The node's transform is to be written when next asked (`flush`).
    fn touch(&mut self, id: Id) {
        if id != NONE && id != ROOT && !std::mem::replace(&mut self.node(id).moved, true) {
            self.moved.push(id);
        }
    }

    fn unlink(&mut self, id: Id) {
        let (parent, previous, next) = {
            let node = self.node(id);
            (node.parent, node.previous, node.next)
        };
        if parent == NONE {
            return;
        }
        match previous {
            NONE => self.node(parent).first = next,
            previous => self.node(previous).next = next,
        }
        match next {
            NONE => self.node(parent).last = previous,
            next => self.node(next).previous = previous,
        }
        // the one that followed it now follows another
        self.touch(next);
        let node = self.node(id);
        (node.parent, node.previous, node.next) = (NONE, NONE, NONE);
    }

    /// Put `child` under `parent` ahead of `before`, or last without one, wherever it was.
    pub fn insert(&mut self, parent: Id, child: Id, before: Option<Id>) {
        self.unlink(child);
        let next = before.unwrap_or(NONE);
        let previous = match next {
            NONE => self.node(parent).last,
            next => self.node(next).previous,
        };
        match previous {
            NONE => self.node(parent).first = child,
            previous => self.node(previous).next = child,
        }
        match next {
            NONE => self.node(parent).last = child,
            next => self.node(next).previous = child,
        }
        let node = self.node(child);
        (node.parent, node.previous, node.next) = (parent, previous, next);
        self.touch(child);
        self.touch(next);
    }

    pub fn first_child(&mut self, parent: Id) -> Option<Id> {
        Some(self.node(parent).first).filter(|first| *first != NONE)
    }

    pub fn next(&mut self, id: Id) -> Option<Id> {
        Some(self.node(id).next).filter(|next| *next != NONE)
    }

    /// Take the node out, with everything under it: none of their entities has a UI
    /// component from then on.
    pub fn remove(&mut self, id: Id, out: &mut impl Sink) {
        self.unlink(id);
        let mut gone = vec![id];
        while let Some(id) = gone.pop() {
            let node = self.nodes[id as usize]
                .take()
                .expect("a node that is there");
            self.free.push(id);
            let mut child = node.first;
            while child != NONE {
                gone.push(child);
                child = self.node(child).next;
            }
            node.unwrite(out);
        }
    }

    /// Take every node out, those not yet under anything too, and answer with their entities.
    pub fn clear(&mut self, out: &mut impl Sink) -> Vec<u32> {
        let mut entities = Vec::new();
        let env = self.env;
        let nodes = std::mem::replace(
            self,
            Self {
                env,
                ..Self::default()
            },
        )
        .nodes;
        for node in nodes.into_iter().skip(1).flatten() {
            node.unwrite(out);
            entities.push(node.entity);
        }
        entities
    }

    /// Write the transform of every node whose layout or place changed since the last time.
    pub fn flush(&mut self, out: &mut impl Sink) {
        let mut bytes = Vec::new();
        for id in std::mem::take(&mut self.moved) {
            // a node removed since, or its number given to a new one that is not placed yet
            let Some(node) = self.nodes[id as usize].as_ref() else {
                continue;
            };
            if !node.moved {
                continue;
            }
            if node.parent == NONE {
                self.node(id).moved = false;
                continue;
            }
            let entity_of = |id: Id| match id {
                NONE => 0,
                id => self.nodes[id as usize]
                    .as_ref()
                    .map_or(0, |node| node.entity),
            };
            bytes.clear();
            // as the SDK writes them: left out at 0, which is the canvas and "first"
            for (tag, entity) in [
                (0x08, entity_of(node.parent)),
                (0x10, entity_of(node.previous)),
            ] {
                if entity != 0 {
                    bytes.push(tag);
                    varint(&mut bytes, entity);
                }
            }
            bytes.extend_from_slice(&node.layout);
            out.put(Part::Transform, node.entity, Some(&bytes));
            let node = self.node(id);
            node.moved = false;
            node.placed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use props::{Length, Text, Transform};

    #[derive(Default)]
    struct Sent(Vec<(Part, u32, Option<Vec<u8>>)>);

    impl Sink for Sent {
        fn put(&mut self, part: Part, entity: u32, bytes: Option<&[u8]>) {
            self.0.push((part, entity, bytes.map(<[u8]>::to_vec)));
        }
    }

    impl Sent {
        // what was sent since last asked, as `entity: bytes` in hex
        fn take(&mut self) -> Vec<String> {
            let line = |(_, entity, bytes): (Part, u32, Option<Vec<u8>>)| match bytes {
                Some(bytes) => {
                    let hex = bytes
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<String>();
                    format!("{entity}: {hex}")
                }
                None => format!("{entity}: gone"),
            };
            std::mem::take(&mut self.0).into_iter().map(line).collect()
        }
    }

    const REST: &str = "800103a00300cd040000803fe80400";

    #[test]
    fn a_node_is_written_with_where_it_is_and_only_when_that_or_its_props_change() {
        let (mut nodes, mut sent) = (Nodes::default(), Sent::default());
        let (first, second) = (nodes.create(512), nodes.create(513));
        for node in [first, second] {
            nodes.transform(node, &Transform::default(), &mut sent);
            nodes.insert(ROOT, node, None);
        }
        nodes.flush(&mut sent);
        // the second is to the right of the first: `rightOf`, field 2
        assert_eq!(
            sent.take(),
            [format!("512: {REST}"), format!("513: 108004{REST}")]
        );

        // the same props again are nothing to send
        nodes.transform(first, &Transform::default(), &mut sent);
        nodes.text(first, None, &mut sent);
        nodes.flush(&mut sent);
        assert_eq!(sent.take(), [""; 0]);

        // a text is sent at once, and a size with the next flush
        let wide = Transform {
            width: Some(Length::Px(2.0)),
            ..Transform::default()
        };
        nodes.text(
            first,
            Some(&Text {
                value: "a",
                ..Text::default()
            }),
            &mut sent,
        );
        nodes.transform(first, &wide, &mut sent);
        assert_eq!(sent.take(), ["512: 0a01613000"]);
        nodes.flush(&mut sent);
        assert_eq!(
            sent.take(),
            ["512: 8001018d0100000040a00300cd040000803fe80400"]
        );

        // the first put under the second: `parent`, field 1, and the second is first now
        nodes.insert(second, first, None);
        nodes.flush(&mut sent);
        let moved = sent.take();
        assert!(
            moved.contains(&"512: 0881048001018d0100000040a00300cd040000803fe80400".to_owned()),
            "{moved:?}"
        );
        assert!(moved.contains(&format!("513: {REST}")), "{moved:?}");

        // and the second removed takes the first with it
        nodes.remove(second, &mut sent);
        let mut gone = sent.take();
        gone.sort();
        assert_eq!(gone, ["512: gone", "512: gone", "513: gone"]);
    }
}
