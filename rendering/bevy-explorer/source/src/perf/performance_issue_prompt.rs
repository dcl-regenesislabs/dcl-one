//! The performance issues the HUD offers the player to report, by the thresholds of the issue log
//! ([`super::performance_issue_log`]): one sampled frame of a second or more (a freeze), or a window
//! of 10 s of sampled frames whose mean frame rate is under 15 FPS. Only sampled frames count, so
//! the loading screen, a window without focus and the first frame after either never read as an
//! issue.

use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use common::rpc::RpcStreamSender;
use system_bridge::{PerformanceIssue, SystemApi};

use super::{
    frame_inputs::FrameInputs,
    performance_issue_log::{LONG_FRAME_THRESHOLD_MS, LOW_MEAN_FPS_THRESHOLD},
    populating_sample::PerformancePopulatingSample,
};

const FREEZE_FRAME_SECONDS: f64 = LONG_FRAME_THRESHOLD_MS as f64 / 1000.0;
const LOW_FRAME_RATE_FPS: f64 = LOW_MEAN_FPS_THRESHOLD as f64;
/// Shorter than the 15 s sample the log judges, so the offer follows the drop while the player
/// still remembers it.
pub const LOW_FRAME_RATE_WINDOW_SECONDS: f64 = 10.0;
/// The frame `/simulate_freeze` feeds in place of the next sampled frame.
const SIMULATED_FREEZE_SECONDS: f64 = 2.5;

/// The low frame rate window under way. Written by [`publish_performance_issue_system`] and
/// `/simulate_freeze` only.
#[derive(Resource, Debug, Default)]
pub struct PerformanceIssueDetector {
    window_seconds: f64,
    window_frame_count: u32,
    simulated_freeze_pending: bool,
}

impl PerformanceIssueDetector {
    /// Advances by one frame. A frame that is not sampled discards the window, so frames on
    /// either side of a pause are never averaged together.
    pub fn advance(
        &mut self,
        frame_sampled: bool,
        frame_delta_seconds: f64,
    ) -> Option<PerformanceIssue> {
        if !frame_sampled {
            self.discard_window();
            return None;
        }
        let frame_delta_seconds = if std::mem::take(&mut self.simulated_freeze_pending) {
            SIMULATED_FREEZE_SECONDS
        } else {
            frame_delta_seconds
        };
        if frame_delta_seconds >= FREEZE_FRAME_SECONDS {
            // the freeze would drag the window's mean down and report the same event twice
            self.discard_window();
            return Some(PerformanceIssue::Freeze {
                seconds: frame_delta_seconds as f32,
            });
        }
        self.window_seconds += frame_delta_seconds;
        self.window_frame_count += 1;
        if self.window_seconds < LOW_FRAME_RATE_WINDOW_SECONDS {
            return None;
        }
        let mean_fps = f64::from(self.window_frame_count) / self.window_seconds;
        self.discard_window();
        (mean_fps < LOW_FRAME_RATE_FPS).then_some(PerformanceIssue::LowFrameRate {
            fps: mean_fps as f32,
        })
    }

    fn discard_window(&mut self) {
        self.window_seconds = 0.0;
        self.window_frame_count = 0;
    }
}

/// Advances the detector with the frame and sends each issue to every `GetPerformanceIssueStream`
/// subscriber (the HUD's bridge scene). Runs after the sample advanced.
pub(crate) fn publish_performance_issue_system(
    mut requests: EventReader<SystemApi>,
    mut senders: Local<Vec<RpcStreamSender<PerformanceIssue>>>,
    mut detector: ResMut<PerformanceIssueDetector>,
    sample: Res<PerformancePopulatingSample>,
    inputs: Res<FrameInputs>,
) {
    senders.extend(requests.read().filter_map(|ev| match ev {
        SystemApi::GetPerformanceIssueStream(sender) => Some(sender.clone()),
        _ => None,
    }));
    senders.retain(|sender| !sender.is_closed());
    let Some(issue) = detector.advance(sample.frame_sampled(), inputs.frame_delta_seconds) else {
        return;
    };
    debug!("performance issue offered for report: {issue:?}");
    for sender in senders.iter() {
        let _ = sender.send(issue);
    }
}

/// Feed a 2.5 s frame to the performance issue detector in place of the next sampled frame.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/simulate_freeze")]
pub(super) struct SimulateFreezeCommand;

pub(super) fn simulate_freeze(
    mut input: ConsoleCommand<SimulateFreezeCommand>,
    mut detector: ResMut<PerformanceIssueDetector>,
) {
    if input.take().is_none_or(|parsed| parsed.is_err()) {
        return;
    }
    detector.simulated_freeze_pending = true;
    input.reply_ok("the next sampled frame reads as a 2.5 s freeze");
}

#[cfg(test)]
mod tests {
    use super::*;

    // binary fractions, so a window's frames add up to exactly its length
    const FAST_FRAME: f64 = 1.0 / 64.0;
    const SLOW_FRAME: f64 = 0.25;

    /// Feeds every frame of a window but its last.
    fn feed_window_but_last(detector: &mut PerformanceIssueDetector, frame_delta_seconds: f64) {
        let frames = (LOW_FRAME_RATE_WINDOW_SECONDS / frame_delta_seconds) as u32;
        for _ in 0..frames - 1 {
            assert_eq!(detector.advance(true, frame_delta_seconds), None);
        }
    }

    #[test]
    fn a_frame_of_a_second_is_a_freeze() {
        let mut detector = PerformanceIssueDetector::default();
        assert_eq!(detector.advance(true, 0.999), None);
        assert_eq!(
            detector.advance(true, 1.0),
            Some(PerformanceIssue::Freeze { seconds: 1.0 })
        );
    }

    #[test]
    fn an_unsampled_frame_is_never_an_issue() {
        let mut detector = PerformanceIssueDetector::default();
        assert_eq!(detector.advance(false, 5.0), None);
    }

    #[test]
    fn a_window_under_15_fps_is_a_low_frame_rate() {
        let mut detector = PerformanceIssueDetector::default();
        feed_window_but_last(&mut detector, SLOW_FRAME);
        let Some(PerformanceIssue::LowFrameRate { fps }) = detector.advance(true, SLOW_FRAME)
        else {
            panic!("expected a low frame rate");
        };
        assert_eq!(fps, 4.0);
    }

    #[test]
    fn a_window_at_64_fps_is_no_issue() {
        let mut detector = PerformanceIssueDetector::default();
        feed_window_but_last(&mut detector, FAST_FRAME);
        assert_eq!(detector.advance(true, FAST_FRAME), None);
    }

    #[test]
    fn a_pause_discards_the_window() {
        let mut detector = PerformanceIssueDetector::default();
        feed_window_but_last(&mut detector, SLOW_FRAME);
        assert_eq!(detector.advance(false, SLOW_FRAME), None);
        assert_eq!(detector.advance(true, SLOW_FRAME), None);
    }

    #[test]
    fn a_freeze_discards_the_window() {
        let mut detector = PerformanceIssueDetector::default();
        feed_window_but_last(&mut detector, SLOW_FRAME);
        assert!(matches!(
            detector.advance(true, 2.0),
            Some(PerformanceIssue::Freeze { .. })
        ));
        assert_eq!(detector.advance(true, SLOW_FRAME), None);
    }

    #[test]
    fn a_simulated_freeze_waits_for_a_sampled_frame() {
        let mut detector = PerformanceIssueDetector {
            simulated_freeze_pending: true,
            ..default()
        };
        assert_eq!(detector.advance(false, FAST_FRAME), None);
        assert_eq!(
            detector.advance(true, FAST_FRAME),
            Some(PerformanceIssue::Freeze { seconds: 2.5 })
        );
        assert_eq!(detector.advance(true, FAST_FRAME), None);
    }
}
