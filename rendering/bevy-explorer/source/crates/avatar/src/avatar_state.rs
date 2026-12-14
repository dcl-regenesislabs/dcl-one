//! `/avatar_state`: what avatars are selected to wear, what was built from that and what they are
//! playing, as JSON for end-to-end tests (docs/guidelines/running.md, "Test commands").

use alloy_core::primitives::Address;
use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use collectibles::{wearables::WearableCategory, Collectibles, Emote};
use common::{
    structs::{EmoteMask, PlayerAddress, PrimaryUser},
    util::AsH160,
};
use comms::global_crdt::ForeignPlayer;
use console::{AddDebugSection, DebugInput, DebugInputKind, DebugSection, DoAddConsoleCommand};
use scene_runner::{initialize_scene::SuperUserScene, SceneEntity};
use serde_json::{json, Value};

use crate::{
    animate::{ActiveEmote, ActiveEmoteSource, EmotePlayback, MaskedEmote},
    avatar_texture::BoothAvatar,
    requested_body, AvatarDefinition, AvatarLoadFailures, AvatarLoaded, AvatarProcessed,
    AvatarSelection, PreviousAvatar,
};

pub(super) struct AvatarStatePlugin;

impl Plugin for AvatarStatePlugin {
    fn build(&self, app: &mut App) {
        app.add_console_command::<AvatarStateCommand, _>(avatar_state_cmd);

        app.add_debug_section(DebugSection {
            title: "Avatar",
            query: "/avatar_state --panel",
            fields: &[
                ("Body shape", "rendered.bodyShape"),
                ("Address", "address"),
                ("Rendered wearables", "rendered.wearables"),
                ("Hidden slots", "rendered.hidden"),
                ("Equipped emotes", "selected.emotes"),
                ("Animation", "emote.urn"),
                ("Animation source", "emote.source"),
            ],
            actions: &[(
                "Play wave",
                "/emote urn:decentraland:off-chain:base-emotes:wave",
            )],
            inputs: &[DebugInput {
                label: "Play emote (URN or equipped slot)",
                field: "",
                command: "/emote {value}",
                kind: DebugInputKind::Text,
            }],
        });
    }
}

/// Report, as JSON, what avatars are selected to wear, what was built from that and the emote they
/// play: the local player's, all of them, or the player with an address
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/avatar_state")]
struct AvatarStateCommand {
    /// `all`, or a player's address; the local player's avatar by default
    target: Option<String>,
    /// Read the local player's completed model and explain any missing panel readings.
    #[arg(long, conflicts_with = "target")]
    panel: bool,
}

/// What an avatar is. Declared in the order a report lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    /// the local player
    Player,
    /// a player connected through comms
    OtherPlayer,
    /// an avatar a scene put in its own world (an NPC)
    SceneAvatar,
    /// the HUD's own avatar: one of a super-user scene (the bridge scene draws the Backpack's and
    /// the lobby's) or a photo booth's
    Preview,
    /// none of the above
    Other,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Player => "player",
            Kind::OtherPlayer => "otherPlayer",
            Kind::SceneAvatar => "sceneAvatar",
            Kind::Preview => "preview",
            Kind::Other => "other",
        }
    }
}

#[derive(Debug, PartialEq)]
enum Target {
    Player,
    All,
    Address(Address),
}

impl Target {
    fn parse(arg: Option<&str>) -> Result<Self, String> {
        match arg {
            None => Ok(Self::Player),
            Some("all") => Ok(Self::All),
            Some(address) => address
                .as_h160()
                .map(Self::Address)
                .ok_or_else(|| format!("`{address}` is neither `all` nor an address")),
        }
    }

    fn selects(&self, kind: Kind, address: Option<Address>) -> bool {
        match self {
            Target::Player => kind == Kind::Player,
            Target::All => true,
            Target::Address(wanted) => address == Some(*wanted),
        }
    }
}

/// One avatar's report, as plain data
struct AvatarReport {
    kind: Kind,
    address: Option<Address>,
    selected: Selected,
    /// `None` until the avatar's look has resolved far enough to start building
    rendered: Option<Rendered>,
    /// the full-body slot; `None` until the avatar has animated once
    emote: Option<EmoteState>,
    /// the upper-body emote overlaying it, while one plays
    upper_body_emote: Option<EmoteState>,
    load_failures: LoadFailures,
}

/// The files the avatar could not be built from, which its builds leave out
#[derive(Default)]
struct LoadFailures {
    bodies: Vec<String>,
    wearables: Vec<String>,
    /// wearables, defaults too, whose fetch failed in the last pass
    fetches: Vec<String>,
    /// both the selected body and the default body failed: nothing renders
    no_body: bool,
}

impl LoadFailures {
    fn read(failures: Option<&AvatarLoadFailures>, selection: &AvatarSelection) -> Self {
        let Some(failures) = failures else {
            return Self::default();
        };
        let [bodies, wearables, fetches] = failures.sorted();
        Self {
            bodies,
            wearables,
            fetches,
            no_body: AvatarLoadFailures::body(Some(failures), requested_body(&selection.shape.0))
                .is_none(),
        }
    }
}

/// What the avatar is told to wear, as written: not resolved, not defaulted
struct Selected {
    body_shape: Option<String>,
    wearables: Vec<String>,
    emotes: Vec<String>,
    force_render: Vec<String>,
    /// a scene's avatar shape overrides the profile's
    from_scene: bool,
}

/// What was built: the wearables that show (the selection's resolved and defaulted, less what
/// others hide) and what is hidden
struct Rendered {
    processed: bool,
    body_shape: String,
    /// (category slot, urn)
    wearables: Vec<(&'static str, String)>,
    hidden: Vec<&'static str>,
}

struct EmoteState {
    urn: String,
    source: &'static str,
    repeat: bool,
    finished: bool,
    mask: &'static str,
    /// An idle pose, which a triggered emote takes over: a scene's movement animation outranks
    /// one only while it is not idle.
    idle: bool,
}

impl AvatarReport {
    fn to_json(&self) -> Value {
        json!({
            "kind": self.kind.name(),
            "address": self.address.map(|address| format!("{address:#x}")),
            "selected": {
                "bodyShape": self.selected.body_shape,
                "wearables": self.selected.wearables,
                "emotes": self.selected.emotes,
                "forceRender": self.selected.force_render,
                "fromScene": self.selected.from_scene,
            },
            "rendered": self.rendered.as_ref().map(|rendered| json!({
                "processed": rendered.processed,
                "bodyShape": rendered.body_shape,
                "wearables": rendered
                    .wearables
                    .iter()
                    .map(|(category, urn)| json!({ "category": category, "urn": urn }))
                    .collect::<Vec<_>>(),
                "hidden": rendered.hidden,
            })),
            "emote": self.emote.as_ref().map(EmoteState::to_json),
            "upperBodyEmote": self.upper_body_emote.as_ref().map(EmoteState::to_json),
            "loadFailures": {
                "bodies": self.load_failures.bodies,
                "wearables": self.load_failures.wearables,
                "fetches": self.load_failures.fetches,
                "noBody": self.load_failures.no_body,
            },
        })
    }
}

impl EmoteState {
    fn to_json(&self) -> Value {
        json!({
            "urn": self.urn,
            "source": self.source,
            "repeat": self.repeat,
            "finished": self.finished,
            "mask": self.mask,
            "idle": self.idle,
        })
    }
}

fn source_name(source: ActiveEmoteSource) -> &'static str {
    match source {
        ActiveEmoteSource::VelocitySelected => "velocitySelected",
        ActiveEmoteSource::TriggeredEmote => "triggeredEmote",
        ActiveEmoteSource::SceneMovementAnim => "sceneMovementAnim",
    }
}

fn mask_name(mask: EmoteMask) -> &'static str {
    match mask {
        EmoteMask::FullBody => "fullBody",
        EmoteMask::UpperBody => "upperBody",
    }
}

/// The slots of the hidden categories, in a fixed order
fn hidden_slots<'a>(hides: impl IntoIterator<Item = &'a WearableCategory>) -> Vec<&'static str> {
    let mut slots: Vec<_> = hides.into_iter().map(|category| category.slot).collect();
    slots.sort_unstable();
    slots
}

fn avatar_state_cmd(
    mut input: ConsoleCommand<AvatarStateCommand>,
    avatars: Query<(
        Entity,
        &AvatarSelection,
        Option<&Children>,
        Option<&PreviousAvatar>,
        Option<(&ActiveEmote, &MaskedEmote)>,
        Has<PrimaryUser>,
        Has<ForeignPlayer>,
        Option<&PlayerAddress>,
        Option<&SceneEntity>,
        Has<BoothAvatar>,
        Has<crate::RetryRenderAvatar>,
        Option<&AvatarLoadFailures>,
    )>,
    renders: Query<(&AvatarDefinition, Has<AvatarProcessed>, Has<AvatarLoaded>)>,
    super_user_scenes: Query<(), With<SuperUserScene>>,
    // read-only, so the command's every-frame check runs beside the emote systems
    emotes: Res<Collectibles<Emote>>,
) {
    let Some(Ok(command)) = input.take() else {
        return;
    };
    let target = match Target::parse(command.target.as_deref()) {
        Ok(target) => target,
        Err(message) => {
            input.reply_failed(message);
            return;
        }
    };

    let emote_state =
        |playback: &EmotePlayback, source: ActiveEmoteSource, idle: bool| EmoteState {
            urn: emotes.source_urn(&playback.urn).to_owned(),
            source: source_name(source),
            repeat: playback.repeat,
            finished: playback.finished,
            mask: mask_name(playback.mask),
            idle,
        };

    let mut reports = Vec::new();
    for (
        entity,
        selection,
        children,
        previous,
        emote,
        is_primary,
        is_foreign,
        address,
        scene_entity,
        is_booth,
        resolving,
        failures,
    ) in &avatars
    {
        let kind = if is_primary {
            Kind::Player
        } else if is_foreign {
            Kind::OtherPlayer
        } else if let Some(scene_entity) = scene_entity {
            if super_user_scenes.contains(scene_entity.root) {
                Kind::Preview
            } else {
                Kind::SceneAvatar
            }
        } else if is_booth {
            Kind::Preview
        } else {
            Kind::Other
        };
        let address = address.map(|&PlayerAddress(address)| address);
        if !target.selects(kind, address) {
            continue;
        }

        // the newest build: while a new look loads, the one it replaces stays on show
        let render = children
            .and_then(|children| {
                children.iter().rfind(|child| {
                    previous.is_none_or(|previous| previous.0 != *child) && renders.contains(*child)
                })
            })
            .and_then(|child| renders.get(child).ok());

        let load_failures = LoadFailures::read(failures, selection);
        let render_reason = match render {
            _ if load_failures.no_body => {
                "Neither the avatar's body nor the default body could be built."
            }
            Some(_) => "The avatar model is being built.",
            None if resolving => "Resolving the avatar's body and wearables.",
            None => "No avatar model has been built.",
        };
        // A replacement is reported by the inventory immediately. The panel reports the
        // model the renderer has finished, which may still be the preceding one.
        let render = if command.panel && !render.is_some_and(|(_, done, loaded)| done && loaded) {
            previous
                .and_then(|previous| renders.get(previous.0).ok())
                .filter(|(_, done, loaded)| *done && *loaded)
        } else {
            render
        };
        let shape = &selection.shape.0;
        let report = AvatarReport {
            kind,
            address,
            selected: Selected {
                body_shape: shape.body_shape.clone(),
                wearables: shape.wearables.clone(),
                emotes: shape.emotes.clone(),
                force_render: shape.force_render.clone(),
                from_scene: selection.scene.is_some(),
            },
            rendered: render.map(|(definition, processed, _)| {
                let definition = &definition.render;
                Rendered {
                    processed,
                    body_shape: definition.body_shape.clone(),
                    wearables: definition
                        .wearables
                        .iter()
                        .map(|(urn, wearable)| (wearable.category.slot, urn.to_string()))
                        .collect(),
                    hidden: hidden_slots(&definition.hides),
                }
            }),
            emote: emote.map(|(active, _)| emote_state(active, active.source(), active.is_idle())),
            upper_body_emote: emote
                .and_then(|(_, masked)| masked.active_request())
                .map(|playback| emote_state(playback, ActiveEmoteSource::TriggeredEmote, false)),
            load_failures,
        };
        if command.panel {
            let mut state = report.to_json();
            state["unavailable"] = json!({
                "rendered": render_reason,
                "emote": "No active full-body animation.",
                "address": "No local profile address.",
            });
            input.reply_ok(state.to_string());
            return;
        }
        reports.push((entity, report));
    }

    if command.panel {
        input.reply_ok(
            json!({"unavailable":{"":"No local avatar appearance selected."}}).to_string(),
        );
        return;
    }
    reports.sort_by_key(|(entity, report)| (report.kind, report.address, *entity));
    input.reply_ok(
        Value::Array(reports.iter().map(|(_, report)| report.to_json()).collect()).to_string(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADDRESS: &str = "0x00000000000000000000000000000000000000a1";

    #[test]
    fn panel_tracks_only_the_local_player_and_preserves_the_console_inventory() {
        use bevy_console::{ConsoleCommandEntered, PrintConsoleLine};
        use std::sync::{mpsc, Arc};

        let mut app = App::new();
        app.add_event::<ConsoleCommandEntered>()
            .add_event::<PrintConsoleLine>()
            .init_resource::<Collectibles<Emote>>()
            .add_systems(Update, avatar_state_cmd);
        let query = |app: &mut App, args: &[&str]| {
            let (tx, rx) = mpsc::channel();
            app.world_mut().send_event(ConsoleCommandEntered {
                command_name: "/avatar_state".into(),
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                responder: Some(Arc::new(move |result| tx.send(result).unwrap())),
            });
            app.update();
            serde_json::from_str::<Value>(&rx.try_recv().unwrap().unwrap()).unwrap()
        };
        let selection = || AvatarSelection {
            scene: None,
            shape: crate::AvatarShape(default()),
            automatic_delete: false,
            disable_dither: false,
        };
        app.world_mut().spawn(selection());
        assert_eq!(query(&mut app, &[]), json!([]));
        assert!(query(&mut app, &["--panel"])["unavailable"][""].is_string());

        let player = app
            .world_mut()
            .spawn((
                PrimaryUser::default(),
                selection(),
                crate::RetryRenderAvatar,
            ))
            .id();
        let panel = query(&mut app, &["--panel"]);
        assert_eq!(panel["kind"], "player");
        assert!(panel["rendered"].is_null());
        assert_eq!(
            panel["unavailable"]["rendered"],
            "Resolving the avatar's body and wearables."
        );
        let all = query(&mut app, &["all"]);
        assert_eq!(all.as_array().unwrap().len(), 2);
        assert_eq!(all[0]["kind"], "player");
        assert!(all[0].get("unavailable").is_none());
        assert_eq!(query(&mut app, &[])[0], all[0]);
        assert_eq!(all[0]["loadFailures"]["noBody"], false);

        // the default body failed too: the player has no body to build
        let default_body = collectibles::base_wearables::default_bodyshape_urn();
        let hat = collectibles::wearables::WearableUrn::new(
            "urn:decentraland:off-chain:base-avatars:cap",
        )
        .unwrap();
        app.world_mut()
            .entity_mut(player)
            .insert(AvatarLoadFailures {
                bodies: [(default_body.clone(), false)].into_iter().collect(),
                fetches: [(hat.clone(), false)].into_iter().collect(),
                ..default()
            });
        let panel = query(&mut app, &["--panel"]);
        assert_eq!(panel["loadFailures"]["noBody"], true);
        assert_eq!(
            panel["loadFailures"]["bodies"],
            json!([default_body.to_string()])
        );
        assert_eq!(panel["loadFailures"]["fetches"], json!([hat.to_string()]));
        assert_eq!(
            panel["unavailable"]["rendered"],
            "Neither the avatar's body nor the default body could be built."
        );
    }

    fn report() -> AvatarReport {
        AvatarReport {
            kind: Kind::OtherPlayer,
            address: ADDRESS.as_h160(),
            selected: Selected {
                body_shape: Some("urn:decentraland:off-chain:base-avatars:BaseFemale".to_owned()),
                wearables: vec!["urn:decentraland:off-chain:base-avatars:f_eyes_00".to_owned()],
                emotes: vec![String::new(), "wave".to_owned()],
                force_render: vec!["hair".to_owned()],
                from_scene: false,
            },
            rendered: Some(Rendered {
                processed: true,
                body_shape: "urn:decentraland:off-chain:base-avatars:basefemale".to_owned(),
                wearables: vec![(
                    "eyes",
                    "urn:decentraland:off-chain:base-avatars:f_eyes_00".to_owned(),
                )],
                hidden: vec!["feet", "hat"],
            }),
            emote: Some(EmoteState {
                urn: "idle_male".to_owned(),
                source: "velocitySelected",
                repeat: true,
                finished: false,
                mask: "fullBody",
                idle: true,
            }),
            upper_body_emote: None,
            load_failures: LoadFailures {
                bodies: Vec::new(),
                wearables: vec!["urn:decentraland:off-chain:base-avatars:cap".to_owned()],
                fetches: vec!["urn:decentraland:off-chain:base-avatars:f_eyes_00".to_owned()],
                no_body: false,
            },
        }
    }

    #[test]
    fn a_report_is_camel_case_json() {
        assert_eq!(
            report().to_json(),
            json!({
                "kind": "otherPlayer",
                "address": ADDRESS,
                "selected": {
                    "bodyShape": "urn:decentraland:off-chain:base-avatars:BaseFemale",
                    "wearables": ["urn:decentraland:off-chain:base-avatars:f_eyes_00"],
                    "emotes": ["", "wave"],
                    "forceRender": ["hair"],
                    "fromScene": false,
                },
                "rendered": {
                    "processed": true,
                    "bodyShape": "urn:decentraland:off-chain:base-avatars:basefemale",
                    "wearables": [{
                        "category": "eyes",
                        "urn": "urn:decentraland:off-chain:base-avatars:f_eyes_00",
                    }],
                    "hidden": ["feet", "hat"],
                },
                "emote": {
                    "urn": "idle_male",
                    "source": "velocitySelected",
                    "repeat": true,
                    "finished": false,
                    "mask": "fullBody",
                    "idle": true,
                },
                "upperBodyEmote": null,
                "loadFailures": {
                    "bodies": [],
                    "wearables": ["urn:decentraland:off-chain:base-avatars:cap"],
                    "fetches": ["urn:decentraland:off-chain:base-avatars:f_eyes_00"],
                    "noBody": false,
                },
            })
        );
    }

    #[test]
    fn an_avatar_not_built_yet_has_no_rendered_part() {
        let report = AvatarReport {
            kind: Kind::SceneAvatar,
            address: None,
            rendered: None,
            emote: None,
            ..report()
        };
        let json = report.to_json();
        assert_eq!(json["kind"], "sceneAvatar");
        assert_eq!(json["address"], Value::Null);
        assert_eq!(json["rendered"], Value::Null);
        assert_eq!(json["emote"], Value::Null);
        assert_eq!(json["selected"]["wearables"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn hidden_categories_list_in_a_fixed_order() {
        assert_eq!(
            hidden_slots(&[
                WearableCategory::HAT,
                WearableCategory::FEET,
                WearableCategory::BODY_SHAPE,
            ]),
            ["body_shape", "feet", "hat"]
        );
        assert!(hidden_slots(&[]).is_empty());
    }

    #[test]
    fn the_target_is_the_player_all_or_an_address() {
        assert_eq!(Target::parse(None), Ok(Target::Player));
        assert_eq!(Target::parse(Some("all")), Ok(Target::All));
        let address = ADDRESS.as_h160().unwrap();
        assert_eq!(Target::parse(Some(ADDRESS)), Ok(Target::Address(address)));
        // an address, with or without its prefix and in any case
        assert_eq!(
            Target::parse(Some("00000000000000000000000000000000000000A1")),
            Ok(Target::Address(address))
        );
        assert!(Target::parse(Some("0x1234")).is_err());
        assert!(Target::parse(Some("everyone")).is_err());
    }

    #[test]
    fn a_target_selects_the_avatars_it_names() {
        let address = ADDRESS.as_h160();
        let other = "0x00000000000000000000000000000000000000b2".as_h160();
        let by_address = Target::Address(address.unwrap());

        assert!(Target::Player.selects(Kind::Player, address));
        assert!(!Target::Player.selects(Kind::OtherPlayer, address));
        assert!(!Target::Player.selects(Kind::Preview, None));

        assert!(Target::All.selects(Kind::SceneAvatar, None));
        assert!(Target::All.selects(Kind::Preview, None));

        assert!(by_address.selects(Kind::OtherPlayer, address));
        // the local player is found by address too
        assert!(by_address.selects(Kind::Player, address));
        assert!(!by_address.selects(Kind::OtherPlayer, other));
        assert!(!by_address.selects(Kind::SceneAvatar, None));
    }
}
