//! A scene's side of `/scene_profile`: the request, which arrives with the engine's messages,
//! and the reply. What notes where the script's time goes is the guest the scene runs in; its
//! host asks [`step`] after each update what to tell it.

use dcl_types::{SceneElapsedTime, SceneProfile, SceneResponse, SceneResponseSender};

use crate::State;

/// How much of its time a script runs between two notes of its stack.
pub const INTERVAL_MS: f64 = 1.0;

/// Put by a host whose guest notes where its script's time goes. A request to any other is
/// answered at once.
pub struct KeepsProfile;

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
        .map(|noted| SceneProfile { ticks, noted })
        .ok_or_else(|| "the scene's guest handed nothing over".to_owned());
    reply(state, profile);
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
        state.put(KeepsProfile);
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
        done(&mut state, Some(vec![1, 2, 3]));
        let Ok((_, SceneResponse::Profile(Ok(profile)))) = replies.try_recv() else {
            panic!("no profile");
        };
        assert_eq!((profile.ticks, profile.noted), (2, vec![1, 2, 3]));
        assert_eq!(step(&mut state), Step::Nothing);
    }

    #[test]
    fn a_guest_that_hands_nothing_over_is_reported() {
        let (mut state, mut replies) = scene_at(0.0);
        state.put(KeepsProfile);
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
