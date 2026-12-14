//! `/scene_profile`: where a scene's script time goes, by function.
//!
//! The guest a scene runs in notes its script's stack as it runs
//! (`scene-runtime/js-guest/src/profile.rs`). This asks the scene for that over some seconds of
//! its time, and replies with the functions the time was in.

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand, PendingConsoleResponses};
use dcl_types::{RendererResponse, SceneProfile};
use scene_runner::{renderer_context::RendererSceneContext, SceneProfileEvent};
use serde_json::json;

use crate::active_scene::SceneResolver;

// functions listed each way
const ROWS: usize = 15;

pub(super) struct SceneProfilePlugin;

impl Plugin for SceneProfilePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SceneProfiles>()
            .add_console_command::<SceneProfileCommand, _>(scene_profile_cmd)
            .add_console_command::<SceneProfileState, _>(scene_profile_state)
            .add_debug_section(DebugSection {
                title: "Scene Script Profile",
                query: "/scene_profile_state",
                fields: &[
                    ("Status", "status"),
                    ("Scene", "scene"),
                    ("Updates covered", "updates"),
                    ("Script per update (ms)", "ms_per_update"),
                    ("Most time in", "top.0"),
                    ("Then in", "top.1"),
                    ("Then in", "top.2"),
                ],
                actions: &[("Profile the scene for 10 s", "/scene_profile")],
                inputs: &[],
            });
    }
}

struct Waiting {
    title: String,
    seconds: u32,
    reply: tokio::sync::oneshot::Sender<Result<String, String>>,
}

struct Taken {
    updates: u32,
    ms_per_update: f64,
    // the functions the most time was in, heaviest first
    top: Vec<String>,
    // the whole reply
    text: String,
}

#[derive(Resource, Default)]
pub(crate) struct SceneProfiles {
    // the request each scene has yet to answer: one at a time
    waiting: HashMap<Entity, Waiting>,
    // the last answer, and the scene it was of
    last: Option<(String, Result<Taken, String>)>,
}

/// Note where the active scene's script time goes for some seconds, then list the functions it
/// was in. The reply comes once the scene has run for that long.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/scene_profile")]
struct SceneProfileCommand {
    /// Seconds of the scene's time to cover
    #[arg(default_value = "10", value_parser = clap::value_parser!(u32).range(1..=60))]
    seconds: u32,
}

fn scene_profile_cmd(
    mut input: ConsoleCommand<SceneProfileCommand>,
    resolver: SceneResolver,
    mut profiles: ResMut<SceneProfiles>,
    mut console_responses: ResMut<PendingConsoleResponses>,
) {
    if let Some(Ok(cmd)) = input.take() {
        let sent = resolver.resolve().and_then(|(entity, context)| {
            if profiles.waiting.contains_key(&entity) {
                return Err("this scene is being profiled already".to_owned());
            }
            context
                .sender()
                .ok_or_else(|| "scene has no thread handle".to_owned())?
                .send(RendererResponse::Profile {
                    millis: cmd.seconds * 1000,
                })
                .map_err(|_| "failed to send the request to the scene".to_owned())?;
            Ok((entity, context.title.clone()))
        });
        match sent {
            Ok((entity, title)) => {
                let (reply, receiver) = tokio::sync::oneshot::channel();
                profiles.waiting.insert(
                    entity,
                    Waiting {
                        title,
                        seconds: cmd.seconds,
                        reply,
                    },
                );
                console_responses.push_oneshot(receiver, |reply| reply, input.take_responder());
            }
            Err(e) => input.reply_failed(e),
        }
    }
}

/// Answer the request a scene's profile was asked for with.
pub(crate) fn handle_profile_events(
    mut events: EventReader<SceneProfileEvent>,
    mut profiles: ResMut<SceneProfiles>,
) {
    for event in events.read() {
        let Some(waiting) = profiles.waiting.remove(&event.scene_entity) else {
            continue;
        };
        let taken = event
            .profile
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|profile| taken(&waiting.title, waiting.seconds, profile));
        let _ = waiting.reply.send(
            taken
                .as_ref()
                .map(|taken| taken.text.clone())
                .map_err(Clone::clone),
        );
        profiles.last = Some((waiting.title, taken));
    }
}

/// Drop the requests of scenes that can no longer answer, as `prune_dead_scene_requests` does
/// theirs: the console then reports the command as cancelled.
pub(crate) fn prune_dead_scene_profiles(
    mut profiles: ResMut<SceneProfiles>,
    scenes: Query<&RendererSceneContext>,
) {
    profiles.waiting.retain(|entity, _| {
        scenes
            .get(*entity)
            .is_ok_and(|context| context.sender().is_some_and(|sender| !sender.is_closed()))
    });
}

#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/scene_profile_state")]
struct SceneProfileState;

fn scene_profile_state(mut input: ConsoleCommand<SceneProfileState>, profiles: Res<SceneProfiles>) {
    if let Some(Ok(_)) = input.take() {
        let waiting = profiles.waiting.values().next();
        let (scene, taken) = match &profiles.last {
            Some((scene, taken)) => (Some(scene), Some(taken)),
            None => (None, None),
        };
        let taken_ok = taken.and_then(|taken| taken.as_ref().ok());
        let failure = taken.and_then(|taken| taken.as_ref().err());
        let unavailable = match (failure, taken_ok) {
            (Some(failure), _) => failure.as_str(),
            (None, Some(_)) => "",
            (None, None) => "No profile has been taken. Run /scene_profile in a scene.",
        };
        input.reply_ok(
            json!({
                "status": match waiting {
                    Some(waiting) => format!("Profiling '{}' for {} s", waiting.title, waiting.seconds),
                    None => "Idle".to_owned(),
                },
                "scene": scene,
                "updates": taken_ok.map(|taken| taken.updates),
                "ms_per_update": taken_ok.map(|taken| (taken.ms_per_update * 1000.0).round() / 1000.0),
                "top": taken_ok.map(|taken| &taken.top),
                "unavailable": { "": unavailable },
            })
            .to_string(),
        );
    }
}

// One line of a stack: the function's name and where in it, `file:line:column`. A function that
// has made no call yet has no place, and neither has one of the interpreter's own.
fn frame(line: &str) -> Option<(&str, &str)> {
    let line = line.trim().strip_prefix("at ")?;
    Some(match line.rsplit_once(" (") {
        Some((name, place)) => (name, place.strip_suffix(')').unwrap_or(place)),
        None => (line, ""),
    })
}

fn file(place: &str) -> &str {
    let mut file = place;
    for _ in 0..2 {
        match file.rsplit_once(':') {
            Some((rest, number))
                if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) =>
            {
                file = rest
            }
            _ => break,
        }
    }
    file
}

#[derive(Default)]
struct Function {
    name: String,
    // time it was the one running, and time it was anywhere on the stack
    own_ms: f64,
    all_ms: f64,
    // time by where in it
    places: HashMap<String, f64>,
}

impl Function {
    fn shown(&self) -> String {
        let place = self
            .places
            .iter()
            .max_by(|a, b| a.1.total_cmp(b.1).then_with(|| b.0.cmp(a.0)))
            .map(|(place, _)| place.as_str())
            .unwrap_or_default();
        if place.is_empty() {
            self.name.clone()
        } else {
            format!("{} ({place})", self.name)
        }
    }
}

fn taken(title: &str, seconds: u32, profile: &SceneProfile) -> Result<Taken, String> {
    if profile.ticks == 0 {
        return Err(format!("'{title}' completed no update in {seconds} s"));
    }
    let updates = f64::from(profile.ticks);

    // A function is its name and file. One without a name is told from the others by where it
    // was, so it counts as one function for each place it made a call from.
    let mut functions: HashMap<String, Function> = HashMap::new();
    let mut unplaced_ms = profile.unplaced_ms;
    for (ms, stack) in &profile.stacks {
        let frames: Vec<_> = stack.lines().filter_map(frame).collect();
        if frames.is_empty() {
            unplaced_ms += ms;
            continue;
        }
        let mut counted = HashSet::new();
        for (at, (name, place)) in frames.into_iter().enumerate() {
            let key = match name {
                "<anonymous>" => format!("{name} {place}"),
                _ => format!("{name} {}", file(place)),
            };
            let first = counted.insert(key.clone());
            let function = functions.entry(key).or_default();
            if function.name.is_empty() {
                function.name = name.to_owned();
            }
            *function.places.entry(place.to_owned()).or_default() += ms;
            if at == 0 {
                function.own_ms += ms;
            }
            if first {
                function.all_ms += ms;
            }
        }
    }

    let total_ms = profile.counted_ms.max(f64::MIN_POSITIVE);
    let listed = |by: fn(&Function) -> f64| {
        let mut functions: Vec<_> = functions.values().filter(|f| by(f) > 0.0).collect();
        functions.sort_by(|a, b| {
            by(b)
                .total_cmp(&by(a))
                .then_with(|| a.shown().cmp(&b.shown()))
        });
        functions
            .into_iter()
            .take(ROWS)
            .map(|function| {
                format!(
                    "{:>11.3} {:>5.1}%  {}",
                    by(function) / updates,
                    100.0 * by(function) / total_ms,
                    function.shown()
                )
            })
            .collect::<Vec<_>>()
    };
    let own = listed(|function| function.own_ms);
    let all = listed(|function| function.all_ms);

    let ms_per_update = profile.counted_ms / updates;
    let mut text = format!(
        "'{title}': {} updates in {seconds} s, {ms_per_update:.3} ms of script an update ({} samples)\n",
        profile.ticks, profile.samples
    );
    if own.is_empty() {
        text.push_str("the script ran too little to be sampled\n");
    } else {
        text.push_str("\nthe function running:\n  ms/update      %\n");
        text.push_str(&own.join("\n"));
        text.push_str("\n\nany function on the stack:\n  ms/update      %\n");
        text.push_str(&all.join("\n"));
        text.push_str(
            "\n\nA line and column are where the function last made a call, not the line that \
             was running.\nTime in a built-in or in the engine's own code is its caller's own, at \
             the line of the call.\n",
        );
    }
    if unplaced_ms > 0.01 * total_ms {
        text.push_str(&format!(
            "{:.1}% of the time is in none of these: its stacks were not kept.\n",
            100.0 * unplaced_ms / total_ms
        ));
    }
    Ok(Taken {
        updates: profile.ticks,
        ms_per_update,
        top: own
            .iter()
            .take(3)
            .map(|row| row.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect(),
        text: text.trim_end().to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(counted_ms: f64, samples: u32, stacks: &[(f64, &str)]) -> SceneProfile {
        SceneProfile {
            ticks: 100,
            counted_ms,
            unplaced_ms: 0.0,
            samples,
            stacks: stacks
                .iter()
                .map(|(ms, stack)| (*ms, (*stack).to_owned()))
                .collect(),
        }
    }

    #[test]
    fn time_is_listed_by_the_function_running_and_by_every_function_on_the_stack() {
        let noted = profile(
            400.0,
            400,
            &[
                (
                    300.0,
                    "    at ek (bin/index.js:1:63)\n    at qF (bin/index.js:1:90)\n    at update (prelude.js:450:34)\n",
                ),
                (
                    60.0,
                    "    at ek (bin/index.js:1:32)\n    at qF (bin/index.js:1:90)\n    at update (prelude.js:450:34)\n",
                ),
                (
                    40.0,
                    "    at cheap (missing)\n    at update (prelude.js:450:34)\n",
                ),
            ],
        );
        let taken = taken("a scene", 10, &noted).unwrap();
        assert_eq!(taken.updates, 100);
        assert_eq!(taken.ms_per_update, 4.0);
        // the two places `ek` was at are one function, shown at the heavier
        assert_eq!(
            taken.top,
            [
                "3.600 90.0% ek (bin/index.js:1:63)",
                "0.400 10.0% cheap (missing)"
            ]
        );
        let text = taken.text;
        let all = text.split("any function on the stack:").nth(1).unwrap();
        let rows: Vec<_> = all.lines().skip(2).take(4).map(str::trim).collect();
        assert_eq!(
            rows,
            [
                "4.000 100.0%  update (prelude.js:450:34)",
                "3.600  90.0%  ek (bin/index.js:1:63)",
                "3.600  90.0%  qF (bin/index.js:1:90)",
                "0.400  10.0%  cheap (missing)",
            ]
        );
    }

    #[test]
    fn a_function_on_the_stack_twice_is_counted_once() {
        let noted = profile(
            10.0,
            10,
            &[(
                10.0,
                "    at walk (a.js:3:9)\n    at walk (a.js:3:9)\n    at walk (a.js:7:1)\n",
            )],
        );
        let taken = taken("a scene", 1, &noted).unwrap();
        assert!(taken.text.contains("0.100 100.0%  walk (a.js:3:9)"));
        assert!(!taken.text.contains("200.0%"));
    }

    #[test]
    fn functions_without_a_name_are_told_apart_by_where_they_were() {
        let noted = profile(
            10.0,
            10,
            &[
                (6.0, "    at <anonymous> (a.js:3:9)\n"),
                (4.0, "    at <anonymous> (a.js:8:2)\n"),
            ],
        );
        let taken = taken("a scene", 1, &noted).unwrap();
        assert_eq!(
            taken.top,
            [
                "0.060 60.0% <anonymous> (a.js:3:9)",
                "0.040 40.0% <anonymous> (a.js:8:2)"
            ]
        );
    }

    #[test]
    fn places_named_by_file_are_one_function_to_a_file() {
        let noted = profile(
            10.0,
            10,
            &[
                (
                    6.0,
                    "    at tick (src/systems/doors.ts:12:5)\n    at update (prelude.js:450:34)\n",
                ),
                (
                    3.0,
                    "    at tick (src/systems/lifts.ts:40:9)\n    at update (prelude.js:450:34)\n",
                ),
                (
                    1.0,
                    "    at tick (src/systems/doors.ts:19:3)\n    at update (prelude.js:450:34)\n",
                ),
            ],
        );
        let taken = taken("a scene", 1, &noted).unwrap();
        assert_eq!(
            taken.top,
            [
                "0.070 70.0% tick (src/systems/doors.ts:12:5)",
                "0.030 30.0% tick (src/systems/lifts.ts:40:9)"
            ]
        );
    }

    #[test]
    fn a_scene_that_completed_no_update_has_no_profile() {
        let nothing = SceneProfile {
            ticks: 0,
            ..profile(0.0, 0, &[])
        };
        assert!(taken("a scene", 5, &nothing).is_err());
    }
}
