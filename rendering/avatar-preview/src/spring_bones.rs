//! Spring bones in the preview. The Explorer's simulation (`avatar::spring_bones`) swings the
//! extra bones of the avatar's wearables (hair, tails, capes); the preview turns it on, ranks the
//! avatar from its own camera, and lets the host set an item's parameters
//! (`physics.setSpringBonesParams`) in place of those the item declares in its metadata. The item
//! on its own keeps its bones still, as the Unity renderer shows it.

use std::{collections::HashMap, sync::Arc};

use avatar::spring_bones::{sim, SpringChains, SpringSimulation};
use bevy::prelude::*;
use collectibles::{
    spring_bones::{spring_bone_models, SpringBoneModel},
    urn::CollectibleUrn,
    wearables::Wearable,
};

use crate::{
    host::{emit, Event, PreviewItem},
    PreviewAvatar,
};

/// The spring-bone parameters the host set, by item urn (see [`param_key`]).
#[derive(Resource, Default)]
pub struct SpringBonesHost {
    params: HashMap<String, Arc<SpringBoneModel>>,
}

/// The pose reads waiting for an answer. Apart from [`SpringBonesHost`], so that answering them
/// does not count as a change of parameters.
#[derive(Resource, Default)]
pub struct SpringBonePoseRequests(pub Vec<String>);

impl SpringBonesHost {
    /// Holds `params` (bone name to `@dcl/schemas` `SpringBoneParams`) for the item `urn`,
    /// replacing what an earlier call set. They are read as the Explorer reads one model of a
    /// wearable's `springBones` metadata: a bone that does not parse is left out, values out of
    /// range are clamped, a field left out is zero.
    pub fn set(&mut self, urn: &str, params: &serde_json::Value) {
        let block = serde_json::json!({ "version": 1, "models": { "host": params } });
        let model = spring_bone_models(Some(&block), urn)
            .remove("host")
            .unwrap_or_default();
        self.params.insert(param_key(urn), model);
    }
}

/// The key params are held under: the item's urn without a token id (a profile wears an owned
/// on-chain item as `<item urn>:<token id>`), in lower case.
fn param_key(urn: &str) -> String {
    CollectibleUrn::<Wearable>::new_quiet(urn)
        .map(|urn| urn.as_str().to_lowercase())
        .unwrap_or_else(|_| urn.to_lowercase())
}

/// The item view's subject holds its bones where the model has them: the Unity renderer simulates
/// spring bones on the avatar only, and shows the item on its own as it was modelled. Its chains
/// are taken out as soon as a build adds them, before the simulation (a later schedule) sees them.
pub fn keep_item_bones_still(
    items: Query<&Children, With<PreviewItem>>,
    mut builds: Query<&mut SpringChains>,
) {
    for children in items.iter() {
        for child in children.iter() {
            if let Ok(mut chains) = builds.get_mut(child) {
                // only a build with chains is touched: an empty one is left as it is, unchanged
                if !chains.0.is_empty() {
                    chains.0.clear();
                }
            }
        }
    }
}

/// Puts the host's parameters on the bones of each item they were set for, in every subject that
/// wears it: when the call comes, and on every build of a subject (a reload builds afresh). Each
/// chain knows the wearable it came from and the skin its parameters were resolved along, so a
/// bone takes them as the Explorer resolves a wearable's declared ones, and the bones of other
/// wearables are left alone whatever their names. A subject whose bones changed starts its
/// simulation again from where they stand, with the new parameters.
#[allow(clippy::type_complexity)]
pub fn apply_spring_bone_params(
    mut commands: Commands,
    host: Res<SpringBonesHost>,
    subjects: Query<&Children, Or<(With<PreviewAvatar>, With<PreviewItem>)>>,
    mut builds: Query<(Entity, &mut SpringChains, Has<SpringSimulation>)>,
) {
    if host.params.is_empty() {
        return;
    }
    for children in subjects.iter() {
        for child in children.iter() {
            let Ok((build, mut chains, simulating)) = builds.get_mut(child) else {
                continue;
            };
            // a fresh build is one whose chains were added since this last ran
            if !host.is_changed() && !chains.is_added() {
                continue;
            }
            let mut changed = false;
            // the comparison reads the chains; only a real change counts as one
            for chain in chains.bypass_change_detection().0.iter_mut() {
                let Some(model) = chain
                    .source
                    .wearable
                    .as_ref()
                    .and_then(|urn| host.params.get(&param_key(urn.as_str())))
                else {
                    continue;
                };
                for joint in chain.joints.iter_mut() {
                    let params = chain.source.params(joint.skin_ix, Some(model));
                    if joint.params != params {
                        joint.params = params;
                        changed = true;
                    }
                }
            }
            if changed {
                chains.set_changed();
                if simulating {
                    commands.entity(build).try_remove::<SpringSimulation>();
                }
            }
        }
    }
}

/// Where the last bone of each chain of the subjects in view stands, in the frame of the bone the
/// chain hangs off (rotated into it, not scaled by it: the body's bones carry the armature's
/// scale), in metres; and whether every subject in view with chains is being simulated.
#[allow(clippy::type_complexity)]
fn chain_tips(
    subjects: &Query<&Children, Or<(With<PreviewAvatar>, With<PreviewItem>)>>,
    builds: &Query<(&SpringChains, &InheritedVisibility, Has<SpringSimulation>)>,
    transforms: &Query<&GlobalTransform>,
) -> (Vec<[f32; 3]>, bool) {
    let mut tips = Vec::new();
    let mut simulated = true;
    for children in subjects.iter() {
        for (chains, visibility, simulating) in
            children.iter().filter_map(|child| builds.get(child).ok())
        {
            if !visibility.get() {
                continue;
            }
            if !chains.0.is_empty() && !simulating {
                simulated = false;
            }
            for chain in &chains.0 {
                let (Some(tip), Ok(anchor)) = (chain.joints.last(), transforms.get(chain.anchor))
                else {
                    continue;
                };
                let Ok(tip) = transforms.get(tip.entity) else {
                    continue;
                };
                let (_, rotation, translation) = anchor.to_scale_rotation_translation();
                let local = rotation.inverse() * (tip.translation() - translation);
                tips.push(local.to_array());
            }
        }
    }
    (tips, simulated)
}

/// How long the spring bones in view have been still: seconds in a row in which no chain's end
/// moved faster than [`STILL_SPEED`] against the bone it hangs off. A subject that has just come
/// into view, or whose simulation restarted, is not still until its simulation runs. Speeds and
/// seconds, not moves and frames, so the rule is the same at any frame rate.
#[derive(Resource, Default)]
pub struct SpringBonesSettling {
    last: Vec<[f32; 3]>,
    still_for: f32,
}

/// A chain end's fastest move that still counts as at rest, in metres a second: above the bones'
/// tremor at rest, well below a swing.
const STILL_SPEED: f32 = 0.03;
/// Seconds in a row at rest after which the bones count as settled.
const SETTLE_TIME: f32 = 0.25;

impl SpringBonesSettling {
    /// Whether the bones in view have come to rest (or there are none).
    pub fn settled(&self) -> bool {
        self.still_for >= SETTLE_TIME
    }

    /// One frame, `dt` seconds after the one before. A frame too long for the simulation to step
    /// holds the pose, which says nothing about rest: it starts the count again.
    fn step(&mut self, tips: Vec<[f32; 3]>, simulated: bool, dt: f32) {
        let stepped = dt <= sim::MAX_SUBSTEPS as f32 * sim::FIXED_STEP;
        // nothing in view is at rest whatever the frame
        let still = tips.is_empty()
            || (simulated
                && stepped
                && tips.len() == self.last.len()
                && tips.iter().zip(&self.last).all(|(a, b)| {
                    Vec3::from_array(*a).distance(Vec3::from_array(*b)) <= STILL_SPEED * dt
                }));
        self.still_for = if still { self.still_for + dt } else { 0.0 };
        self.last = tips;
    }
}

/// Follows whether the spring bones in view have come to rest, for a capture that waits for them.
#[allow(clippy::type_complexity)]
pub fn track_spring_bones_settling(
    mut settling: ResMut<SpringBonesSettling>,
    subjects: Query<&Children, Or<(With<PreviewAvatar>, With<PreviewItem>)>>,
    builds: Query<(&SpringChains, &InheritedVisibility, Has<SpringSimulation>)>,
    transforms: Query<&GlobalTransform>,
    time: Res<Time>,
) {
    let (tips, simulated) = chain_tips(&subjects, &builds, &transforms);
    settling.step(tips, simulated, time.delta_secs());
}

/// Answers the pose reads (`springBonePoses`, the page's debugging hook): for each chain of the
/// subjects in view, where its last bone stands in the frame of the bone it hangs off, in metres.
/// It stays put while the bones are rigid, and moves as they swing.
#[allow(clippy::type_complexity)]
pub fn answer_spring_bone_poses(
    mut requests: ResMut<SpringBonePoseRequests>,
    subjects: Query<&Children, Or<(With<PreviewAvatar>, With<PreviewItem>)>>,
    builds: Query<(&SpringChains, &InheritedVisibility, Has<SpringSimulation>)>,
    transforms: Query<&GlobalTransform>,
) {
    if requests.0.is_empty() {
        return;
    }
    let (tips, _) = chain_tips(&subjects, &builds, &transforms);
    for id in requests.0.drain(..) {
        emit(&Event::SpringBonePoses {
            id,
            tips: tips.clone(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use avatar::spring_bones::{chains::DEFAULT_PARAMS, ChainSource, SpringChain, SpringJoint};
    use bevy::ecs::system::RunSystemOnce;
    use collectibles::spring_bones::SpringBoneParams;

    #[test]
    fn host_params_read_as_the_explorer_reads_declared_ones() {
        let mut host = SpringBonesHost::default();
        host.set(
            "URN:Decentraland:off-chain:base-avatars:preview-hair",
            &serde_json::json!({
                "Hair_1": { "stiffness": 4, "gravityPower": 0.5, "gravityDir": [0, -1, 0], "drag": 0.5, "isRoot": true },
                "Hair_2": { "stiffness": "stiff" },
                "Hair_3": { "drag": 7 },
            }),
        );

        let model = &host.params["urn:decentraland:off-chain:base-avatars:preview-hair"];
        assert_eq!(
            model["Hair_1"],
            SpringBoneParams {
                stiffness: 4.0,
                drag: 0.5,
                gravity_dir: Vec3::NEG_Y,
                gravity_power: 0.5,
            }
        );
        // a bone that does not parse is left out, a value out of range is clamped
        assert!(!model.contains_key("Hair_2"));
        assert_eq!(model["Hair_3"].drag, 1.0);
    }

    #[test]
    fn a_call_replaces_the_earlier_one_and_anything_but_bones_sets_none() {
        let mut host = SpringBonesHost::default();
        host.set("urn:a", &serde_json::json!({ "Hair_1": { "drag": 0.2 } }));
        host.set("urn:a", &serde_json::json!({ "Hair_2": { "drag": 0.3 } }));
        assert!(!host.params["urn:a"].contains_key("Hair_1"));
        host.set("urn:a", &serde_json::json!([1, 2]));
        assert!(host.params["urn:a"].is_empty());
    }

    #[test]
    fn params_for_an_item_reach_it_worn_with_a_token_id() {
        let mut host = SpringBonesHost::default();
        host.set(
            "urn:decentraland:matic:collections-v2:0x0000000000000000000000000000000000000001:0",
            &serde_json::json!({ "Hair_1": { "drag": 0.2 } }),
        );
        let worn = param_key(
            "urn:decentraland:matic:collections-v2:0x0000000000000000000000000000000000000001:0:105",
        );
        assert!(host.params.contains_key(&worn), "{worn}");
    }

    const HAIR: &str = "urn:decentraland:off-chain:base-avatars:preview-hair";
    const CAPE: &str = "urn:decentraland:off-chain:base-avatars:preview-cape";

    /// a build wearing `wearables`, each with one chain of the same two bones under the head
    fn build_wearing(world: &mut World, wearables: &[&str]) -> Entity {
        let head = world.spawn(Name::new("Avatar_Head")).id();
        let chains = wearables
            .iter()
            .map(|urn| {
                let skin = vec![
                    ("Avatar_Head".to_owned(), None),
                    ("Hair_1".to_owned(), Some(0)),
                    ("Hair_2".to_owned(), Some(1)),
                ];
                let source = Arc::new(ChainSource::new(
                    Some(CollectibleUrn::new(urn).unwrap()),
                    skin,
                ));
                SpringChain {
                    anchor: head,
                    joints: [1, 2]
                        .map(|skin_ix| SpringJoint {
                            entity: world.spawn_empty().id(),
                            params: DEFAULT_PARAMS,
                            rest_rotation: Quat::IDENTITY,
                            skin_ix,
                        })
                        .into(),
                    source,
                }
            })
            .collect();
        let build = world.spawn(SpringChains(chains)).id();
        world.spawn(PreviewAvatar).add_child(build);
        build
    }

    fn stiffness(world: &World, build: Entity) -> Vec<Vec<f32>> {
        world
            .get::<SpringChains>(build)
            .unwrap()
            .0
            .iter()
            .map(|chain| chain.joints.iter().map(|j| j.params.stiffness).collect())
            .collect()
    }

    #[test]
    fn host_params_reach_only_the_item_they_were_set_for() {
        let mut world = World::new();
        world.init_resource::<SpringBonesHost>();
        // two worn wearables whose bones have the same names
        let build = build_wearing(&mut world, &[HAIR, CAPE]);
        world.resource_mut::<SpringBonesHost>().set(
            HAIR,
            &serde_json::json!({ "Hair_1": { "stiffness": 4 }, "Hair_2": { "stiffness": 3 } }),
        );
        world.run_system_once(apply_spring_bone_params).unwrap();
        let rest = DEFAULT_PARAMS.stiffness;
        assert_eq!(stiffness(&world, build), [vec![4.0, 3.0], vec![rest, rest]]);

        // params for the other item too: each keeps its own
        world.resource_mut::<SpringBonesHost>().set(
            CAPE,
            &serde_json::json!({ "Avatar_Head": { "stiffness": 2 } }),
        );
        world.run_system_once(apply_spring_bone_params).unwrap();
        assert_eq!(stiffness(&world, build), [vec![4.0, 3.0], vec![2.0, 2.0]]);
    }

    #[test]
    fn the_item_on_its_own_keeps_its_bones_still_and_the_avatar_wearing_it_swings_them() {
        let mut world = World::new();
        let on_avatar = build_wearing(&mut world, &[HAIR]);
        let alone = build_wearing(&mut world, &[HAIR]);
        let subject = world.get::<ChildOf>(alone).unwrap().parent();
        world
            .entity_mut(subject)
            .remove::<PreviewAvatar>()
            .insert(PreviewItem { keep_head: false });
        world.run_system_once(keep_item_bones_still).unwrap();
        assert!(world.get::<SpringChains>(alone).unwrap().0.is_empty());
        assert_eq!(world.get::<SpringChains>(on_avatar).unwrap().0.len(), 1);
    }

    #[test]
    fn a_new_build_takes_the_params_set_before_it() {
        let mut world = World::new();
        world.init_resource::<SpringBonesHost>();
        world
            .resource_mut::<SpringBonesHost>()
            .set(HAIR, &serde_json::json!({ "Hair_1": { "stiffness": 4 } }));
        world.run_system_once(apply_spring_bone_params).unwrap();
        // a bone takes the nearest entry above it when it has none of its own
        let build = build_wearing(&mut world, &[HAIR]);
        world.run_system_once(apply_spring_bone_params).unwrap();
        assert_eq!(stiffness(&world, build), [vec![4.0, 4.0]]);
    }

    #[test]
    fn bones_count_as_settled_after_a_time_at_rest_while_simulated() {
        let at = |y: f32| vec![[0.0, y, 0.0]];
        // the same rule at 144, 60 and 20 frames a second (at 15 or fewer the simulation skips every frame)
        for rate in [144.0_f32, 60.0, 20.0] {
            let dt = 1.0 / rate;
            let frames = (SETTLE_TIME * rate).ceil() as usize + 1;
            let mut settling = SpringBonesSettling::default();
            // just in view, not simulated yet
            for _ in 0..30 {
                settling.step(at(0.0), false, dt);
            }
            assert!(!settling.settled(), "{rate} Hz");
            for _ in 0..frames {
                settling.step(at(0.0), true, dt);
            }
            assert!(settling.settled(), "{rate} Hz");
            // a swing starts the count again
            settling.step(at(0.01), true, dt);
            assert!(!settling.settled(), "{rate} Hz");
            // a tremor at a fifth of the still speed does not
            let mut y = 0.01;
            for _ in 0..frames {
                y += STILL_SPEED * dt / 5.0;
                settling.step(at(y), true, dt);
            }
            assert!(settling.settled(), "{rate} Hz");
            // a slow drift at twice the still speed never settles, however long the frames
            for _ in 0..frames {
                y += STILL_SPEED * dt * 2.0;
                settling.step(at(y), true, dt);
            }
            assert!(!settling.settled(), "{rate} Hz");
        }
        // one long frame the simulation skips, with the pose held, is no time at rest
        let mut hitch = SpringBonesSettling::default();
        hitch.step(at(0.0), true, 1.0 / 60.0);
        hitch.step(at(0.0), true, 0.25);
        assert!(!hitch.settled());
        hitch.step(at(0.0), true, 0.25);
        assert!(!hitch.settled());
        // nothing in view to wait for, even on frames too long to simulate
        let mut empty = SpringBonesSettling::default();
        for _ in 0..20 {
            empty.step(Vec::new(), true, 1.0 / 60.0);
        }
        assert!(empty.settled());
        let mut slow = SpringBonesSettling::default();
        slow.step(Vec::new(), false, 0.25);
        assert!(slow.settled());
    }
}
