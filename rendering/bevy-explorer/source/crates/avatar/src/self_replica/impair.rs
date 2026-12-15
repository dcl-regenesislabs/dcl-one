//! The network conditions of the self replica's loopback: the replication rig's conditions by
//! name, their non-reordering twins, and any of their parameters changed.

use bevy::prelude::*;
use serde_json::json;

use crate::link_sim::{Jitter, LinkSpec, Net, Tail, TRUNCATION_STD};

/// The conditions by name: `clean`, the replication rig's N0 to N6, its very bad networks N7 to
/// N10 and its weak sender (`weak-sender`), and `custom`, which starts clean with the
/// non-reordering jitter for its parameters to change. The rig's jitter is uniform,
/// and its independent draws reorder sends, which the sequenced Pulse channel then drops as stale:
/// a loss the conditions do not name. [`NON_REORDERING`] gives each rig condition with jitter a
/// twin without it.
const PROFILES: [(&str, Net); 15] = [
    ("clean", Net::CLEAN),
    ("n0", Net::N0),
    ("n1", Net::N1),
    ("n2", Net::N2),
    ("n3", Net::N3),
    ("n4", Net::N4),
    ("n5-livekit-late", Net::N5_LIVEKIT_LATE),
    ("n5-pulse-late", Net::N5_PULSE_LATE),
    ("n6", Net::N6),
    ("n7", Net::N7),
    ("n8", Net::N8),
    ("n9", Net::N9),
    ("n10", Net::N10),
    ("weak-sender", Net::WEAK_SENDER),
    (
        "custom",
        Net::both(
            "custom",
            LinkSpec {
                jitter_shape: Jitter::NonReordering,
                ..LinkSpec::delay(0.0)
            },
        ),
    ),
];

/// The rig's conditions with jitter, each as its twin `<name>-nr` names it: RFC 8868's
/// non-reordering jitter of the same spread (a uniform draw within ±J has a standard deviation of
/// J/√3), so no send overtakes another but the reorder share a condition names itself (N2's).
const NON_REORDERING: [(&str, &str, &str); 6] = [
    ("n1", "n1-nr", "N1 40 ms, NR σ 5.8 ms"),
    (
        "n2",
        "n2-nr",
        "N2 80 ms, NR σ 23 ms, reorder, 2% burst loss",
    ),
    ("n4", "n4-nr", "N4 500 ms stall, NR"),
    (
        "n5-livekit-late",
        "n5-livekit-late-nr",
        "N5 LiveKit +150 ms, NR",
    ),
    ("n5-pulse-late", "n5-pulse-late-nr", "N5 Pulse +150 ms, NR"),
    ("n6", "n6-nr", "N6 150 ms, NR σ 17 ms"),
];

/// `spec` with its uniform jitter turned into a non-reordering one of the same spread.
fn non_reordering(spec: LinkSpec) -> LinkSpec {
    LinkSpec {
        jitter_shape: Jitter::NonReordering,
        jitter_ms: spec.jitter_ms / 3f64.sqrt(),
        ..spec
    }
}

/// Every profile by name: [`PROFILES`], then the twins of [`NON_REORDERING`].
pub(super) fn profiles() -> impl Iterator<Item = (&'static str, Net)> {
    PROFILES
        .into_iter()
        .chain(NON_REORDERING.map(|(base, profile, name)| {
            let (_, net) = PROFILES
                .into_iter()
                .find(|(known, _)| *known == base)
                .expect("a rig profile");
            let twin = Net {
                name,
                pulse: non_reordering(net.pulse),
                livekit: non_reordering(net.livekit),
                ..net
            };
            (profile, twin)
        }))
}

/// The tail's mean and maximum when only its share is given, milliseconds: a mean well past the
/// usual jitter, and no delay past a second.
const TAIL_MEAN_MS: f64 = 100.0;
const TAIL_MAX_MS: f64 = 1000.0;

/// The conditions the loopback runs under, with what set them.
#[derive(Resource, Debug, Clone, PartialEq)]
pub(super) struct Impairment {
    /// The profile named and the parameters changed, as given.
    pub(super) label: String,
    pub(super) net: Net,
}

impl Default for Impairment {
    fn default() -> Self {
        Self {
            label: "clean".to_owned(),
            net: Net::CLEAN,
        }
    }
}

/// The parameters `/net_impair` changes, each on both paths unless `path` names one.
#[derive(Debug, Default, Clone, PartialEq)]
pub(super) struct Changes {
    pub(super) delay_ms: Option<f64>,
    pub(super) jitter_ms: Option<f64>,
    pub(super) jitter_shape: Option<String>,
    pub(super) tail: Option<f64>,
    pub(super) tail_mean_ms: Option<f64>,
    pub(super) tail_max_ms: Option<f64>,
    pub(super) loss: Option<f64>,
    pub(super) burst: Option<f64>,
    pub(super) reorder: Option<f64>,
    pub(super) reorder_ms: Option<f64>,
    pub(super) path: Option<String>,
}

fn share(name: &str, value: Option<f64>) -> Result<Option<f64>, String> {
    match value {
        Some(v) if !(0.0..=1.0).contains(&v) => {
            Err(format!("--{name} {v} is not a share between 0 and 1"))
        }
        other => Ok(other),
    }
}

fn millis(name: &str, value: Option<f64>) -> Result<Option<f64>, String> {
    match value {
        Some(v) if !(0.0..=60_000.0).contains(&v) => {
            Err(format!("--{name} {v} is not between 0 and 60000 ms"))
        }
        other => Ok(other),
    }
}

/// The jitter shape a name gives: `uniform` or `nr` (non-reordering).
pub(super) fn jitter_shape(name: &str) -> Result<Jitter, String> {
    match name.to_ascii_lowercase().as_str() {
        "uniform" => Ok(Jitter::Uniform),
        "nr" | "non-reordering" => Ok(Jitter::NonReordering),
        other => Err(format!(
            "jitter shape `{other}`: use uniform or nr (non-reordering)"
        )),
    }
}

/// The conditions `profile` names with `changes` made to them, checked.
pub(super) fn impairment(profile: &str, changes: &Changes) -> Result<Impairment, String> {
    let name = profile.to_ascii_lowercase();
    let net = profiles()
        .find(|(known, _)| *known == name)
        .map(|(_, net)| net)
        .ok_or_else(|| {
            let names: Vec<&str> = profiles().map(|(name, _)| name).collect();
            format!(
                "profile `{profile}`: use one of {}, or current",
                names.join(", ")
            )
        })?;
    Ok(Impairment {
        label: name,
        net: changed_net(net, changes)?,
    })
}

/// The `current` conditions with `changes` made to them, checked: what the debug panel's numbers
/// set one at a time. The label keeps what set them, each option given once, at its last value.
pub(super) fn changed(current: &Impairment, changes: &Changes) -> Result<Impairment, String> {
    Ok(Impairment {
        label: current.label.clone(),
        net: changed_net(current.net, changes)?,
    })
}

/// `net` with `changes` made to it, checked; renamed `custom` when anything changed.
fn changed_net(mut net: Net, changes: &Changes) -> Result<Net, String> {
    let delay_ms = millis("delay", changes.delay_ms)?;
    let jitter_ms = millis("jitter", changes.jitter_ms)?;
    let shape = changes
        .jitter_shape
        .as_deref()
        .map(jitter_shape)
        .transpose()?;
    let tail = share("tail", changes.tail)?;
    let tail_mean_ms = millis("tail-mean", changes.tail_mean_ms)?;
    let tail_max_ms = millis("tail-max", changes.tail_max_ms)?;
    let loss = share("loss", changes.loss)?;
    if loss.is_some_and(|loss| loss >= 1.0) {
        return Err("--loss 1 loses everything: use less than 1".to_owned());
    }
    let burst = match changes.burst {
        Some(b) if !(1.0..=100.0).contains(&b) => {
            return Err(format!("--burst {b} is not between 1 and 100 sends"))
        }
        other => other,
    };
    let reorder = share("reorder", changes.reorder)?;
    let reorder_ms = millis("reorder-ms", changes.reorder_ms)?;
    let (pulse, livekit) = match changes.path.as_deref().map(str::to_ascii_lowercase) {
        None => (true, true),
        Some(path) => match path.as_str() {
            "both" => (true, true),
            "pulse" => (true, false),
            "livekit" => (false, true),
            other => return Err(format!("path `{other}`: use both, pulse or livekit")),
        },
    };
    let change = |spec: &mut LinkSpec| {
        if let Some(v) = delay_ms {
            spec.one_way_ms = v;
        }
        if let Some(v) = jitter_ms {
            spec.jitter_ms = v;
        }
        if let Some(v) = shape {
            spec.jitter_shape = v;
        }
        if tail.is_some() || tail_mean_ms.is_some() || tail_max_ms.is_some() {
            let current = spec.tail.unwrap_or(Tail {
                share: 0.0,
                mean_ms: TAIL_MEAN_MS,
                max_ms: TAIL_MAX_MS,
            });
            spec.tail = Some(Tail {
                share: tail.unwrap_or(current.share),
                mean_ms: tail_mean_ms.unwrap_or(current.mean_ms),
                max_ms: tail_max_ms.unwrap_or(current.max_ms),
            });
        }
        if let Some(v) = loss {
            spec.loss = v;
        }
        if let Some(v) = burst {
            spec.burst_len = v;
        }
        if let Some(v) = reorder {
            spec.reorder = v;
        }
        if let Some(v) = reorder_ms {
            spec.reorder_ms = Some(v);
        }
    };
    if pulse {
        change(&mut net.pulse);
    }
    if livekit {
        change(&mut net.livekit);
    }
    for (path, spec) in [("pulse", &net.pulse), ("livekit", &net.livekit)] {
        check_non_reordering(path, spec)?;
    }
    if *changes != Changes::default() {
        net.name = "custom";
    }
    Ok(net)
}

/// Refuse a non-reordering jitter whose cut reaches below a zero delay: the link would then hold
/// the short draws at zero and lengthen the mean delay past the one asked for.
fn check_non_reordering(path: &str, spec: &LinkSpec) -> Result<(), String> {
    let reach = TRUNCATION_STD * spec.jitter_ms;
    if spec.jitter_shape == Jitter::NonReordering && reach > spec.one_way_ms {
        return Err(format!(
            "the {path} path's nr jitter of {} ms reaches {reach} ms either way, past its delay of \
             {} ms: give a jitter of at most a third of the delay",
            spec.jitter_ms, spec.one_way_ms
        ));
    }
    Ok(())
}

/// `net` with its observer stall moved to start that long after `now_ms`, when the conditions
/// take effect; a repeating stall repeats from there.
pub(super) fn from_now(net: &Net, now_ms: f64) -> Net {
    Net {
        observer_stall: net
            .observer_stall
            .map(|(start, end)| (now_ms + start, now_ms + end)),
        ..*net
    }
}

fn spec_json(spec: &LinkSpec) -> serde_json::Value {
    json!({
        "oneWayMs": spec.one_way_ms,
        "jitterMs": spec.jitter_ms,
        "jitterShape": match spec.jitter_shape {
            Jitter::Uniform => "uniform",
            Jitter::NonReordering => "nr",
        },
        "tail": spec.tail.map(|tail| json!({
            "share": tail.share,
            "meanMs": tail.mean_ms,
            "maxMs": tail.max_ms,
        })),
        "loss": spec.loss,
        "burst": spec.burst_len,
        "reorder": spec.reorder,
        "reorderMs": spec.reorder_delay_ms(),
        // the shares as percentages, as the debug panel shows and sets them
        "lossPct": percent(spec.loss),
        "tailPct": percent(spec.tail.map_or(0.0, |tail| tail.share)),
        "reorderPct": percent(spec.reorder),
    })
}

/// A share as a percentage, to four places: a share set from a percentage reads back as it.
fn percent(share: f64) -> f64 {
    (share * 1e6).round() / 1e4
}

/// The value of the debug panel's select of conditions when no profile names them: `/net_impair
/// current`, which the select names Custom and which keeps the conditions as they are.
pub(super) const CURRENT: &str = "current";

/// What the debug panel's select of conditions shows for `impairment`: the profile that set them
/// while nothing changed them since, else [`CURRENT`]. The `custom` profile, set from the
/// console, shows as Custom too.
fn preset(impairment: &Impairment) -> &str {
    let label = impairment.label.as_str();
    if label != "custom" && profiles().any(|(name, _)| name == label) {
        label
    } else {
        CURRENT
    }
}

/// The conditions as `/net_impair` and the recording report them: `profile` (the profile and the
/// options that set them), `preset` ([`preset`]), `name` (what the conditions are). `stall` is the
/// observer's stall in milliseconds after the conditions took effect, `stallEveryMs` how often it
/// comes back and `senderFps` a weak sender's frame rates.
pub(super) fn impairment_json(impairment: &Impairment) -> serde_json::Value {
    let net = &impairment.net;
    json!({
        "profile": impairment.label,
        "preset": preset(impairment),
        "name": net.name,
        "pulse": spec_json(&net.pulse),
        "livekit": spec_json(&net.livekit),
        "stall": net.observer_stall.map(|(start, end)| [start, end]),
        "stallEveryMs": net.observer_stall_every_ms,
        "senderFps": net.sender_fps.map(|(low, high)| [low, high]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_are_the_rigs_conditions_by_name() {
        let none = Changes::default();
        assert_eq!(impairment("N1", &none).unwrap().net, Net::N1);
        assert_eq!(impairment("clean", &none).unwrap().net, Net::CLEAN);
        assert_eq!(
            impairment("n5-pulse-late", &none).unwrap().net,
            Net::N5_PULSE_LATE
        );
        assert_eq!(Impairment::default().net, Net::CLEAN);
        let custom = impairment("custom", &none).unwrap().net;
        assert_eq!(custom.pulse.jitter_shape, Jitter::NonReordering);
        // the rig's own conditions are left as they are
        assert_eq!(
            impairment("n2", &none).unwrap().net.pulse.jitter_shape,
            Jitter::Uniform
        );
        assert!(impairment("n99", &none)
            .unwrap_err()
            .contains("n5-livekit-late"));
    }

    /// the very bad networks and the weak sender are named as the rig names them, and report
    /// their repeating stall and the sender's frame rates
    #[test]
    fn the_very_bad_networks_are_named() {
        let none = Changes::default();
        for (name, net) in [
            ("n7", Net::N7),
            ("n8", Net::N8),
            ("n9", Net::N9),
            ("N10", Net::N10),
            ("weak-sender", Net::WEAK_SENDER),
        ] {
            assert_eq!(impairment(name, &none).unwrap().net, net, "{name}");
        }
        let n10 = impairment("n10", &none).unwrap();
        let reported = impairment_json(&n10);
        assert_eq!(reported["stallEveryMs"], 10_000.0);
        assert_eq!(reported["senderFps"], json!([10.0, 20.0]));
        assert!(reported["name"].as_str().unwrap().contains("N10"));
        // a handover's outage repeats from when the conditions take effect
        let n9 = from_now(&Net::N9, 5000.0);
        assert_eq!(n9.observer_stall, Some((7000.0, 9000.0)));
        assert_eq!(n9.observer_stall_every_ms, Some(10_000.0));
    }

    #[test]
    fn changes_apply_to_the_paths_named_and_rename_the_conditions() {
        let changes = Changes {
            delay_ms: Some(60.0),
            jitter_shape: Some("nr".into()),
            tail: Some(0.02),
            path: Some("livekit".into()),
            ..Default::default()
        };
        let net = impairment("n1", &changes).unwrap().net;
        assert_eq!(net.name, "custom");
        assert_eq!(net.pulse, Net::N1.pulse);
        assert_eq!(net.livekit.one_way_ms, 60.0);
        assert_eq!(net.livekit.jitter_ms, 10.0);
        assert_eq!(net.livekit.jitter_shape, Jitter::NonReordering);
        assert_eq!(
            net.livekit.tail,
            Some(Tail {
                share: 0.02,
                mean_ms: TAIL_MEAN_MS,
                max_ms: TAIL_MAX_MS
            })
        );
        let both = impairment(
            "custom",
            &Changes {
                loss: Some(0.1),
                ..Default::default()
            },
        )
        .unwrap()
        .net;
        assert_eq!((both.pulse.loss, both.livekit.loss), (0.1, 0.1));
    }

    #[test]
    fn values_out_of_range_are_refused() {
        let refused = |changes: Changes| impairment("clean", &changes).unwrap_err();
        assert!(refused(Changes {
            loss: Some(1.0),
            ..Default::default()
        })
        .contains("--loss"));
        assert!(refused(Changes {
            reorder: Some(-0.1),
            ..Default::default()
        })
        .contains("--reorder"));
        assert!(refused(Changes {
            delay_ms: Some(f64::NAN),
            ..Default::default()
        })
        .contains("--delay"));
        assert!(refused(Changes {
            burst: Some(0.5),
            ..Default::default()
        })
        .contains("--burst"));
        assert!(refused(Changes {
            jitter_shape: Some("gauss".into()),
            ..Default::default()
        })
        .contains("uniform or nr"));
        assert!(refused(Changes {
            path: Some("websocket".into()),
            ..Default::default()
        })
        .contains("both, pulse or livekit"));
        assert_eq!(jitter_shape("NR"), Ok(Jitter::NonReordering));
        assert_eq!(jitter_shape("uniform"), Ok(Jitter::Uniform));
    }

    /// each rig condition with jitter has a twin of the same delays, loss, stall and reorder
    /// share whose jitter keeps the order at the same spread, within the delay it is cut at
    #[test]
    fn the_rigs_jittery_conditions_have_non_reordering_twins() {
        let none = Changes::default();
        for (base, profile, _) in NON_REORDERING {
            let base = impairment(base, &none).unwrap().net;
            let twin = impairment(profile, &none).unwrap().net;
            for (base, twin) in [(base.pulse, twin.pulse), (base.livekit, twin.livekit)] {
                assert!(base.jitter_ms > 0.0 && base.jitter_shape == Jitter::Uniform);
                assert_eq!(twin.jitter_shape, Jitter::NonReordering, "{profile}");
                // the same standard deviation as the uniform draw's
                let uniform_deviation = base.jitter_ms / 3f64.sqrt();
                assert!(
                    (twin.jitter_ms - uniform_deviation).abs() < 1e-9,
                    "{profile}"
                );
                assert_eq!(
                    LinkSpec {
                        jitter_ms: base.jitter_ms,
                        jitter_shape: Jitter::Uniform,
                        ..twin
                    },
                    base,
                    "{profile}"
                );
                assert!(
                    TRUNCATION_STD * twin.jitter_ms <= twin.one_way_ms,
                    "{profile}"
                );
            }
            assert_eq!(twin.observer_stall, base.observer_stall);
        }
        assert!(profiles().any(|(name, _)| name == "n2-nr"));
    }

    /// a non-reordering jitter cut below a zero delay is refused, on the path it is asked of
    #[test]
    fn a_non_reordering_jitter_past_a_third_of_the_delay_is_refused() {
        let nr = |delay_ms, jitter_ms, path: Option<&str>| {
            impairment(
                "custom",
                &Changes {
                    delay_ms: Some(delay_ms),
                    jitter_ms: Some(jitter_ms),
                    path: path.map(str::to_owned),
                    ..Default::default()
                },
            )
        };
        assert!(nr(60.0, 20.0, None).is_ok());
        let refused = nr(50.0, 20.0, None).unwrap_err();
        assert!(
            refused.contains("pulse path") && refused.contains("a third"),
            "{refused}"
        );
        assert!(nr(50.0, 20.0, Some("livekit"))
            .unwrap_err()
            .contains("livekit path"));
        // a uniform jitter can reach past it: the rig's conditions do
        assert!(impairment(
            "custom",
            &Changes {
                delay_ms: Some(10.0),
                jitter_ms: Some(20.0),
                jitter_shape: Some("uniform".into()),
                ..Default::default()
            }
        )
        .is_ok());
    }

    #[test]
    fn a_stall_starts_after_the_conditions_take_effect() {
        let net = from_now(&Net::N4, 10_000.0);
        assert_eq!(net.observer_stall, Some((12_000.0, 12_500.0)));
        assert_eq!(from_now(&Net::N1, 10_000.0), Net::N1);
    }
}
