//! The one decision that a performance issue happened: one sampled frame of a second or more (a
//! freeze), or 10 s of sampled frames whose mean frame rate is under 15 FPS. Each issue is logged
//! at warn level under the target `perf`, with the frame-time breakdown, and sent as a
//! [`PerformanceIssueDetected`] event, which the HUD's stream offers the player to report. A
//! freeze simulated by `/simulate_freeze` is sent the same way but logged at info level, outside
//! `perf`: it is not a measurement.
//!
//! - Only sampled frames count: the loading screen, a window without focus, a hidden web tab and
//!   the first frame after any of them never read as an issue, and they discard the window.
//! - A frame of a minute or more is a suspend or a debugger stop, not a freeze: it discards the
//!   window too.
//! - One issue per episode: after an issue the detector stays quiet until a whole window passes at
//!   15 FPS or more.
//! - Windows sit end to end: a slow stretch that straddles two windows counts in each by its share,
//!   so 10 s at 8 FPS that starts mid-window can pass unreported when the frames around it are fast.

use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use common::{perf::FrameTimeBreakdown, rpc::RpcStreamSender};
use system_bridge::{PerformanceIssue, SystemApi};

use super::{frame_inputs::FrameInputs, populating_sample::PerformancePopulatingSample};

const PERFORMANCE_ISSUE_LOG_TARGET: &str = "perf";
const FREEZE_FRAME_SECONDS: f64 = 1.0;
const LOW_FRAME_RATE_FPS: f64 = 15.0;
const LOW_FRAME_RATE_WINDOW_SECONDS: f64 = 10.0;
/// A frame this long is a suspend or a debugger stop.
const SUSPENDED_FRAME_SECONDS: f64 = 60.0;
/// The frame `/simulate_freeze` feeds in place of the next sampled frame.
const SIMULATED_FREEZE_SECONDS: f64 = 2.5;

/// An issue the detector decided on this frame.
#[derive(Event, Clone, Copy, Debug)]
pub(crate) struct PerformanceIssueDetected(pub PerformanceIssue);

/// The low frame rate window under way and the episode latch. Written by
/// [`detect_performance_issue_system`] and `/simulate_freeze` only.
#[derive(Resource, Debug, Default)]
pub(crate) struct PerformanceIssueDetector {
    window_seconds: f64,
    window_frame_count: u32,
    /// An issue was reported and no healthy window has passed since.
    latched: bool,
    simulated_freeze_pending: bool,
    last_issue: Option<PerformanceIssue>,
}

/// An issue [`PerformanceIssueDetector::advance`] completed; `simulated` when `/simulate_freeze`
/// fed it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct DetectedIssue {
    issue: PerformanceIssue,
    simulated: bool,
}

impl PerformanceIssueDetector {
    /// Advances by one frame and returns the issue it completes, if any. A simulated freeze is
    /// always returned, whatever the latch, and leaves the latch as it is.
    fn advance(&mut self, frame_sampled: bool, frame_delta_seconds: f64) -> Option<DetectedIssue> {
        if !frame_sampled || frame_delta_seconds >= SUSPENDED_FRAME_SECONDS {
            self.discard_window();
            return None;
        }
        if std::mem::take(&mut self.simulated_freeze_pending) {
            self.discard_window();
            let issue = PerformanceIssue::Freeze {
                seconds: SIMULATED_FREEZE_SECONDS as f32,
            };
            self.last_issue = Some(issue);
            return Some(DetectedIssue {
                issue,
                simulated: true,
            });
        }
        if frame_delta_seconds >= FREEZE_FRAME_SECONDS {
            // the freeze would drag the window's mean down and report the same event twice
            self.discard_window();
            return self.report_once(PerformanceIssue::Freeze {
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
        if mean_fps >= LOW_FRAME_RATE_FPS {
            self.latched = false;
            return None;
        }
        self.report_once(PerformanceIssue::LowFrameRate {
            fps: mean_fps as f32,
        })
    }

    /// The measured issue, unless the episode already reported one.
    fn report_once(&mut self, issue: PerformanceIssue) -> Option<DetectedIssue> {
        if std::mem::replace(&mut self.latched, true) {
            return None;
        }
        self.last_issue = Some(issue);
        Some(DetectedIssue {
            issue,
            simulated: false,
        })
    }

    fn discard_window(&mut self) {
        self.window_seconds = 0.0;
        self.window_frame_count = 0;
    }

    /// The state for the Performance debug section: the window's seconds and frames, the latch,
    /// a pending simulated freeze and the last issue reported.
    pub(crate) fn debug_summary(&self) -> String {
        let last = match self.last_issue {
            None => "none".to_owned(),
            Some(PerformanceIssue::Freeze { seconds }) => format!("freeze {seconds:.1} s"),
            Some(PerformanceIssue::LowFrameRate { fps }) => format!("low frame rate {fps:.1} FPS"),
        };
        format!(
            "{:.1} s / {} / {}{} / {last}",
            self.window_seconds,
            self.window_frame_count,
            if self.latched { "latched" } else { "armed" },
            if self.simulated_freeze_pending {
                ", simulated freeze pending"
            } else {
                ""
            },
        )
    }
}

/// Advances the detector with the frame; sends each issue and logs it, a simulated one at info
/// level outside the target `perf`. Runs after the sample advanced, in its chain.
pub(crate) fn detect_performance_issue_system(
    sample: Res<PerformancePopulatingSample>,
    inputs: Res<FrameInputs>,
    breakdown: Res<FrameTimeBreakdown>,
    mut detector: ResMut<PerformanceIssueDetector>,
    mut issues: EventWriter<PerformanceIssueDetected>,
) {
    let Some(DetectedIssue { issue, simulated }) =
        detector.advance(sample.frame_sampled(), inputs.frame_delta_seconds)
    else {
        return;
    };
    issues.write(PerformanceIssueDetected(issue));
    let breakdown = describe_frame_time_breakdown(&breakdown);
    match issue {
        // not a measurement: kept out of the `perf` warnings a run is judged by
        PerformanceIssue::Freeze { seconds } if simulated => {
            info!("a simulated {seconds:.1} s freeze was sent for the report offer")
        }
        PerformanceIssue::Freeze { seconds } => warn!(
            target: PERFORMANCE_ISSUE_LOG_TARGET,
            "a frame took {:.0} ms; {breakdown}",
            seconds * 1000.0,
        ),
        PerformanceIssue::LowFrameRate { fps } => warn!(
            target: PERFORMANCE_ISSUE_LOG_TARGET,
            "mean frame rate {fps:.1} FPS over {LOW_FRAME_RATE_WINDOW_SECONDS:.0} s of sampled time; {breakdown}",
        ),
    }
}

/// Sends each detected issue to every `GetPerformanceIssueStream` subscriber (the HUD's bridge
/// scene).
pub(crate) fn publish_performance_issue_system(
    mut requests: EventReader<SystemApi>,
    mut issues: EventReader<PerformanceIssueDetected>,
    mut senders: Local<Vec<RpcStreamSender<PerformanceIssue>>>,
) {
    senders.extend(requests.read().filter_map(|ev| match ev {
        SystemApi::GetPerformanceIssueStream(sender) => Some(sender.clone()),
        _ => None,
    }));
    senders.retain(|sender| !sender.is_closed());
    for PerformanceIssueDetected(issue) in issues.read() {
        for sender in senders.iter() {
            let _ = sender.send(*issue);
        }
    }
}

fn describe_frame_time_breakdown(breakdown: &FrameTimeBreakdown) -> String {
    let optional = |value: Option<f32>| value.map_or("n/a".to_owned(), |ms| format!("{ms:.1}"));
    format!(
        "breakdown ms: main world {:.1}, scene loop {:.1}, sleep {:.1}, render CPU {:.1}, present wait {}, GPU {}; bottleneck {}",
        breakdown.main_world_schedules_ms,
        breakdown.scene_runtime_loop_ms,
        breakdown.frame_limiter_sleep_ms,
        breakdown.render_world_cpu_ms,
        optional(breakdown.swapchain_present_wait_ms),
        optional(breakdown.gpu_frame_time_ms),
        breakdown
            .bottleneck
            .map_or("unknown".to_owned(), |bottleneck| format!("{bottleneck:?}")),
    )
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

    fn measured(issue: PerformanceIssue) -> Option<DetectedIssue> {
        Some(DetectedIssue {
            issue,
            simulated: false,
        })
    }

    // binary fractions, so a window's frames add up to exactly its length
    const FAST_FRAME: f64 = 1.0 / 16.0;
    const SLOW_FRAME: f64 = 0.125;

    /// Feeds every frame of a window but its last.
    fn feed_window_but_last(detector: &mut PerformanceIssueDetector, frame_delta_seconds: f64) {
        let frames = (LOW_FRAME_RATE_WINDOW_SECONDS / frame_delta_seconds) as u32;
        for _ in 0..frames - 1 {
            assert_eq!(detector.advance(true, frame_delta_seconds), None);
        }
    }

    fn feed_window(
        detector: &mut PerformanceIssueDetector,
        frame_delta_seconds: f64,
    ) -> Option<DetectedIssue> {
        feed_window_but_last(detector, frame_delta_seconds);
        detector.advance(true, frame_delta_seconds)
    }

    #[test]
    fn a_frame_of_a_second_is_a_freeze() {
        let mut detector = PerformanceIssueDetector::default();
        assert_eq!(detector.advance(true, 0.999), None);
        assert_eq!(
            detector.advance(true, 1.0),
            measured(PerformanceIssue::Freeze { seconds: 1.0 })
        );
    }

    #[test]
    fn an_unsampled_frame_is_never_an_issue() {
        let mut detector = PerformanceIssueDetector::default();
        assert_eq!(detector.advance(false, 5.0), None);
    }

    #[test]
    fn a_frame_of_a_minute_is_a_suspend_not_a_freeze() {
        let mut detector = PerformanceIssueDetector::default();
        feed_window_but_last(&mut detector, SLOW_FRAME);
        assert_eq!(detector.advance(true, SUSPENDED_FRAME_SECONDS), None);
        assert_eq!(detector.advance(true, SLOW_FRAME), None);
    }

    #[test]
    fn a_window_under_15_fps_is_a_low_frame_rate() {
        let mut detector = PerformanceIssueDetector::default();
        assert_eq!(
            feed_window(&mut detector, SLOW_FRAME),
            measured(PerformanceIssue::LowFrameRate { fps: 8.0 })
        );
    }

    #[test]
    fn a_window_at_16_fps_is_no_issue() {
        let mut detector = PerformanceIssueDetector::default();
        assert_eq!(feed_window(&mut detector, FAST_FRAME), None);
    }

    #[test]
    fn a_pause_discards_the_window_and_a_whole_window_follows() {
        let mut detector = PerformanceIssueDetector::default();
        feed_window_but_last(&mut detector, SLOW_FRAME);
        assert_eq!(detector.advance(false, SLOW_FRAME), None);
        assert!(feed_window(&mut detector, SLOW_FRAME).is_some());
    }

    #[test]
    fn a_freeze_discards_the_window() {
        let mut detector = PerformanceIssueDetector::default();
        feed_window_but_last(&mut detector, SLOW_FRAME);
        assert!(matches!(
            detector.advance(true, 2.0),
            Some(DetectedIssue {
                issue: PerformanceIssue::Freeze { .. },
                simulated: false
            })
        ));
        assert_eq!(detector.advance(true, SLOW_FRAME), None);
    }

    #[test]
    fn a_slow_episode_reports_once_until_a_healthy_window() {
        let mut detector = PerformanceIssueDetector::default();
        assert!(feed_window(&mut detector, SLOW_FRAME).is_some());
        assert_eq!(feed_window(&mut detector, SLOW_FRAME), None);
        assert_eq!(detector.advance(true, 2.0), None);
        assert_eq!(feed_window(&mut detector, FAST_FRAME), None);
        assert!(feed_window(&mut detector, SLOW_FRAME).is_some());
    }

    #[test]
    fn a_simulated_freeze_waits_for_a_sampled_frame_and_ignores_the_latch() {
        let mut detector = PerformanceIssueDetector::default();
        assert!(feed_window(&mut detector, SLOW_FRAME).is_some());
        detector.simulated_freeze_pending = true;
        assert_eq!(detector.advance(false, FAST_FRAME), None);
        assert_eq!(
            detector.advance(true, FAST_FRAME),
            Some(DetectedIssue {
                issue: PerformanceIssue::Freeze { seconds: 2.5 },
                simulated: true,
            })
        );
        assert_eq!(detector.advance(true, FAST_FRAME), None);
    }

    #[test]
    fn a_measured_freeze_after_a_simulated_one_is_measured() {
        let mut detector = PerformanceIssueDetector::default();
        detector.simulated_freeze_pending = true;
        assert!(detector
            .advance(true, FAST_FRAME)
            .is_some_and(|detected| detected.simulated));
        assert_eq!(
            detector.advance(true, 2.0),
            measured(PerformanceIssue::Freeze { seconds: 2.0 })
        );
    }
}
