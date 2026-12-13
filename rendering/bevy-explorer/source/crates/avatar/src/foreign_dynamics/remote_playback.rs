//! The remote playback settings: how every remote avatar plays its received states, the self
//! replica's ghost among them, set at run time from the console (`/remote_playback`) and the debug
//! panel's "Multiplayer snapshot interpolation" section. The defaults are the shipped playback.
//!
//! One resource, [`RemotePlayback`], read by the playback systems every frame: a change reaches
//! every remote avatar on the next frame, without starting any of them over. A new delay moves
//! each playhead to its new goal as any moved goal does, by dilation or a catch-up; a change of
//! how the path is drawn (its segments, its extrapolation) is a correction under the drawn avatar,
//! which closes on the springs.

use std::ops::RangeInclusive;

use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use console::{AddDebugSection, DebugInput, DebugInputKind, DebugSection, DoAddConsoleCommand};
use serde_json::{json, Value};

use super::RemoteTimeline;
use crate::remote_timeline::{
    curve::{EdgeMode, Shaping},
    delay::{DelayRule, Pace},
};

/// The longest playback delay, milliseconds.
const DELAY_MS: RangeInclusive<f64> = 0.0..=2000.0;
const DELAY_DEVIATIONS: RangeInclusive<f64> = 0.0..=10.0;
const DELAY_MARGIN_MS: RangeInclusive<f64> = 0.0..=500.0;
const RATE_MIN: RangeInclusive<f64> = 0.5..=1.0;
const RATE_MAX: RangeInclusive<f64> = 1.0..=2.0;
const CATCH_UP_RATE: RangeInclusive<f64> = 1.1..=4.0;
const CATCH_UP_AFTER_MS: RangeInclusive<f64> = 10.0..=2000.0;
const JUMP_AHEAD_MS: RangeInclusive<f64> = 100.0..=5000.0;
const EXTRAPOLATION_MS: RangeInclusive<f64> = 20.0..=1000.0;
const SNAP_M: RangeInclusive<f64> = 1.0..=1000.0;
const CLOSING_SHARE: RangeInclusive<f64> = 0.1..=3.0;
const CLOSING_FLOOR: RangeInclusive<f64> = 0.5..=50.0;

/// The settings' keys.
const KEYS: &[&str] = &[
    "measured-delay",
    "delay-ms",
    "delay-deviations",
    "delay-margin-ms",
    "dilation",
    "rate-min",
    "rate-max",
    "catch-up-rate",
    "catch-up-after-ms",
    "jump-ahead-ms",
    "edges",
    "spring",
    "extrapolation",
    "extrapolation-ms",
    "snap-m",
    "offscreen-snap",
    "closing-share",
    "closing-floor",
    "turn-to-course",
];

/// The refusal of a key that is no setting's: it names them all.
fn unknown(key: &str) -> String {
    format!("`{key}`: use show, reset or a setting: {}", KEYS.join(", "))
}

/// How every remote avatar plays: how its delay follows from its measured needs ([`DelayRule`]),
/// how its playhead moves toward it ([`Pace`]) and how its pose is drawn from the path and
/// corrected ([`Shaping`]). The default is the shipped playback.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct RemotePlayback {
    pub(crate) delay: DelayRule,
    pub(crate) pace: Pace,
    pub(crate) shaping: Shaping,
}

impl RemotePlayback {
    /// The settings as `/remote_playback show` replies them, one key a setting.
    pub(crate) fn json(&self) -> Value {
        let (delay, pace, shaping) = (&self.delay, &self.pace, &self.shaping);
        json!({
            "measuredDelay": delay.measured,
            "delayMs": ms(delay.set),
            "delayDeviations": delay.deviations,
            "delayMarginMs": ms(delay.margin),
            "dilation": pace.dilation,
            "rateMin": pace.rate_min,
            "rateMax": pace.rate_max,
            "catchUpRate": pace.catch_up_rate,
            "catchUpAfterMs": ms(pace.catch_up_after),
            "jumpAheadMs": ms(pace.jump_ahead),
            "edges": edges_name(shaping.edge),
            "spring": shaping.spring,
            "extrapolation": shaping.extrapolate,
            "extrapolationMs": ms(shaping.reach),
            "snapM": shaping.snap,
            "offscreenSnap": shaping.unseen_snap,
            "closingShare": shaping.closing_share,
            "closingFloor": shaping.closing_floor,
            "turnToCourse": shaping.turn_to_course,
        })
    }

    /// The settings that differ from the defaults, by their keys in [`Self::json`]: `none` when
    /// none does.
    fn changed(&self) -> String {
        let (now, shipped) = (self.json(), Self::default().json());
        let changed: Vec<&str> = now
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(key, value)| shipped.get(key.as_str()) != Some(value))
            .map(|(key, _)| key.as_str())
            .collect();
        if changed.is_empty() {
            "none".to_owned()
        } else {
            changed.join(", ")
        }
    }

    /// Sets the setting `key` names to `value`, as `/remote_playback <key> <value>` does; refuses a
    /// key it does not know and a value outside the setting's range, changing nothing.
    pub(crate) fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let (delay, pace, shaping) = (&mut self.delay, &mut self.pace, &mut self.shaping);
        let flag = match key {
            "edges" => {
                shaping.edge = edges_named(value)?;
                return Ok(());
            }
            "delay-ms" => {
                delay.set = number(key, value, DELAY_MS)? / 1000.0;
                return Ok(());
            }
            "delay-deviations" => {
                delay.deviations = number(key, value, DELAY_DEVIATIONS)?;
                return Ok(());
            }
            "delay-margin-ms" => {
                delay.margin = number(key, value, DELAY_MARGIN_MS)? / 1000.0;
                return Ok(());
            }
            "rate-min" => {
                pace.rate_min = number(key, value, RATE_MIN)?;
                return Ok(());
            }
            "rate-max" => {
                pace.rate_max = number(key, value, RATE_MAX)?;
                return Ok(());
            }
            "catch-up-rate" => {
                pace.catch_up_rate = number(key, value, CATCH_UP_RATE)?;
                return Ok(());
            }
            "catch-up-after-ms" => {
                pace.catch_up_after = number(key, value, CATCH_UP_AFTER_MS)? / 1000.0;
                return Ok(());
            }
            "jump-ahead-ms" => {
                pace.jump_ahead = number(key, value, JUMP_AHEAD_MS)? / 1000.0;
                return Ok(());
            }
            "extrapolation-ms" => {
                shaping.reach = number(key, value, EXTRAPOLATION_MS)? / 1000.0;
                return Ok(());
            }
            "snap-m" => {
                shaping.snap = number(key, value, SNAP_M)?;
                return Ok(());
            }
            "closing-share" => {
                shaping.closing_share = number(key, value, CLOSING_SHARE)?;
                return Ok(());
            }
            "closing-floor" => {
                shaping.closing_floor = number(key, value, CLOSING_FLOOR)?;
                return Ok(());
            }
            "measured-delay" => &mut delay.measured,
            "dilation" => &mut pace.dilation,
            "spring" => &mut shaping.spring,
            "extrapolation" => &mut shaping.extrapolate,
            "offscreen-snap" => &mut shaping.unseen_snap,
            "turn-to-course" => &mut shaping.turn_to_course,
            other => return Err(unknown(other)),
        };
        *flag = switch(key, value)?;
        Ok(())
    }
}

/// Seconds as milliseconds, rounded to a nanosecond so that a value set in milliseconds reads
/// back as given.
fn ms(secs: f64) -> f64 {
    (secs * 1e6).round() / 1e3
}

fn edges_name(edge: EdgeMode) -> &'static str {
    match edge {
        EdgeMode::SharedTangent => "shared",
        EdgeMode::OneSidedHermite => "old",
        EdgeMode::Straight => "linear",
        EdgeMode::TwoPiece => "two-piece",
    }
}

fn edges_named(name: &str) -> Result<EdgeMode, String> {
    match name.to_ascii_lowercase().as_str() {
        "shared" => Ok(EdgeMode::SharedTangent),
        "old" => Ok(EdgeMode::OneSidedHermite),
        "linear" => Ok(EdgeMode::Straight),
        "two-piece" => Ok(EdgeMode::TwoPiece),
        other => Err(format!(
            "edges `{other}`: use shared, old or linear, or two-piece"
        )),
    }
}

/// `on` or `off`, as a setting's value.
fn switch(key: &str, value: &str) -> Result<bool, String> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "on" | "1" => Ok(true),
        "false" | "off" | "0" => Ok(false),
        other => Err(format!("{key} `{other}`: use on or off")),
    }
}

/// A number within `range`, as a setting's value.
fn number(key: &str, value: &str, range: RangeInclusive<f64>) -> Result<f64, String> {
    let number: f64 = value
        .parse()
        .map_err(|_| format!("{key} `{value}`: give a number"))?;
    if !number.is_finite() || !range.contains(&number) {
        return Err(format!(
            "{key} {value} is not between {} and {}",
            range.start(),
            range.end()
        ));
    }
    Ok(number)
}

/// Set how every remote avatar plays, the self replica's ghost among them, from the next frame on:
/// `show` replies the settings as one line of JSON, with `changed` (the keys that differ from the
/// defaults) and `avatars` (how many remote avatars play by them); `reset` restores the defaults,
/// the shipped playback; `<key> <value>` sets one and replies as `show`. The keys:
/// `measured-delay` (off: every avatar plays `delay-ms` behind the server's clock), `delay-ms` (0
/// to 2000, 200), `delay-deviations` (0 to 10, 0: how many mean deviations of an avatar's
/// measured needs its delay stays above their mean), `delay-margin-ms` (0 to 500, 50: added on
/// top), `dilation`
/// (off: the playhead plays at rate 1), `rate-min` (0.5 to 1, 0.9) and `rate-max` (1 to 2, 1.06),
/// the dilation's bounds,
/// `catch-up-rate` (1.1 to 4, 1.7), `catch-up-after-ms` (10 to 2000, 250: how far behind in motion
/// the playhead catches up at that rate), `jump-ahead-ms` (100 to 5000, 700: how far behind it
/// jumps instead), `edges` (`two-piece`, the default: each pair from its own two states;
/// `shared`: one slope shared at each state; `old`: each segment starts on its sent velocity;
/// `linear`: straight lines between states), `spring` (off:
/// corrections snap), `extrapolation` (off: hold the newest state), `extrapolation-ms` (20 to
/// 1000, 200: how long past the newest state the path runs on), `snap-m` (1 to 1000, 100: a
/// correction past it snaps in view), `offscreen-snap` (off: a correction past 4 m out of view
/// closes as one in view), `closing-share` (0.1 to 3, 0.7: a correction closes at most this share
/// of the sender's speed), `closing-floor` (0.5 to 50, 5: m/s, for a sender that stands) and
/// `turn-to-course` (off: an avatar run over a correction keeps facing its path). Switches take
/// `on` or `off`
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/remote_playback")]
struct RemotePlaybackCommand {
    /// `show`, `reset`, or a setting's key
    action: String,
    /// The setting's value: `on` or `off`, a name, a number
    value: Option<String>,
}

fn remote_playback_command(
    mut input: ConsoleCommand<RemotePlaybackCommand>,
    mut playback: ResMut<RemotePlayback>,
    avatars: Query<(), With<RemoteTimeline>>,
) {
    let Some(Ok(command)) = input.take() else {
        return;
    };
    let result = match (command.action.as_str(), command.value.as_deref()) {
        ("show", _) => Ok(()),
        ("reset", _) => {
            *playback = RemotePlayback::default();
            Ok(())
        }
        (key, Some(value)) => {
            let mut changed = *playback;
            changed.set(key, value).map(|()| *playback = changed)
        }
        (key, None) if KEYS.contains(&key) => Err(format!(
            "{key}: give its value, /remote_playback {key} <value>"
        )),
        (key, None) => Err(unknown(key)),
    };
    match result {
        Ok(()) => input.reply_ok(status(&playback, avatars.iter().count()).to_string()),
        Err(e) => input.reply_failed(e),
    }
}

/// The settings with `changed` and `avatars`, as `/remote_playback show` replies them.
fn status(playback: &RemotePlayback, avatars: usize) -> Value {
    let mut status = playback.json();
    status["changed"] = json!(playback.changed());
    status["avatars"] = json!(avatars);
    status
}

/// The debug panel's readings.
const FIELDS: &[(&str, &str)] = &[
    ("Remote avatars playing by these settings", "avatars"),
    ("Changed from the defaults", "changed"),
];

/// The debug panel's buttons: the defaults back, and the settings as one line to copy and share.
const ACTIONS: &[(&str, &str)] = &[
    ("Reset to the defaults", "/remote_playback reset"),
    (
        "Show the settings as one line to copy",
        "/remote_playback show",
    ),
];

/// The debug panel's controls, each bound to its setting's key in the status.
const INPUTS: &[DebugInput<'static>] = &[
    DebugInput {
        label: "Measured delay (off: the delay below)",
        field: "measuredDelay",
        command: "/remote_playback measured-delay {value}",
        kind: DebugInputKind::Toggle,
    },
    DebugInput {
        label: "Delay when not measured (ms)",
        field: "delayMs",
        command: "/remote_playback delay-ms {value}",
        kind: DebugInputKind::Number {
            min: *DELAY_MS.start(),
            max: *DELAY_MS.end(),
            step: 1.0,
        },
    },
    DebugInput {
        label: "Measured delay: deviations above the mean need",
        field: "delayDeviations",
        command: "/remote_playback delay-deviations {value}",
        kind: DebugInputKind::Number {
            min: *DELAY_DEVIATIONS.start(),
            max: *DELAY_DEVIATIONS.end(),
            step: 0.1,
        },
    },
    DebugInput {
        label: "Measured delay: margin on top (ms)",
        field: "delayMarginMs",
        command: "/remote_playback delay-margin-ms {value}",
        kind: DebugInputKind::Number {
            min: *DELAY_MARGIN_MS.start(),
            max: *DELAY_MARGIN_MS.end(),
            step: 1.0,
        },
    },
    DebugInput {
        label: "Time dilation (off: rate 1)",
        field: "dilation",
        command: "/remote_playback dilation {value}",
        kind: DebugInputKind::Toggle,
    },
    DebugInput {
        label: "Slowest dilated rate",
        field: "rateMin",
        command: "/remote_playback rate-min {value}",
        kind: DebugInputKind::Number {
            min: *RATE_MIN.start(),
            max: *RATE_MIN.end(),
            step: 0.01,
        },
    },
    DebugInput {
        label: "Fastest dilated rate",
        field: "rateMax",
        command: "/remote_playback rate-max {value}",
        kind: DebugInputKind::Number {
            min: *RATE_MAX.start(),
            max: *RATE_MAX.end(),
            step: 0.01,
        },
    },
    DebugInput {
        label: "Catch-up rate",
        field: "catchUpRate",
        command: "/remote_playback catch-up-rate {value}",
        kind: DebugInputKind::Number {
            min: *CATCH_UP_RATE.start(),
            max: *CATCH_UP_RATE.end(),
            step: 0.05,
        },
    },
    DebugInput {
        label: "Catch up from this far behind (ms)",
        field: "catchUpAfterMs",
        command: "/remote_playback catch-up-after-ms {value}",
        kind: DebugInputKind::Number {
            min: *CATCH_UP_AFTER_MS.start(),
            max: *CATCH_UP_AFTER_MS.end(),
            step: 1.0,
        },
    },
    DebugInput {
        label: "Jump ahead from this far behind (ms)",
        field: "jumpAheadMs",
        command: "/remote_playback jump-ahead-ms {value}",
        kind: DebugInputKind::Number {
            min: *JUMP_AHEAD_MS.start(),
            max: *JUMP_AHEAD_MS.end(),
            step: 1.0,
        },
    },
    DebugInput {
        label: "Curve edges",
        field: "edges",
        command: "/remote_playback edges {value}",
        kind: DebugInputKind::Select(&[
            ("Shared tangents", "shared"),
            ("Old edges: each segment from its sent velocity", "old"),
            ("Linear: straight lines between states", "linear"),
            ("Two-piece: each pair from its own two states", "two-piece"),
        ]),
    },
    DebugInput {
        label: "Correction spring (off: snap)",
        field: "spring",
        command: "/remote_playback spring {value}",
        kind: DebugInputKind::Toggle,
    },
    DebugInput {
        label: "Extrapolation (off: hold the newest state)",
        field: "extrapolation",
        command: "/remote_playback extrapolation {value}",
        kind: DebugInputKind::Toggle,
    },
    DebugInput {
        label: "Extrapolation reach (ms)",
        field: "extrapolationMs",
        command: "/remote_playback extrapolation-ms {value}",
        kind: DebugInputKind::Number {
            min: *EXTRAPOLATION_MS.start(),
            max: *EXTRAPOLATION_MS.end(),
            step: 1.0,
        },
    },
    DebugInput {
        label: "Snap a correction past (m)",
        field: "snapM",
        command: "/remote_playback snap-m {value}",
        kind: DebugInputKind::Number {
            min: *SNAP_M.start(),
            max: *SNAP_M.end(),
            step: 0.5,
        },
    },
    DebugInput {
        label: "Snap a correction past 4 m out of view",
        field: "offscreenSnap",
        command: "/remote_playback offscreen-snap {value}",
        kind: DebugInputKind::Toggle,
    },
    DebugInput {
        label: "Correction closing share of the sender's speed",
        field: "closingShare",
        command: "/remote_playback closing-share {value}",
        kind: DebugInputKind::Number {
            min: *CLOSING_SHARE.start(),
            max: *CLOSING_SHARE.end(),
            step: 0.05,
        },
    },
    DebugInput {
        label: "Correction closing floor (m/s)",
        field: "closingFloor",
        command: "/remote_playback closing-floor {value}",
        kind: DebugInputKind::Number {
            min: *CLOSING_FLOOR.start(),
            max: *CLOSING_FLOOR.end(),
            step: 0.5,
        },
    },
    DebugInput {
        label: "Turn to the course while running a correction over",
        field: "turnToCourse",
        command: "/remote_playback turn-to-course {value}",
        kind: DebugInputKind::Toggle,
    },
];

/// The `/remote_playback` command and its debug panel section.
pub(crate) fn add_remote_playback_console(app: &mut App) {
    app.init_resource::<RemotePlayback>()
        .add_console_command::<RemotePlaybackCommand, _>(remote_playback_command)
        .add_debug_section(DebugSection {
            title: "Multiplayer snapshot interpolation",
            query: "/remote_playback show",
            fields: FIELDS,
            actions: ACTIONS,
            inputs: INPUTS,
        });
}

#[cfg(test)]
mod tests {
    use std::sync::{mpsc, Arc};

    use bevy_console::ConsoleCommandEntered;

    use super::*;

    /// The console with the remote playback's command and section, and `avatars` remote avatars.
    fn app(avatars: usize) -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            console::ConsolePlugin {
                add_bevy_console: false,
            },
        ));
        add_remote_playback_console(&mut app);
        for _ in 0..avatars {
            app.world_mut().spawn(RemoteTimeline::new());
        }
        app.update();
        app
    }

    /// Give a console command, and take its reply.
    fn console(app: &mut App, name: &str, args: &[&str]) -> Result<String, String> {
        let (tx, rx) = mpsc::channel();
        app.world_mut().send_event(ConsoleCommandEntered {
            command_name: name.into(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            responder: Some(Arc::new(move |result| tx.send(result).unwrap())),
        });
        app.update();
        rx.try_recv().expect("the command replies")
    }

    fn show(app: &mut App) -> Value {
        serde_json::from_str(&console(app, "/remote_playback", &["show"]).unwrap()).unwrap()
    }

    /// the defaults are the shipped playback, field for field
    #[test]
    fn the_defaults_are_the_shipped_playback() {
        let shipped = RemotePlayback::default();
        assert_eq!(shipped.pace, Pace::default());
        assert_eq!(shipped.shaping, Shaping::default());
        assert_eq!(shipped.delay, DelayRule::default());
        assert_eq!(
            shipped.json(),
            json!({
                "measuredDelay": true, "delayMs": 200.0, "delayDeviations": 0.0,
                "delayMarginMs": 50.0,
                "dilation": true, "rateMin": 0.9, "rateMax": 1.06, "catchUpRate": 1.7,
                "catchUpAfterMs": 250.0, "jumpAheadMs": 700.0, "edges": "two-piece", "spring": true,
                "extrapolation": true, "extrapolationMs": 200.0, "snapM": 100.0,
                "offscreenSnap": true, "closingShare": 0.7, "closingFloor": 5.0,
                "turnToCourse": true,
            })
        );
    }

    /// each key takes the values it names and refuses the rest, changing nothing; `reset` brings
    /// the defaults back; `show` replies one line naming what changed
    #[test]
    fn the_command_sets_each_key_and_reset_restores_the_defaults() {
        let mut app = app(2);
        let shown = console(&mut app, "/remote_playback", &["show"]).unwrap();
        assert!(!shown.contains('\n'), "{shown}");
        let shown: Value = serde_json::from_str(&shown).unwrap();
        assert_eq!(shown["changed"], "none");
        assert_eq!(shown["avatars"], 2);

        for (key, value, field, read) in [
            ("measured-delay", "off", "measuredDelay", json!(false)),
            ("delay-ms", "300", "delayMs", json!(300.0)),
            ("delay-deviations", "3", "delayDeviations", json!(3.0)),
            ("delay-margin-ms", "25", "delayMarginMs", json!(25.0)),
            ("dilation", "false", "dilation", json!(false)),
            ("rate-min", "0.8", "rateMin", json!(0.8)),
            ("rate-max", "1.2", "rateMax", json!(1.2)),
            ("catch-up-rate", "2", "catchUpRate", json!(2.0)),
            ("catch-up-after-ms", "300", "catchUpAfterMs", json!(300.0)),
            ("jump-ahead-ms", "1000", "jumpAheadMs", json!(1000.0)),
            ("edges", "linear", "edges", json!("linear")),
            ("spring", "off", "spring", json!(false)),
            ("extrapolation", "0", "extrapolation", json!(false)),
            ("extrapolation-ms", "150", "extrapolationMs", json!(150.0)),
            ("snap-m", "20", "snapM", json!(20.0)),
            ("offscreen-snap", "off", "offscreenSnap", json!(false)),
            ("closing-share", "1.2", "closingShare", json!(1.2)),
            ("closing-floor", "3", "closingFloor", json!(3.0)),
            ("turn-to-course", "off", "turnToCourse", json!(false)),
        ] {
            let reply = console(&mut app, "/remote_playback", &[key, value]).unwrap();
            let reply: Value = serde_json::from_str(&reply).unwrap();
            assert_eq!(reply[field], read, "{key} {value}");
            assert!(
                reply["changed"].as_str().unwrap().contains(field),
                "{key}: {reply}"
            );
        }
        let set = *app.world().resource::<RemotePlayback>();
        assert_eq!(
            set.delay,
            DelayRule {
                measured: false,
                set: 0.3,
                deviations: 3.0,
                margin: 0.025,
            }
        );
        assert_eq!(set.pace.catch_up_after, 0.3);
        assert_eq!(set.shaping.edge, EdgeMode::Straight);

        for (args, refusal) in [
            (&["delay-ms", "5000"][..], "between"),
            (&["delay-deviations", "11"], "between"),
            (&["measured-delay", "maybe"], "on or off"),
            (&["rate-min", "1.5"], "between"),
            (&["rate-max", "nan"], "between"),
            (&["catch-up-rate", "fast"], "give a number"),
            (&["spring", "maybe"], "on or off"),
            (&["edges", "round"], "shared, old or linear"),
            (&["warp", "on"], "turn-to-course"),
            (&["warp"], "turn-to-course"),
            (&["spring"], "give its value"),
        ] {
            let e = console(&mut app, "/remote_playback", args).unwrap_err();
            assert!(e.contains(refusal), "{args:?}: {e}");
        }
        assert_eq!(*app.world().resource::<RemotePlayback>(), set);

        let reset: Value =
            serde_json::from_str(&console(&mut app, "/remote_playback", &["reset"]).unwrap())
                .unwrap();
        assert_eq!(reset["changed"], "none");
        assert_eq!(
            *app.world().resource::<RemotePlayback>(),
            RemotePlayback::default()
        );
        assert_eq!(show(&mut app)["delayMs"], 200.0);
    }

    /// `/debug_panel` lists the section, beside the other multiplayer sections by its title, with
    /// a control bound to every setting the status shows, each taking the value it shows, and its
    /// reset and show buttons
    #[test]
    fn the_debug_panel_lists_the_section_with_its_controls() {
        let mut app = app(0);
        let sections: Value =
            serde_json::from_str(&console(&mut app, "/debug_panel", &[]).unwrap()).unwrap();
        let section = sections
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["title"] == "Multiplayer snapshot interpolation")
            .expect("the section is listed");
        assert_eq!(section["query"], "/remote_playback show");
        let shown = show(&mut app);
        let bound: Vec<&str> = section["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|input| input["field"].as_str().unwrap())
            .collect();
        let settings = RemotePlayback::default().json();
        let keys: Vec<&str> = settings
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        for key in &keys {
            assert!(bound.contains(key), "no control for {key}");
        }
        assert_eq!(bound.len(), keys.len());
        for input in section["inputs"].as_array().unwrap() {
            let field = input["field"].as_str().unwrap();
            assert!(!shown[field].is_null(), "{field} is not in the status");
            // the control's command takes the value the status shows
            let value = match &shown[field] {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let line = input["command"]
                .as_str()
                .unwrap()
                .replace("{value}", &value);
            let mut words = line.split(' ');
            let name = words.next().unwrap();
            let args: Vec<&str> = words.collect();
            assert!(console(&mut app, name, &args).is_ok(), "{line}");
        }
        assert_eq!(show(&mut app)["changed"], "none");
        let actions: Vec<&str> = section["actions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|action| action[1].as_str().unwrap())
            .collect();
        assert_eq!(actions, ["/remote_playback reset", "/remote_playback show"]);
        for field in section["fields"].as_array().unwrap() {
            assert!(!shown[field[1].as_str().unwrap()].is_null(), "{field}");
        }
    }
}
