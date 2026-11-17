//! The part an SDK would own: the scene's outgoing CRDT state, what it reads back from the
//! engine, and the shape of a tick.
//!
//! A tick runs the scene's update synchronously and then makes one CRDT round trip. Nothing the
//! scene spawned is awaited here, so a slow call can never hold a tick open.

use std::{cell::RefCell, collections::HashMap};

use crate::{abi, scene::Scene};

pub const PLAYER: u32 = 1;

pub const TRANSFORM: u32 = 1;
pub const MATERIAL: u32 = 1017;
pub const MESH_RENDERER: u32 = 1018;
pub const TEXT_SHAPE: u32 = 1030;
pub const BILLBOARD: u32 = 1090;

const PUT_COMPONENT: u32 = 1;
// entities below this are reserved by the engine
const FIRST_SCENE_ENTITY: u32 = 512;

pub struct Engine {
    outgoing: Vec<u8>,
    timestamps: HashMap<(u32, u32), u32>,
    next_entity: u32,
    pub player_position: Option<[f32; 3]>,
}

impl Engine {
    fn new() -> Self {
        Self {
            outgoing: Vec::new(),
            timestamps: HashMap::new(),
            next_entity: FIRST_SCENE_ENTITY,
            player_position: None,
        }
    }

    pub fn add_entity(&mut self) -> u32 {
        let entity = self.next_entity;
        self.next_entity += 1;
        entity
    }

    /// Queue a last-write-wins component value for the next send.
    pub fn put(&mut self, entity: u32, component: u32, data: &[u8]) {
        let timestamp = self.timestamps.entry((entity, component)).or_insert(0);
        *timestamp += 1;
        let length = 24 + data.len() as u32;
        for word in [
            length,
            PUT_COMPONENT,
            entity,
            component,
            *timestamp,
            data.len() as u32,
        ] {
            self.outgoing.extend_from_slice(&word.to_le_bytes());
        }
        self.outgoing.extend_from_slice(data);
    }

    // The engine's messages arrive concatenated; each starts with its own length.
    fn receive(&mut self, mut messages: &[u8]) {
        let word =
            |bytes: &[u8], at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        while messages.len() >= 8 {
            let length = word(messages, 0) as usize;
            if length < 8 || length > messages.len() {
                return;
            }
            let (message, rest) = messages.split_at(length);
            messages = rest;
            if word(message, 4) != PUT_COMPONENT || message.len() < 24 {
                continue;
            }
            let (entity, component) = (word(message, 8), word(message, 12));
            let data = &message[24..];
            if entity == PLAYER && component == TRANSFORM && data.len() >= 12 {
                let float = |at| f32::from_le_bytes(data[at..at + 4].try_into().unwrap());
                self.player_position = Some([float(0), float(4), float(8)]);
            }
        }
    }
}

pub fn transform(position: [f32; 3], rotation: [f32; 4], scale: [f32; 3]) -> Vec<u8> {
    let mut out = Vec::with_capacity(44);
    for value in position.into_iter().chain(rotation).chain(scale) {
        out.extend_from_slice(&value.to_le_bytes());
    }
    // parent: the scene root
    out.extend_from_slice(&0u32.to_le_bytes());
    out
}

thread_local! {
    static STATE: RefCell<Option<(Engine, Scene)>> = const { RefCell::new(None) };
}

pub async fn on_start() -> Result<(), String> {
    let mut engine = Engine::new();
    let state = abi::crdt_get_state().await?;
    engine.receive(&state);
    let scene = Scene::start(&mut engine);
    STATE.with(|cell| *cell.borrow_mut() = Some((engine, scene)));
    Ok(())
}

pub async fn on_update(dt: f32) -> Result<(), String> {
    let outgoing = STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        let (engine, scene) = state.as_mut().ok_or("on_update before on_start")?;
        scene.update(engine, dt);
        Ok::<_, String>(std::mem::take(&mut engine.outgoing))
    })?;
    let incoming = abi::crdt_send_to_renderer(&outgoing).await?;
    STATE.with(|cell| {
        if let Some((engine, _)) = cell.borrow_mut().as_mut() {
            engine.receive(&incoming);
        }
    });
    Ok(())
}
