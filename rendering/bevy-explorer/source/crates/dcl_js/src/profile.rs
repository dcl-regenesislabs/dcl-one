//! A scene's side of `/scene_profile`: the request, which arrives with the engine's messages,
//! and the reply. What notes where the script's time goes is the guest the scene runs in; its
//! host asks [`step`] after each update what to tell it, and hands [`done`] what the guest
//! noted, which is read here. A place in the scene's bundle is then named as the place in the
//! file it was built from, where the bundle carries its source map and ran as it was built.

use std::collections::HashSet;

use common::structs::SceneJsFile;
use dcl_types::{SceneElapsedTime, SceneProfile, SceneResponse, SceneResponseSender};

use crate::{source_places::Places, State};

/// How much of its time a script runs between two notes of its stack.
pub const INTERVAL_MS: f64 = 1.0;

/// Put by a host whose guest notes where its script's time goes. A request to any other is
/// answered at once.
pub struct KeepsProfile {
    /// The guest runs the scene's javascript as it was built, and not rewritten: a line of what
    /// it runs is that line of the scene's bundle.
    pub runs_as_built: bool,
}

// the version of a guest's account this reads
const VERSION: u32 = 1;
// the name the interpreter guest gives a scene's bundle (`prelude.js`)
const BUNDLE: &str = "scene.js";
// What the stacks may come to once their places are named by file: files' names are longer
// than the bundle's, and a profile that grew past this keeps the bundle's places.
const MOST_NAMED_BYTES: usize = 2 * 1024 * 1024;

// asked for, and not yet begun: the scene's time it is to cover, in seconds
struct Asked(f64);

struct Noting {
    // the scene's elapsed time it ends at
    until: f64,
    ticks: u32,
}

/// What the host is to tell its guest after an update.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// begin noting, a stack each [`INTERVAL_MS`]
    Start,
    /// end it, and hand what the guest noted to [`done`]
    Stop,
}

pub(crate) fn asked(state: &mut impl State, millis: u32) {
    let refusal = if !state.has::<KeepsProfile>() {
        Some("this scene runs where no profile is kept")
    } else if state.has::<Asked>() || state.has::<Noting>() {
        Some("this scene is being profiled already")
    } else {
        None
    };
    match refusal {
        Some(refusal) => reply(state, Err(refusal.to_owned())),
        None => state.put(Asked(f64::from(millis) / 1000.0)),
    }
}

pub fn step(state: &mut impl State) -> Step {
    let elapsed = state.borrow::<SceneElapsedTime>().0;
    if let Some(noting) = state.try_borrow_mut::<Noting>() {
        noting.ticks += 1;
        return if elapsed >= noting.until {
            Step::Stop
        } else {
            Step::Nothing
        };
    }
    match state.try_take::<Asked>() {
        Some(Asked(seconds)) => {
            state.put(Noting {
                until: elapsed + seconds,
                ticks: 0,
            });
            Step::Start
        }
        None => Step::Nothing,
    }
}

pub fn done(state: &mut impl State, noted: Option<Vec<u8>>) {
    let Some(Noting { ticks, .. }) = state.try_take::<Noting>() else {
        return;
    };
    let profile = noted
        .ok_or_else(|| "the scene's guest handed nothing over".to_owned())
        .and_then(|noted| {
            read(ticks, &noted)
                .ok_or_else(|| "what the scene's guest noted could not be read".to_owned())
        })
        .map(|mut profile| {
            let as_built = state
                .try_borrow::<KeepsProfile>()
                .is_some_and(|keeps| keeps.runs_as_built);
            if let (true, Some(bundle)) = (as_built, state.try_borrow::<SceneJsFile>()) {
                name_by_file(&mut profile.stacks, &bundle.0);
            }
            profile
        });
    reply(state, profile);
}

// A guest's account: a version, the time counted, the time of the notes whose stack was not
// kept, the number of notes and of stacks, then each stack's time, length and text. Numbers
// are little-endian, times `f64` milliseconds, the rest `u32`.
fn read(ticks: u32, mut bytes: &[u8]) -> Option<SceneProfile> {
    fn take<'a>(bytes: &mut &'a [u8], count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = bytes.split_at_checked(count)?;
        *bytes = rest;
        Some(taken)
    }
    fn number(bytes: &mut &[u8]) -> Option<u32> {
        Some(u32::from_le_bytes(take(bytes, 4)?.try_into().ok()?))
    }
    fn time(bytes: &mut &[u8]) -> Option<f64> {
        let time = f64::from_le_bytes(take(bytes, 8)?.try_into().ok()?);
        (time.is_finite() && time >= 0.0).then_some(time)
    }
    if number(&mut bytes)? != VERSION {
        return None;
    }
    let counted_ms = time(&mut bytes)?;
    let unplaced_ms = time(&mut bytes)?;
    let samples = number(&mut bytes)?;
    let count = number(&mut bytes)?;
    let mut stacks = Vec::new();
    for _ in 0..count {
        let ms = time(&mut bytes)?;
        let length = number(&mut bytes)? as usize;
        let text = String::from_utf8_lossy(take(&mut bytes, length)?).into_owned();
        stacks.push((ms, text));
    }
    Some(SceneProfile {
        ticks,
        counted_ms,
        unplaced_ms,
        samples,
        stacks,
    })
}

// A frame's place in the bundle, and where in the frame's line it is written:
// `at f (scene.js:12:5)`. The bundle's first line is not looked at: the guest runs it behind
// something of its own, and a build that keeps its lines has nothing but a directive there.
fn place(frame: &str) -> Option<(std::ops::Range<usize>, u32, u32)> {
    let end = frame.trim_end().strip_suffix(')')?.len();
    let start = frame[..end].rfind(" (")? + 2;
    let mut parts = frame[start..end].rsplitn(3, ':');
    let column = parts.next()?.parse().ok()?;
    let line = parts.next()?.parse().ok()?;
    (parts.next()? == BUNDLE && line > 1).then_some((start..end, line, column))
}

// Each place in the bundle named as the place in the file it was built from, where the bundle
// carries a source map that says.
fn name_by_file(stacks: &mut [(f64, String)], bundle: &str) {
    let frames = stacks.iter().flat_map(|(_, stack)| stack.lines());
    let lines: HashSet<u32> = frames.filter_map(place).map(|(_, line, _)| line).collect();
    if lines.is_empty() {
        return;
    }
    let Some(places) = Places::of(bundle, &lines) else {
        return;
    };
    let named: Vec<String> = stacks
        .iter()
        .map(|(_, stack)| {
            let mut named = String::with_capacity(stack.len());
            for frame in stack.split_inclusive('\n') {
                let found = place(frame)
                    .and_then(|(at, line, column)| Some((at, places.of_place(line, column)?)));
                match found {
                    Some((at, (file, line, column))) => {
                        named.push_str(&frame[..at.start]);
                        named.push_str(&format!("{file}:{line}:{column}"));
                        named.push_str(&frame[at.end..]);
                    }
                    None => named.push_str(frame),
                }
            }
            named
        })
        .collect();
    if named.iter().map(String::len).sum::<usize>() > MOST_NAMED_BYTES {
        return;
    }
    for ((_, stack), named) in stacks.iter_mut().zip(named) {
        *stack = named;
    }
}

fn reply(state: &mut impl State, profile: Result<SceneProfile, String>) {
    // the engine stops waiting when the scene goes, so a reply that cannot be sent is no loss
    let _ = state
        .borrow::<SceneResponseSender>()
        .try_send(SceneResponse::Profile(profile));
}

#[cfg(test)]
mod tests {
    use dcl_types::{scene_response_channel, SceneId, SceneResponseReceiver};

    use super::*;
    use crate::test_state::TestState;

    fn scene_at(elapsed: f64) -> (TestState, SceneResponseReceiver) {
        let (sender, receiver) = scene_response_channel();
        let mut state = TestState::default();
        state.put(SceneResponseSender::new(SceneId::DUMMY, sender));
        state.put(SceneElapsedTime(elapsed));
        (state, receiver)
    }

    #[test]
    fn a_host_that_keeps_no_profile_says_so_at_once() {
        let (mut state, mut replies) = scene_at(100.0);
        asked(&mut state, 2000);
        assert!(matches!(
            replies.try_recv(),
            Ok((_, SceneResponse::Profile(Err(_))))
        ));
        assert_eq!(step(&mut state), Step::Nothing);
    }

    #[test]
    fn a_profile_covers_the_scene_time_asked_for_and_counts_its_updates() {
        let (mut state, mut replies) = scene_at(100.0);
        state.put(KeepsProfile {
            runs_as_built: true,
        });
        asked(&mut state, 2000);
        assert_eq!(step(&mut state), Step::Start);
        state.put(SceneElapsedTime(101.0));
        assert_eq!(step(&mut state), Step::Nothing);
        // one at a time
        asked(&mut state, 2000);
        assert!(matches!(
            replies.try_recv(),
            Ok((_, SceneResponse::Profile(Err(_))))
        ));
        state.put(SceneElapsedTime(102.0));
        assert_eq!(step(&mut state), Step::Stop);
        done(
            &mut state,
            Some(account(4.0, 1.0, 3, &[(3.0, "    at f (scene.js:2:1)\n")])),
        );
        let Ok((_, SceneResponse::Profile(Ok(profile)))) = replies.try_recv() else {
            panic!("no profile");
        };
        assert_eq!(
            profile,
            SceneProfile {
                ticks: 2,
                counted_ms: 4.0,
                unplaced_ms: 1.0,
                samples: 3,
                stacks: vec![(3.0, "    at f (scene.js:2:1)\n".to_owned())],
            }
        );
        assert_eq!(step(&mut state), Step::Nothing);
    }

    fn account(counted: f64, unplaced: f64, samples: u32, stacks: &[(f64, &str)]) -> Vec<u8> {
        let mut out = VERSION.to_le_bytes().to_vec();
        out.extend(counted.to_le_bytes());
        out.extend(unplaced.to_le_bytes());
        out.extend(samples.to_le_bytes());
        out.extend((stacks.len() as u32).to_le_bytes());
        for (ms, stack) in stacks {
            out.extend(ms.to_le_bytes());
            out.extend((stack.len() as u32).to_le_bytes());
            out.extend(stack.as_bytes());
        }
        out
    }

    #[test]
    fn an_account_that_cannot_be_read_is_refused() {
        let whole = account(1.0, 0.0, 1, &[(1.0, "    at f (a.js:1:1)\n")]);
        for cut in 0..whole.len() {
            assert!(read(1, &whole[..cut]).is_none());
        }
        let mut another_version = whole.clone();
        another_version[0] = 2;
        assert!(read(1, &another_version).is_none());
        // a stack longer than what follows it
        let mut long = whole.clone();
        let length_at = 4 + 8 + 8 + 4 + 4 + 8;
        long[length_at..length_at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(read(1, &long).is_none());
        assert!(read(1, &whole).is_some());
    }

    // A bundle of two lines after its directive, whose map says the second is `src/a.ts` 5:3
    // and the third `src/a.ts` 6:3 up to its tenth column and `src/b.ts` 1:1 from there
    // (`;AAIE;AACA,UCLF`).
    const BUNDLE_WITH_ITS_MAP: &str = concat!(
        "\"use strict\";\nfirst();\nsecond(); third();\n",
        "//# sourceMappingURL=data:application/json;base64,",
        "eyJ2ZXJzaW9uIjozLCJzb3VyY2VzIjpbIi4uL3NyYy9hLnRzIiwiLi4vc3JjL2IudHMiXSwibWFwcGluZ3MiOiI7QUFJRTtBQUNBLFVDTEYiLCJuYW1lcyI6W119\n",
    );

    fn stacks_of(runs_as_built: bool, bundle: &str) -> Vec<String> {
        let (mut state, mut replies) = scene_at(0.0);
        state.put(KeepsProfile { runs_as_built });
        state.put(SceneJsFile(std::sync::Arc::new(bundle.to_owned())));
        asked(&mut state, 1000);
        assert_eq!(step(&mut state), Step::Start);
        state.put(SceneElapsedTime(1.0));
        assert_eq!(step(&mut state), Step::Stop);
        let stacks = [
            (
                2.0,
                "    at third (scene.js:3:11)\n    at first (scene.js:2:1)\n    at update (prelude.js:450:34)\n",
            ),
            (
                1.0,
                "    at idle (missing)\n    at top (scene.js:1:40)\n    at map (native)\n    at far (scene.js:9:1)\n",
            ),
        ];
        done(&mut state, Some(account(3.0, 0.0, 3, &stacks)));
        let Ok((_, SceneResponse::Profile(Ok(profile)))) = replies.try_recv() else {
            panic!("no profile");
        };
        profile.stacks.into_iter().map(|(_, stack)| stack).collect()
    }

    #[test]
    fn a_place_in_a_bundle_run_as_built_is_named_by_the_file_it_was_built_from() {
        assert_eq!(
            stacks_of(true, BUNDLE_WITH_ITS_MAP),
            [
                "    at third (src/b.ts:1:1)\n    at first (src/a.ts:5:3)\n    at update (prelude.js:450:34)\n",
                // no place, the bundle's first line, the interpreter's own, a line the map
                // says nothing of
                "    at idle (missing)\n    at top (scene.js:1:40)\n    at map (native)\n    at far (scene.js:9:1)\n",
            ]
        );
    }

    #[test]
    fn a_rewritten_bundle_and_one_without_a_map_keep_the_bundles_places() {
        let as_noted = [
            "    at third (scene.js:3:11)\n    at first (scene.js:2:1)\n    at update (prelude.js:450:34)\n",
            "    at idle (missing)\n    at top (scene.js:1:40)\n    at map (native)\n    at far (scene.js:9:1)\n",
        ];
        assert_eq!(stacks_of(false, BUNDLE_WITH_ITS_MAP), as_noted);
        assert_eq!(stacks_of(true, "\"use strict\";\nfirst();\n"), as_noted);
    }

    #[test]
    fn a_guest_that_hands_nothing_over_is_reported() {
        let (mut state, mut replies) = scene_at(0.0);
        state.put(KeepsProfile {
            runs_as_built: true,
        });
        asked(&mut state, 1000);
        assert_eq!(step(&mut state), Step::Start);
        state.put(SceneElapsedTime(1.0));
        assert_eq!(step(&mut state), Step::Stop);
        done(&mut state, None);
        assert!(matches!(
            replies.try_recv(),
            Ok((_, SceneResponse::Profile(Err(_))))
        ));
    }
}
