//! The NFT frames section of the runtime debug panel: what each NFT's `image_url` turned out
//! to hold, and the animation and video budgets.

use av::{EngineVideo, ShouldBePlaying, VideoPlayer, MAX_ENGINE_VIDEOS};
use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand};
use serde_json::json;

use crate::{
    media::{AnimationBudget, NftAnimation, NotAnimated, ANIMATION_TOTAL_BUDGET},
    NftLoading, NftMediaLoading, NftStill, NftVideo, ShowsAnimation, MAX_ADVANCING_ANIMATIONS,
};

pub(crate) struct NftDiagnosticsPlugin;

impl Plugin for NftDiagnosticsPlugin {
    fn build(&self, app: &mut App) {
        app.add_console_command::<NftMediaState, _>(nft_media_state)
            .add_debug_section(DebugSection {
                title: "NFT frames",
                query: "/nft_media",
                fields: &[
                    ("Loading metadata", "loading"),
                    ("Reading the media kind", "readingKind"),
                    ("Still images", "images"),
                    ("Frames waiting for their animation", "decoding"),
                    ("Frames showing an animation", "animatedFrames"),
                    (
                        "Animations (playing / shown still / advancing cap)",
                        "animations",
                    ),
                    ("Videos", "videos"),
                    ("Videos (playing / cap)", "videosPlaying"),
                    (
                        "Animation frame memory, MiB (held / budget)",
                        "animationMemoryMiB",
                    ),
                ],
                actions: &[],
                inputs: &[],
            });
    }
}

/// Count the scenes' NFT frames by what their media turned out to be.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/nft_media")]
struct NftMediaState;

#[allow(clippy::too_many_arguments)]
fn nft_media_state(
    mut cmd: ConsoleCommand<NftMediaState>,
    loading: Query<(), With<NftLoading>>,
    reading_kind: Query<(), With<NftMediaLoading>>,
    stills: Query<(), (With<NftStill>, Without<ShowsAnimation>)>,
    decoding: Query<(), (With<NftStill>, With<ShowsAnimation>)>,
    viewers: Query<(), (With<ShowsAnimation>, Without<NftStill>)>,
    animations: Res<Assets<NftAnimation>>,
    videos: Query<Has<ShouldBePlaying<VideoPlayer>>, (With<NftVideo>, With<EngineVideo>)>,
    budget: Res<AnimationBudget>,
) {
    let Some(Ok(_)) = cmd.take() else { return };
    let playing = videos.iter().filter(|playing| *playing).count();
    let animating = animations.iter().filter(|(_, a)| a.animates()).count();
    // a single frame is a still GIF, not an animation held back
    let held_still = animations
        .iter()
        .filter(|(_, a)| !matches!(a.still, None | Some(NotAnimated::SingleFrame)))
        .count();
    let mib = |bytes: usize| (bytes as f64 / (1024.0 * 1024.0) * 10.0).round() / 10.0;
    cmd.reply_ok(
        json!({
            "loading": loading.iter().count(),
            "readingKind": reading_kind.iter().count(),
            "images": stills.iter().count(),
            "decoding": decoding.iter().count(),
            "animatedFrames": viewers.iter().count(),
            "animations": [animating, held_still, MAX_ADVANCING_ANIMATIONS],
            "videos": videos.iter().count(),
            "videosPlaying": [playing, MAX_ENGINE_VIDEOS],
            "animationMemoryMiB": [mib(budget.held()), mib(ANIMATION_TOTAL_BUDGET)],
        })
        .to_string(),
    );
}
