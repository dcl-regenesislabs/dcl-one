use alloy_core::primitives::Address;
use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use collectibles::base_wearables;
use common::autopilot::{AutopilotCrowd, AutopilotPhase, AUTOPILOT_MAX_AVATARS};
use common::structs::{
    AppConfig, AttachPoints, AvatarDynamicState, ConfigField, ConfigValue, EmoteCommand, EmoteMask,
    PrimaryUser, NO_AVATAR_CAP,
};
use comms::profile::{name_color::name_color, ProfileManager, UserProfile};
use console::{AddDebugSection, DebugInput, DebugInputKind, DebugSection, DoAddConsoleCommand};
use dcl_component::proto_components::sdk::components::PbAvatarShape;
use rand::{seq::IteratorRandom, Rng};
use serde_json::json;

use crate::{nametag::NametagContent, AvatarProcessed, AvatarSelection, AvatarShape};

/// The demo population's ceiling: the benchmark crowd's bound, so the crowd always fits.
const MAX_DEMOS: usize = AUTOPILOT_MAX_AVATARS;
/// The highest number `/avatar_demo cap` takes: every demo avatar and the player.
const MAX_CAP: usize = MAX_DEMOS + 1;
const DEMO_LAYOUTS: &[(&str, &str)] = &[("Grid", "grid"), ("Around", "around")];

/// `/avatar_demo cap`'s argument: a number, or `all` for no cap.
fn parse_cap(value: &str) -> Result<usize, String> {
    match value {
        "all" => Ok(NO_AVATAR_CAP),
        _ => value
            .parse::<usize>()
            .ok()
            .filter(|cap| (1..=MAX_CAP).contains(cap))
            .ok_or_else(|| format!("choose a cap from 1 to {MAX_CAP}, or all")),
    }
}

/// A cap as the reply gives it: `all` for no cap.
fn cap_json(cap: usize) -> serde_json::Value {
    if cap == NO_AVATAR_CAP {
        json!("all")
    } else {
        json!(cap)
    }
}
/// Demo avatars stand in a square grid in front of the player, this many to a row. A row fills
/// from its centre outwards, so the first avatar stands straight ahead.
const GRID_COLUMNS: u64 = 32;
const GRID_SPACING: f32 = 1.6;
/// The turn between one demo avatar and the next in the `around` layout: the golden angle, which
/// fills a disc evenly from its centre outwards.
const AROUND_TURN: f32 = 2.399_963;

/// Where the demo avatar in `slot` stands, relative to the player.
fn demo_offset(layout: DemoLayout, slot: u64) -> Vec3 {
    match layout {
        DemoLayout::Grid => {
            // columns 0, 1, -1, 2, -2, ... from straight ahead
            let column = slot % GRID_COLUMNS;
            let side = if column % 2 == 1 { 1.0 } else { -1.0 };
            Vec3::new(
                side * column.div_ceil(2) as f32 * GRID_SPACING,
                0.0,
                -((slot / GRID_COLUMNS) as f32) * GRID_SPACING - 2.0,
            )
        }
        // one avatar per GRID_SPACING squared, the nearest first
        DemoLayout::Around => {
            let radius = GRID_SPACING * ((slot + 1) as f32 / std::f32::consts::PI).sqrt();
            let (sin, cos) = (slot as f32 * AROUND_TURN).sin_cos();
            Vec3::new(radius * cos, 0.0, radius * sin)
        }
    }
}

/// How demo avatars are placed.
#[derive(clap::ValueEnum, Clone, Copy, Default, Debug, PartialEq, Eq)]
enum DemoLayout {
    /// a grid in front of the player, each row filled from its centre outwards
    #[default]
    Grid,
    /// a disc centred on the player, filled from the centre: a crowd on every side
    Around,
}

impl DemoLayout {
    fn name(self) -> &'static str {
        match self {
            DemoLayout::Grid => "grid",
            DemoLayout::Around => "around",
        }
    }
}
const BASE_AVATARS: &str = "urn:decentraland:off-chain:base-avatars:";
const CREATOR_EMOTES: &[(&str, &str)] = &[
    ("None", "none"),
    ("Clap", "clap"),
    ("Cry", "cry"),
    ("Dance", "dance"),
    ("Disco", "disco"),
    ("Hammer", "hammer"),
    ("Kiss", "kiss"),
    ("Money", "money"),
    ("Robot", "robot"),
    ("Tektonik", "tektonik"),
    ("Tik", "tik"),
];

pub(super) struct DebugAvatarsPlugin;

impl Plugin for DebugAvatarsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            spawn_autopilot_crowd.run_if(resource_exists::<AutopilotCrowd>),
        );
        if !app
            .world()
            .get_resource::<common::structs::PreviewMode>()
            .is_some_and(|p| p.is_preview)
        {
            return;
        }
        app.init_resource::<Creator>()
            .add_preview_console_command::<DemoCommand, _>(demo_command)
            .add_preview_console_command::<LookCommand, _>(look_command)
            .add_observer(clear_on_logout)
            .add_systems(
                Update,
                (
                    forget_displayed_profile.after(crate::update_base_avatar_shape),
                    fetch_look
                        .after(look_command)
                        .run_if(any_with_component::<PendingProfile>),
                )
                    .chain(),
            )
            .add_debug_section(DebugSection {
                title: "Avatar debug",
                query: "/avatar_demo",
                fields: &[
                    ("Spawned demo avatars", "count"),
                    ("Built demo avatars", "built"),
                    ("Shown (not hidden by the cap)", "shown"),
                    ("Drawn in a view this frame", "drawn"),
                    ("Max avatars this session", "cap"),
                    ("Catalog wearables", "catalog"),
                ],
                actions: &[
                    ("Show every avatar", "/avatar_demo cap all"),
                    ("Use the Max Avatars setting", "/avatar_demo cap"),
                    ("New crowd each time", "/avatar_demo seed"),
                    ("Destroy demo avatars", "/avatar_demo clear"),
                    ("Destroy random number", "/avatar_demo remove-random"),
                    ("Randomize demo wearables", "/avatar_demo randomize"),
                ],
                inputs: &[
                    DebugInput {
                        label: "Force male for random avatars",
                        field: "maleOnly",
                        command: "/avatar_demo male-only {value}",
                        kind: DebugInputKind::Toggle,
                    },
                    DebugInput {
                        label: "Max avatars this session (not saved)",
                        field: "cap",
                        command: "/avatar_demo cap {value}",
                        kind: DebugInputKind::Number {
                            min: 1.0,
                            max: MAX_CAP as f64,
                            step: 1.0,
                        },
                    },
                    DebugInput {
                        label: "Where new demo avatars stand",
                        field: "layout",
                        command: "/avatar_demo layout {value}",
                        kind: DebugInputKind::Select(DEMO_LAYOUTS),
                    },
                    DebugInput {
                        label: "Crowd seed (the same looks every session)",
                        field: "seed",
                        command: "/avatar_demo seed {value}",
                        kind: DebugInputKind::Number {
                            min: 0.0,
                            max: 999_999_999_999_999.0,
                            step: 1.0,
                        },
                    },
                    DebugInput {
                        label: "Spawn random avatars",
                        field: "",
                        command: "/avatar_demo spawn {value}",
                        kind: DebugInputKind::Number {
                            min: 1.0,
                            max: MAX_DEMOS as f64,
                            step: 1.0,
                        },
                    },
                ],
            })
            .add_debug_section(DebugSection {
                title: "Avatar creator",
                query: "/avatar_demo",
                fields: &[],
                actions: &[
                    ("Instantiate male", "/avatar_demo male"),
                    ("Instantiate female", "/avatar_demo female"),
                    ("Clear wearables", "/avatar_demo wearables"),
                ],
                inputs: &[
                    DebugInput {
                        label: "Wearable URNs (up to three, comma-separated)",
                        field: "wearables",
                        command: "/avatar_demo wearables {value}",
                        kind: DebugInputKind::Text,
                    },
                    DebugInput {
                        label: "Emote for new avatars",
                        field: "emote",
                        command: "/avatar_demo emote {value}",
                        kind: DebugInputKind::Select(CREATOR_EMOTES),
                    },
                ],
            })
            .add_debug_section(DebugSection {
                title: "Profile avatar shape",
                query: "/avatar_look",
                fields: &[
                    ("Displayed profile", "displayed"),
                    ("Requested profile", "requested"),
                    ("Status", "status"),
                ],
                actions: &[("Restore own appearance", "/avatar_look reset")],
                inputs: &[DebugInput {
                    label: "Preview profile address",
                    field: "",
                    command: "/avatar_look {value}",
                    kind: DebugInputKind::Text,
                }],
            })
            .add_plugins(crate::debug_wear::DebugWearPlugin);
    }
}

/// A demo avatar: the preview's stand-in for a remote player, which the Max Avatars cap counts and
/// hides as it does one.
#[derive(Component)]
pub(crate) struct DemoAvatar;

fn clear_on_logout(
    trigger: Trigger<OnRemove, UserProfile>,
    mut commands: Commands,
    primary: Query<(), With<PrimaryUser>>,
    demos: Query<Entity, With<DemoAvatar>>,
) {
    if primary.contains(trigger.target()) {
        if let Ok(mut player) = commands.get_entity(trigger.target()) {
            player.try_remove::<(PendingProfile, DisplayedProfile, MissingProfile)>();
        }
        for demo in &demos {
            commands.entity(demo).try_despawn();
        }
    }
}

#[derive(Default, Resource)]
struct Creator {
    male_only: bool,
    wearables: Vec<String>,
    /// While not empty, random looks draw their wearables from these URNs, not the base ones.
    catalog: Vec<String>,
    emote: Option<String>,
    layout: DemoLayout,
    /// With a seed, the avatar at each index always gets the same look.
    seed: Option<u64>,
    next: u64,
}

/// The seed of the look at `index` in the crowd `seed` names. The two are mixed, so one seed's
/// crowd is not the next seed's moved along by one.
fn look_seed(seed: u64, index: u64) -> u64 {
    seed ^ index.wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// SplitMix64: its sequence is fixed by this algorithm, not by a `rand` version, so a seeded look
/// is the same in every build.
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Eight distinct random wearables (fewer when the catalog holds fewer): from the catalog when it
/// has any, else the base ones.
fn random_wearables(rng: &mut SplitMix64, catalog: &[String]) -> Vec<String> {
    let mut pool: Vec<String> = if catalog.is_empty() {
        base_wearables::base_wearable_urns()
            .iter()
            .skip(2)
            .map(ToString::to_string)
            .collect()
    } else {
        catalog.to_vec()
    };
    let mut wearables = Vec::with_capacity(8);
    while wearables.len() < 8 && !pool.is_empty() {
        let pick = (rng.next() % pool.len() as u64) as usize;
        wearables.push(pool.swap_remove(pick));
    }
    wearables
}

/// The demo avatar look `seed` names: whether it is male, and eight wearables. `male_only` does
/// not change the wearables.
fn random_look(seed: u64, male_only: bool, catalog: &[String]) -> (bool, Vec<String>) {
    let mut rng = SplitMix64(seed);
    let male = rng.next() & 1 == 0 || male_only;
    (male, random_wearables(&mut rng, catalog))
}

/// Create local rendered avatars, configure their look or remove only the test population.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/avatar_demo")]
struct DemoCommand {
    #[command(subcommand)]
    action: Option<DemoAction>,
}

#[derive(clap::Subcommand)]
enum DemoAction {
    Spawn {
        count: usize,
    },
    MaleOnly {
        #[arg(action = clap::ArgAction::Set)]
        enabled: bool,
    },
    Wearables {
        #[arg(value_delimiter = ',')]
        urns: Vec<String>,
    },
    /// Add wearable URNs to the catalog random looks draw from; no URNs empties it.
    Catalog {
        #[arg(value_delimiter = ',')]
        urns: Vec<String>,
    },
    Emote {
        name: String,
    },
    /// Set Max Avatars for this session only, past the setting's range, to measure crowds; `all`
    /// is no cap, and no value goes back to the setting.
    Cap {
        #[arg(value_parser = parse_cap)]
        max: Option<usize>,
    },
    /// Where new demo avatars stand: `grid` in front of the player, or `around` them.
    Layout {
        layout: DemoLayout,
    },
    /// Give the avatar at each index the same random look in every session; no seed clears it.
    Seed {
        seed: Option<u64>,
    },
    Male,
    Female,
    Clear,
    RemoveRandom,
    Randomize,
}

fn demo_command(
    mut cmd: ConsoleCommand<DemoCommand>,
    mut commands: Commands,
    mut creator: ResMut<Creator>,
    player: Query<&GlobalTransform, With<PrimaryUser>>,
    mut demos: Query<(Entity, &mut AvatarSelection), With<DemoAvatar>>,
    mut config: ResMut<AppConfig>,
    (children, processed, drawn_meshes): (
        Query<&Children>,
        Query<&InheritedVisibility, With<AvatarProcessed>>,
        Query<&ViewVisibility, With<Mesh3d>>,
    ),
) {
    let Some(Ok(args)) = cmd.take() else { return };
    let mut count = demos.iter().len();
    // despawned at the end of the frame: not counted in this reply
    let mut removed = Vec::new();
    let mut rng = rand::thread_rng();
    match args.action {
        Some(DemoAction::MaleOnly { enabled }) => creator.male_only = enabled,
        Some(DemoAction::Wearables { urns }) => {
            let wearables: Vec<_> = urns.into_iter().filter(|s| !s.is_empty()).collect();
            if wearables.len() > 3 {
                cmd.reply_failed("supply up to three wearable URNs");
                return;
            }
            creator.wearables = wearables;
        }
        Some(DemoAction::Catalog { urns }) => {
            if urns.is_empty() {
                creator.catalog.clear();
            } else {
                creator
                    .catalog
                    .extend(urns.into_iter().filter(|s| !s.is_empty()));
            }
        }
        Some(DemoAction::Cap { max }) => {
            // for this run only: the config file keeps the player's cap
            match max {
                Some(count) => config.override_for_run(ConfigValue::MaxAvatars {
                    count,
                    unlimited: false,
                }),
                // read first: a mutable borrow alone would apply and save the settings again
                None if config.is_overridden(ConfigField::MaxAvatars) => {
                    config.end_override(ConfigField::MaxAvatars)
                }
                None => (),
            }
        }
        Some(DemoAction::Layout { layout }) => creator.layout = layout,
        Some(DemoAction::Seed { seed }) => creator.seed = seed,
        Some(DemoAction::Emote { name }) => {
            if !CREATOR_EMOTES.iter().any(|(_, value)| *value == name) {
                cmd.reply_failed("unknown creator emote");
                return;
            }
            creator.emote = (name != "none").then_some(name);
        }
        Some(DemoAction::Clear | DemoAction::RemoveRandom) => {
            let n = if matches!(args.action, Some(DemoAction::Clear)) {
                count
            } else {
                rng.gen_range(0..=count)
            };
            removed = demos.iter().map(|(e, _)| e).choose_multiple(&mut rng, n);
            for entity in &removed {
                commands.entity(*entity).despawn();
            }
            count -= n;
            if count == 0 {
                // a population spawned after a clear stands where the first one stood
                creator.next = 0;
            }
        }
        Some(DemoAction::Randomize) => {
            for (_, mut selection) in &mut demos {
                selection.shape.0.wearables =
                    random_wearables(&mut SplitMix64(rng.gen()), &creator.catalog);
            }
        }
        Some(action @ (DemoAction::Spawn { .. } | DemoAction::Male | DemoAction::Female)) => {
            let n = match action {
                DemoAction::Spawn { count } => count,
                _ => 1,
            };
            if n == 0 || n > MAX_DEMOS.saturating_sub(count) {
                cmd.reply_failed(format!("choose a positive count that keeps the demo population at or below {MAX_DEMOS}"));
                return;
            }
            let Ok(player) = player.single() else {
                cmd.reply_failed("player unavailable");
                return;
            };
            for _ in 0..n {
                let index = creator.next;
                creator.next += 1;
                let (male, wearables) = if matches!(action, DemoAction::Spawn { .. }) {
                    let seed = creator
                        .seed
                        .map_or_else(|| rng.gen(), |seed| look_seed(seed, index));
                    random_look(seed, creator.male_only, &creator.catalog)
                } else {
                    (
                        matches!(action, DemoAction::Male),
                        creator.wearables.clone(),
                    )
                };
                let slot = index % MAX_DEMOS as u64;
                spawn_demo(
                    &mut commands,
                    index,
                    male,
                    wearables,
                    player.translation() + demo_offset(creator.layout, slot),
                    creator.emote.as_deref(),
                );
            }
            count += n;
        }
        None => {}
    }
    // demo avatars with a finished build: a measurement waits for these to reach the count.
    // Of those, `shown` are not hidden (by the cap, say) and `drawn` have a mesh in some view
    // this frame, the camera's or a shadow's
    let (mut built, mut shown, mut drawn) = (0, 0, 0);
    for (entity, _) in demos.iter().filter(|(entity, _)| !removed.contains(entity)) {
        let Some(build) = children
            .get(entity)
            .ok()
            .and_then(|children| children.iter().find(|child| processed.contains(*child)))
        else {
            continue;
        };
        built += 1;
        if processed.get(build).is_ok_and(|shown| shown.get()) {
            shown += 1;
            if children
                .iter_descendants(build)
                .any(|mesh| drawn_meshes.get(mesh).is_ok_and(|drawn| drawn.get()))
            {
                drawn += 1;
            }
        }
    }
    cmd.reply_ok(json!({"count":count, "built":built, "shown":shown, "drawn":drawn, "cap":cap_json(config.avatar_cap()), "sessionCap":config.is_overridden(ConfigField::MaxAvatars).then(|| cap_json(config.avatar_cap())), "layout":creator.layout.name(), "seed":creator.seed, "maleOnly":creator.male_only, "wearables":creator.wearables.join(","), "catalog":creator.catalog.len(), "emote":creator.emote.as_deref().unwrap_or("none")}).to_string());
}

/// One demo avatar standing at `translation`: a stand-in player with its nametag, every other one
/// with a claimed name, looping `emote` when given.
fn spawn_demo(
    commands: &mut Commands,
    index: u64,
    male: bool,
    wearables: Vec<String>,
    translation: Vec3,
    emote: Option<&str>,
) {
    let shape = AvatarShape(PbAvatarShape {
        id: format!("debug-avatar-{index}"),
        body_shape: Some(format!(
            "{BASE_AVATARS}{}",
            if male { "BaseMale" } else { "BaseFemale" }
        )),
        wearables,
        ..default()
    });
    let attach_points = AttachPoints::new(commands);
    let claimed = index & 1 == 0;
    let name = format!("Demo{index}");
    let address = format!("{index:040x}");
    let nametag = NametagContent {
        suffix: if claimed {
            String::new()
        } else {
            format!("#{index:04x}")
        },
        color: name_color(&name, &address, claimed),
        verified: claimed,
        official: false,
        name,
        scale: 1.0,
    };
    let mut entity = commands.spawn((
        DemoAvatar,
        Transform::from_translation(translation),
        Visibility::Inherited,
        AvatarDynamicState::default(),
        AvatarSelection {
            scene: None,
            shape,
            automatic_delete: false,
            disable_dither: false,
        },
        nametag,
    ));
    entity
        .add_children(&attach_points.entities())
        .insert(attach_points);
    if let Some(name) = emote {
        entity.insert(EmoteCommand {
            urn: format!("urn:decentraland:off-chain:base-emotes:{name}"),
            timestamp: 1,
            r#loop: true,
            mask: EmoteMask::FullBody,
        });
    }
}

/// The seed of the benchmark crowd's looks: the crowd is `/avatar_demo seed 1` then
/// `spawn <count>` with no catalog and male-only off, as the avatar sweep's defaults are.
const AUTOPILOT_CROWD_SEED: u64 = 1;

/// The benchmark crowd ([`AutopilotCrowd`]): on the first `Measuring` frame, `count` demo avatars
/// with seeded looks in the grid in front of where the player faces, and no Max Avatars cap for
/// the run, so every one of them is built and drawn (and every other avatar in the realm is
/// shown too). The resource goes once they are spawned, which ends the system. The app assembly
/// checks `count` against [`AUTOPILOT_MAX_AVATARS`] before inserting it.
fn spawn_autopilot_crowd(
    mut commands: Commands,
    crowd: Res<AutopilotCrowd>,
    phase: Res<AutopilotPhase>,
    player: Query<&GlobalTransform, With<PrimaryUser>>,
    mut config: ResMut<AppConfig>,
) {
    if *phase != AutopilotPhase::Measuring {
        return;
    }
    let Ok(player) = player.single() else {
        return;
    };
    commands.remove_resource::<AutopilotCrowd>();
    config.override_for_run(ConfigValue::MaxAvatars {
        count: NO_AVATAR_CAP,
        unlimited: false,
    });
    // the grid stands in front of where the player faces, so the camera sees it whatever the
    // realm's spawn heading
    let (yaw, _, _) = player.rotation().to_euler(EulerRot::YXZ);
    let facing = Quat::from_rotation_y(yaw);
    for index in 0..crowd.count as u64 {
        let (male, wearables) = random_look(look_seed(AUTOPILOT_CROWD_SEED, index), false, &[]);
        spawn_demo(
            &mut commands,
            index,
            male,
            wearables,
            player.translation() + facing * demo_offset(DemoLayout::Grid, index),
            None,
        );
    }
    info!(target: common::autopilot::LOG_TARGET, "spawned a crowd of {} demo avatars", crowd.count);
}

/// Temporarily render a fetched profile's appearance on the local player.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/avatar_look")]
struct LookCommand {
    address: Option<String>,
}

#[derive(Component)]
struct PendingProfile(Address);
#[derive(Component)]
struct DisplayedProfile(Address);

fn forget_displayed_profile(
    mut commands: Commands,
    changed: Query<Entity, (Changed<UserProfile>, With<DisplayedProfile>)>,
) {
    for entity in &changed {
        commands.entity(entity).try_remove::<DisplayedProfile>();
    }
}
#[derive(Component)]
struct MissingProfile(Address);

fn look_command(
    mut cmd: ConsoleCommand<LookCommand>,
    mut commands: Commands,
    player: Query<
        (
            Entity,
            &UserProfile,
            Option<&PendingProfile>,
            Option<&DisplayedProfile>,
            Option<&MissingProfile>,
        ),
        With<PrimaryUser>,
    >,
) {
    let Some(Ok(args)) = cmd.take() else { return };
    let Ok((entity, own, pending, displayed, missing)) = player.single() else {
        cmd.reply_failed("local profile unavailable");
        return;
    };
    match args.address.as_deref() {
        Some("reset") => {
            let mut shape = AvatarShape::from(own);
            shape.0.name = None;
            commands
                .entity(entity)
                .insert(shape)
                .remove::<(PendingProfile, DisplayedProfile, MissingProfile)>();
            cmd.reply_ok("restored own appearance");
        }
        Some(raw) => match raw.parse::<Address>() {
            Ok(address) => {
                commands
                    .entity(entity)
                    .insert(PendingProfile(address))
                    .remove::<MissingProfile>();
                cmd.reply_ok(format!("loading appearance for {address:#x}"));
            }
            Err(_) => cmd.reply_failed("expected a wallet address or reset"),
        },
        None => {
            let status = if pending.is_some() {
                "loading"
            } else if missing.is_some() {
                "profile unavailable"
            } else if displayed.is_some() {
                "preview"
            } else {
                "own profile"
            };
            cmd.reply_ok(json!({"status":status, "requested":pending.map(|p| p.0).or(missing.map(|p| p.0)).map(|a| format!("{a:#x}")), "displayed":displayed.map(|p| format!("{:#x}",p.0)).unwrap_or_else(|| own.content.eth_address.clone()),
                "unavailable":{"requested":"No pending profile request."}}).to_string());
        }
    }
}

fn fetch_look(
    mut commands: Commands,
    mut profiles: ProfileManager,
    players: Query<(Entity, &UserProfile, &PendingProfile), With<PrimaryUser>>,
) {
    for (entity, own, pending) in &players {
        match profiles.get_data(pending.0) {
            Ok(Some(profile)) => {
                let mut shape = AvatarShape::from(profile);
                shape.0.id.clone_from(&own.content.eth_address);
                shape.0.name = None;
                commands
                    .entity(entity)
                    .remove::<PendingProfile>()
                    .insert((DisplayedProfile(pending.0), shape));
            }
            Ok(None) => {}
            Err(_) => {
                commands
                    .entity(entity)
                    .remove::<PendingProfile>()
                    .insert(MissingProfile(pending.0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_seed_gives_each_index_the_same_look() {
        let look = |seed: u64| random_look(seed, false, &[]);
        assert_eq!(look(7), look(7));
        // and different indexes differ
        assert!((0..20).any(|index| look(index) != look(7)));
        for index in [0, 1, 511, 1023] {
            let mut wearables = look(look_seed(AUTOPILOT_CROWD_SEED, index)).1;
            assert_eq!(wearables.len(), 8);
            wearables.sort();
            wearables.dedup();
            assert_eq!(wearables.len(), 8, "distinct wearables");
        }
        // male-only changes the body, never the wearables
        assert_eq!(random_look(7, true, &[]).1, look(7).1);
    }

    #[test]
    fn the_look_generator_is_splitmix64() {
        // the reference sequence for seed 0: a seeded look survives a dependency bump
        let mut rng = SplitMix64(0);
        assert_eq!(rng.next(), 0xE220_A839_7B1D_CDAF);
        assert_eq!(rng.next(), 0x6E78_9E6A_A1B9_65F4);
        assert_eq!(rng.next(), 0x06C4_5D18_8009_454F);
    }

    #[test]
    fn a_cap_is_a_number_in_range_or_all() {
        assert_eq!(parse_cap("all"), Ok(NO_AVATAR_CAP));
        assert_eq!(parse_cap("20"), Ok(20));
        assert_eq!(parse_cap(&MAX_CAP.to_string()), Ok(MAX_CAP));
        assert!(parse_cap("0").is_err());
        assert!(parse_cap(&(MAX_CAP + 1).to_string()).is_err());
        assert_eq!(cap_json(NO_AVATAR_CAP), json!("all"));
        assert_eq!(cap_json(20), json!(20));
    }

    #[test]
    fn neighbouring_seeds_are_different_crowds() {
        assert_eq!(look_seed(1, 0), 1);
        assert_ne!(look_seed(1, 1), look_seed(2, 0));
        assert_ne!(look_seed(1, 2), look_seed(2, 1));
    }

    #[test]
    fn the_grid_stands_in_front_of_the_player() {
        for slot in 0..MAX_DEMOS as u64 {
            assert!(demo_offset(DemoLayout::Grid, slot).z <= -2.0);
        }
    }

    #[test]
    fn a_grid_row_fills_from_straight_ahead_outwards() {
        let row: Vec<_> = (0..GRID_COLUMNS)
            .map(|slot| demo_offset(DemoLayout::Grid, slot).x)
            .collect();
        assert!(row[0].abs() < 0.01);
        assert!(row[1] > 0.0 && row[2] < 0.0);
        // no avatar stands closer to the centre than the one before it
        assert!(row.windows(2).all(|pair| pair[0].abs() <= pair[1].abs()));
        // and no two share a place
        for (i, a) in row.iter().enumerate() {
            assert!(row[i + 1..]
                .iter()
                .all(|b| (a - b).abs() > GRID_SPACING / 2.0));
        }
    }

    #[test]
    fn the_around_layout_surrounds_the_player_nearest_first() {
        let offsets: Vec<_> = (0..200)
            .map(|slot| demo_offset(DemoLayout::Around, slot))
            .collect();
        // each avatar stands further out than the one before
        assert!(offsets
            .windows(2)
            .all(|pair| pair[0].length() < pair[1].length()));
        // and they are on every side of the player
        for side in [Vec3::X, Vec3::NEG_X, Vec3::Z, Vec3::NEG_Z] {
            let on_side = offsets.iter().filter(|o| o.dot(side) > 0.0).count();
            assert!((80..=120).contains(&on_side), "{on_side} towards {side}");
        }
    }
}
