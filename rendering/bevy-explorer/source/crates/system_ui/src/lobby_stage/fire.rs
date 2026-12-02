use bevy::{
    prelude::*,
    render::{
        mesh::{Indices, PrimitiveTopology},
        render_asset::RenderAssetUsages,
    },
};

use super::{materials::FireUniform, presets::FireEmitter};

const TINT: f32 = 1.8;

/// Enough slots for every particle alive at once: one born each 1/rate seconds, living at most
/// the longest lifetime.
pub fn slots(emitter: &FireEmitter) -> u32 {
    (emitter.rate * emitter.lifetime.1).ceil().max(1.0) as u32
}

pub fn uniform(emitter: &FireEmitter) -> FireUniform {
    FireUniform {
        emission: Vec4::new(emitter.rate, slots(emitter) as f32, emitter.lift, TINT),
        lifetime_speed: Vec4::new(
            emitter.lifetime.0,
            emitter.lifetime.1,
            emitter.speed.0,
            emitter.speed.1,
        ),
        size_noise: Vec4::new(
            emitter.size.0,
            emitter.size.1,
            emitter.noise.0,
            emitter.noise.1,
        ),
        spawn_scroll: emitter.spawn.extend(emitter.noise.2),
        size_keys: emitter
            .size_curve
            .map(|(life, size, slope)| Vec4::new(life, size, slope, 0.0)),
        color_keys: emitter
            .colors
            .map(|(life, r, g, b)| Vec4::new(life, r, g, b)),
        alpha_keys: emitter
            .alphas
            .map(|(life, alpha)| Vec4::new(life, alpha, 0.0, 0.0)),
    }
}

/// One quad per slot: `position.xy` is the corner (-0.5..0.5), `position.z` the slot.
pub fn mesh(emitter: &FireEmitter) -> Mesh {
    let slots = slots(emitter);
    let corners = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
    let mut positions = Vec::with_capacity(slots as usize * 4);
    let mut indices = Vec::with_capacity(slots as usize * 6);
    for slot in 0..slots {
        let base = positions.len() as u32;
        positions.extend(corners.map(|[x, y]| [x, y, slot as f32]));
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_indices(Indices::U32(indices));
    mesh
}

#[cfg(test)]
mod tests {
    use super::{super::presets::PRESETS, *};

    fn emitters() -> impl Iterator<Item = &'static FireEmitter> {
        PRESETS
            .iter()
            .flat_map(|preset| preset.props)
            .flat_map(|prop| prop.fires)
            .map(|fire| fire.emitter)
    }

    #[test]
    fn a_slot_is_free_again_before_its_next_turn() {
        assert!(emitters().count() > 0);
        for emitter in emitters() {
            let period = slots(emitter) as f32 / emitter.rate;
            assert!(emitter.lifetime.0 <= emitter.lifetime.1);
            assert!(emitter.lifetime.1 <= period + 1e-6);
        }
    }

    #[test]
    fn keys_run_forwards_over_the_whole_life() {
        for emitter in emitters() {
            let u = uniform(emitter);
            for keys in [&u.size_keys[..], &u.color_keys[..], &u.alpha_keys[..]] {
                assert_eq!(keys[0].x, 0.0);
                assert_eq!(keys[keys.len() - 1].x, 1.0);
                assert!(keys.windows(2).all(|w| w[0].x <= w[1].x));
            }
        }
    }

    #[test]
    fn mesh_has_a_quad_per_slot() {
        for emitter in emitters() {
            let mesh = mesh(emitter);
            assert_eq!(mesh.count_vertices(), slots(emitter) as usize * 4);
        }
    }
}
