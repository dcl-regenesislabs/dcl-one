//! The creator's part: a spinning cube with a label, a file read that runs alongside the ticks,
//! and a report of where the player is.

use crate::{
    abi,
    engine::{transform, Engine, BILLBOARD, MATERIAL, MESH_RENDERER, TEXT_SHAPE, TRANSFORM},
    proto::{self, Field},
};

const CENTRE: [f32; 3] = [8.0, 1.5, 8.0];
const NO_ROTATION: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

pub struct Scene {
    cube: u32,
    angle: f32,
    ticks: u32,
    since_report: f32,
}

impl Scene {
    pub fn start(engine: &mut Engine) -> Self {
        let cube = engine.add_entity();
        // PBMeshRenderer { box {} }
        let mut mesh = Vec::new();
        proto::bytes(&mut mesh, 1, &[]);
        engine.put(cube, MESH_RENDERER, &mesh);
        // PBMaterial { pbr { albedo_color { r g b a } } }
        let mut colour = Vec::new();
        for (field, value) in [(1, 1.0), (2, 0.45), (3, 0.1), (4, 1.0)] {
            proto::float(&mut colour, field, value);
        }
        let mut pbr = Vec::new();
        proto::bytes(&mut pbr, 7, &colour);
        let mut material = Vec::new();
        proto::bytes(&mut material, 2, &pbr);
        engine.put(cube, MATERIAL, &material);

        let label = engine.add_entity();
        engine.put(
            label,
            TRANSFORM,
            &transform([CENTRE[0], 3.2, CENTRE[2]], NO_ROTATION, [1.0; 3]),
        );
        // PBTextShape { text, font_size }
        let mut text = Vec::new();
        proto::bytes(&mut text, 1, b"pure wasm scene (rust)");
        proto::float(&mut text, 3, 4.0);
        engine.put(label, TEXT_SHAPE, &text);
        engine.put(label, BILLBOARD, &[]);

        abi::log_info("rust scene started");

        // a synchronous call
        match abi::method_id("Runtime/GetWorldTime") {
            Some(method) => match abi::call_method_sync(method, &[]) {
                Ok(response) => {
                    let seconds = proto::fields(&response).find_map(|field| match field {
                        (1, Field::Fixed32(bits)) => Some(f32::from_bits(bits)),
                        _ => None,
                    });
                    abi::log_info(&format!("world time: {} s", seconds.unwrap_or(0.0)));
                }
                Err(error) => abi::log_error(&format!("GetWorldTime failed: {error}")),
            },
            None => abi::log_info("this host has no Runtime/GetWorldTime"),
        }

        // an asynchronous call, running alongside the ticks
        abi::spawn(async {
            let Some(method) = abi::method_id("Runtime/ReadFile") else {
                abi::log_info("this host has no Runtime/ReadFile");
                return;
            };
            let mut request = Vec::new();
            proto::bytes(&mut request, 1, b"scene.json");
            let asked = abi::elapsed_ms();
            match abi::call_method(method, &request).await {
                Ok(response) => {
                    let content = proto::fields(&response).find_map(|field| match field {
                        (1, Field::Bytes(content)) => Some(content.len()),
                        _ => None,
                    });
                    abi::log_info(&format!(
                        "read scene.json: {} bytes after {:.0} ms",
                        content.unwrap_or(0),
                        abi::elapsed_ms() - asked
                    ));
                }
                Err(error) => abi::log_error(&format!("ReadFile failed: {error}")),
            }
        });

        Self {
            cube,
            angle: 0.0,
            ticks: 0,
            since_report: 0.0,
        }
    }

    pub fn update(&mut self, engine: &mut Engine, dt: f32) {
        self.ticks += 1;
        self.angle += dt * 1.5;
        let (sin, cos) = (self.angle * 0.5).sin_cos();
        engine.put(
            self.cube,
            TRANSFORM,
            &transform(CENTRE, [0.0, sin, 0.0, cos], [1.0; 3]),
        );

        self.since_report += dt;
        if self.since_report >= 5.0 {
            self.since_report = 0.0;
            abi::log_info(&format!(
                "tick {}, player at {:?}",
                self.ticks, engine.player_position
            ));
        }
    }
}
