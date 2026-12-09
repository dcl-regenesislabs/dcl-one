//! The self-preview session for the HUD: the launch lists are checked once at launch
//! ([`from_launch`]), `GetSelfPreview` answers them, and `--force-open-backpack` opens the Backpack
//! once the player first stands in the world with nothing over it. Builder collections register
//! through [`builder`].

mod builder;

use bevy::prelude::*;
use bevy_console::ConsoleCommand;
pub use builder::{item_urn, PreviewCollections};
use collectibles::{emotes::EmoteUrn, wearables::WearableUrn};
use common::{inputs::SystemAction, self_preview::SelfPreview};
use comms::profile::{outfits::OutfitsState, CurrentUserProfile};
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand};
use input_manager::SystemActionStreams;
use ipfs::IpfsResource;
use serde_json::json;
use system_bridge::{SelfPreviewEventKind, SelfPreviewOptions, SystemApi};

pub(crate) struct SelfPreviewPlugin;

impl Plugin for SelfPreviewPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SystemActionStreams>()
            .init_resource::<SelfPreview>()
            .init_resource::<PreviewCollections>()
            .init_resource::<builder::EventSenders>()
            .add_systems(
                Update,
                (
                    answer_self_preview,
                    force_open_backpack,
                    builder::set_preview_collection,
                    builder::report_denied,
                ),
            )
            .add_console_command::<SelfPreviewStateCommand, _>(self_preview_state)
            .add_console_command::<SelfPreviewCommand, _>(self_preview_command)
            .add_debug_section(DebugSection {
                title: "Self preview",
                query: "/self_preview_state",
                fields: &[
                    ("Session active", "active"),
                    ("Builder collections", "builderCollections"),
                    ("Registered collections (id / state / items)", "collections"),
                    ("Grant seconds left (per collection)", "grantSecondsLeft"),
                    ("File host", "fileHost"),
                    ("Registered items (wearables / emotes)", "registeredItems"),
                    ("Private reads (ok / denied)", "privateReads"),
                    ("Preview wearable URNs", "wearables"),
                    ("Preview emote URNs", "emotes"),
                    ("Skipped launch values", "skipped"),
                    (
                        "Backpack opened at landing (asked / sent)",
                        "forceOpenBackpack",
                    ),
                    ("Profile edits kept local", "localEdits"),
                    ("Outfit saves refused", "refusedOutfits"),
                ],
                actions: &[("Renew grants now", "/self_preview renew")],
                inputs: &[],
            });
    }
}

/// `--force-open-backpack`: inserted at launch, spent on the first landing.
#[derive(Resource, Default)]
pub struct ForceOpenBackpack {
    sent: bool,
}

/// The session from the launch options: each URN must parse as a wearable or an emote. Returns
/// a warning for each value left out.
pub fn from_launch(
    collections: Option<&str>,
    wearables: Option<&str>,
    emotes: Option<&str>,
) -> (SelfPreview, Vec<String>) {
    common::self_preview::parse(
        collections,
        wearables,
        emotes,
        &|urn| {
            safe_urn(urn)
                .then(|| WearableUrn::new_quiet(urn).ok())
                .flatten()
                .map(|u| u.as_str().to_owned())
        },
        &|urn| {
            safe_urn(urn)
                .then(|| EmoteUrn::new_quiet(urn).ok())
                .flatten()
                .map(|u| u.as_str().to_owned())
        },
    )
}

/// A `urn:` value whose segments hold only URN-safe characters, so it can reach a catalyst query
/// as given. The collection parsers take any other value as an id of an unknown source.
fn safe_urn(value: &str) -> bool {
    let Some((scheme, rest)) = value.split_once(':') else {
        return false;
    };
    scheme.eq_ignore_ascii_case("urn")
        && rest.split(':').all(|segment| {
            !segment.is_empty()
                && segment
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        })
}

fn options(preview: &SelfPreview) -> SelfPreviewOptions {
    SelfPreviewOptions {
        active: preview.active,
        builder_collections: preview.builder_collections.clone(),
        wearables: preview.wearables.clone(),
        emotes: preview.emotes.clone(),
        skipped: preview.skipped.clone(),
    }
}

fn answer_self_preview(mut events: EventReader<SystemApi>, preview: Res<SelfPreview>) {
    for event in events.read() {
        if let SystemApi::GetSelfPreview(sender) = event {
            sender.send(options(&preview));
        }
    }
}

/// Whether to send the Backpack edge now: not sent yet, a HUD listening, and the world shown with
/// nothing over it, since the HUD drops an edge in any other state.
fn opens_now(sent: bool, listening: bool, covered: bool, ui: bool, menu_open: bool) -> bool {
    !sent && listening && !covered && !ui && !menu_open
}

fn force_open_backpack(
    mut events: EventReader<SystemApi>,
    force: Option<ResMut<ForceOpenBackpack>>,
    streams: Res<SystemActionStreams>,
) {
    let Some(mut force) = force else {
        events.clear();
        return;
    };
    for event in events.read() {
        let SystemApi::SetUiFocus {
            covered, ui, menu, ..
        } = event
        else {
            continue;
        };
        if !opens_now(
            force.sent,
            !streams.is_empty(),
            *covered,
            *ui,
            menu.is_some(),
        ) {
            continue;
        }
        streams.send_edge(SystemAction::Backpack);
        force.sent = true;
    }
}

/// The session's self-preview state, as JSON. No URL or token is in it.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/self_preview_state")]
struct SelfPreviewStateCommand;

fn self_preview_state(
    mut input: ConsoleCommand<SelfPreviewStateCommand>,
    preview: Res<SelfPreview>,
    collections: Res<PreviewCollections>,
    ipfs: Res<IpfsResource>,
    force: Option<Res<ForceOpenBackpack>>,
    profile: Option<Res<CurrentUserProfile>>,
    outfits: Option<Res<OutfitsState>>,
) {
    let Some(Ok(_)) = input.take() else {
        return;
    };
    let options = options(&preview);
    let reads = ipfs.private_reads();
    let mut reply = json!({
        "active": options.active,
        "builderCollections": options.builder_collections.len(),
        "wearables": options.wearables.len(),
        "emotes": options.emotes.len(),
        "skipped": options.skipped.len(),
        "registeredItems": builder::registered_items(&collections),
        "privateReads": [reads.ok, reads.denied],
        "forceOpenBackpack": [force.is_some(), force.as_deref().is_some_and(|f| f.sent)],
        "localEdits": profile.as_deref().map_or(0, |p| p.local_edits),
        "refusedOutfits": outfits.as_deref().map_or(0, |o| o.refused),
    });
    builder::diagnostics(
        &collections,
        &preview,
        web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_millis() as f64),
        reply.as_object_mut().expect("an object"),
    );
    input.reply_ok(reply.to_string());
}

/// Self-preview actions for testers: `renew` asks the HUD to mint every granted collection's
/// read grant again now.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/self_preview")]
struct SelfPreviewCommand {
    #[command(subcommand)]
    action: SelfPreviewAction,
}

#[derive(clap::Subcommand)]
enum SelfPreviewAction {
    Renew,
}

fn self_preview_command(
    mut input: ConsoleCommand<SelfPreviewCommand>,
    collections: Res<PreviewCollections>,
    mut senders: ResMut<builder::EventSenders>,
) {
    let Some(Ok(command)) = input.take() else {
        return;
    };
    match command.action {
        SelfPreviewAction::Renew => {
            let ids = builder::renewable(&collections);
            if ids.is_empty() {
                input.reply_failed("no registered collection has a read grant");
                return;
            }
            for id in &ids {
                senders.send(SelfPreviewEventKind::Renew, id);
            }
            input.reply_ok(json!({ "renewing": ids.len() }).to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common::rpc::RpcResultSender;

    fn answer(preview: SelfPreview) -> SelfPreviewOptions {
        let mut app = App::new();
        app.add_event::<SystemApi>()
            .insert_resource(preview)
            .add_systems(Update, answer_self_preview);
        let (sender, mut receiver) = RpcResultSender::channel();
        app.world_mut()
            .send_event(SystemApi::GetSelfPreview(sender));
        app.update();
        receiver.poll_once().unwrap().unwrap()
    }

    #[test]
    fn launch_urns_are_checked_once_and_normalised() {
        let (preview, warnings) = from_launch(
            Some("bad-collection"),
            Some("urn:decentraland:matic:collections-v2:0xABC:0,builder-item-uuid"),
            Some("urn:decentraland:off-chain:base-emotes:wave,urn:decentraland:nowhere"),
        );
        assert_eq!(warnings.len(), 3);
        let options = answer(preview);
        assert!(options.active);
        assert_eq!(
            options.wearables,
            ["urn:decentraland:matic:collections-v2:0xabc:0"]
        );
        assert_eq!(
            options.emotes,
            ["urn:decentraland:off-chain:base-emotes:wave"]
        );
        assert_eq!(
            options.skipped,
            [
                "bad-collection",
                "builder-item-uuid",
                "urn:decentraland:nowhere"
            ]
        );
    }

    #[test]
    fn a_session_of_invalid_urns_alone_is_answered_active() {
        let (preview, _) = from_launch(None, Some("x,urn:decentraland:nowhere"), None);
        let options = answer(preview);
        assert!(
            options.active,
            "the session saves nothing, so the HUD must say so"
        );
        assert!(options.wearables.is_empty());
        assert_eq!(options.skipped.len(), 2);
    }

    #[test]
    fn a_value_that_is_not_a_safe_urn_is_skipped() {
        let (preview, warnings) = from_launch(
            None,
            Some("urn:decentraland:off-chain:base-avatars:eyebrows_00&x=1,urn:decentraland:matic:collections-v2:0xabc:0#frag"),
            Some("garbage,urn,urn:decentraland:off-chain:base-emotes:wave"),
        );
        assert!(preview.wearables.is_empty());
        assert_eq!(
            preview.emotes,
            ["urn:decentraland:off-chain:base-emotes:wave"]
        );
        assert_eq!(preview.skipped.len(), 4);
        assert_eq!(warnings.len(), 4);
        assert!(preview.skipped.contains(&"garbage".to_owned()));
        assert!(preview.skipped.contains(&"urn".to_owned()));
    }

    #[test]
    fn get_self_preview_answers_inactive_outside_a_session() {
        let options = answer(SelfPreview::default());
        assert_eq!(options, SelfPreviewOptions::default());
        assert!(!options.active);
    }

    #[test]
    fn the_backpack_opens_once_with_the_world_shown_and_a_listener() {
        assert!(opens_now(false, true, false, false, false));
        assert!(!opens_now(true, true, false, false, false), "already sent");
        assert!(
            !opens_now(false, false, false, false, false),
            "no HUD listens"
        );
        assert!(
            !opens_now(false, true, true, false, false),
            "loading or lobby"
        );
        assert!(
            !opens_now(false, true, false, true, false),
            "a popup or panel"
        );
        assert!(!opens_now(false, true, false, false, true), "a menu page");
    }

    #[test]
    fn the_request_is_kept_until_a_hud_listens() {
        let mut app = App::new();
        app.add_event::<SystemApi>()
            .init_resource::<SystemActionStreams>()
            .init_resource::<ForceOpenBackpack>()
            .add_systems(Update, force_open_backpack);
        app.world_mut().send_event(SystemApi::SetUiFocus {
            ui: false,
            text: false,
            scroll: false,
            covered: false,
            menu: None,
        });
        app.update();
        assert!(!app.world().resource::<ForceOpenBackpack>().sent);
    }
}
