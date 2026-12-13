//! The ghost's trajectory drawn in the world while `/self_replica gizmos on`: the pose it was drawn
//! at over the last second (yellow, a trail behind the ghost that shows how it moved), the
//! states that reached it over the last seconds, each a sphere coloured by how it came (white in
//! the regular stream, cyan for a start from rest the buffer made, red for a snap or a teleport,
//! grey otherwise) with an arrow of its velocity, the path the playback draws through the states
//! it keeps (green), the playhead on that path (green, orange while it runs past the newest state,
//! with a line back to that state) and the correction still hidden under the drawn pose (magenta,
//! from the path to the pose).
//!
//! Everything is drawn where the ghost is drawn, its offset included: the states reach the
//! playback offset already. [`Trace`] keeps what the playback forgets: the drawn poses and the
//! states past those it keeps. [`drawing`] turns the trace and the playback's path into lines and
//! points, apart from the gizmos that draw them.

use std::collections::VecDeque;

use bevy::{color::palettes::css, prelude::*};

use super::{SelfReplica, SelfReplicaGhost};
use crate::{foreign_dynamics::RemoteTimeline, remote_timeline::buffer::Point};

/// How long the drawn pose trails, real seconds.
pub(super) const TRAIL_SECS: f64 = 1.0;
/// How long the received states are kept, server seconds before the newest.
pub(super) const MARK_SECS: f64 = 2.5;
/// The path is drawn at this many points a server second, and at every state.
const CURVE_POINTS_PER_SEC: f64 = 60.0;
/// A velocity arrow is as long as the distance it moves in this long, seconds.
const ARROW_SECS: f32 = 0.2;
const MARK_RADIUS: f32 = 0.05;
const PLAYHEAD_RADIUS: f32 = 0.08;
/// A state further than this behind the newest one kept is of another clock: the trace starts
/// over, as the playback does.
const ROLLBACK_SECS: f64 = 60.0;

/// How a received state came, as its sphere's colour shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MarkKind {
    /// In the sender's regular stream: its chord is a velocity.
    Continuous,
    /// A start from rest the buffer synthesized.
    Synthetic,
    /// A teleport, or a jump the path cannot draw: the pose holds the state before it and snaps.
    Snap,
    /// Anything else: a join, a full state, a resync's reply after a gap.
    Other,
}

impl MarkKind {
    fn of(point: &Point) -> Self {
        if point.snap || point.teleport {
            Self::Snap
        } else if point.synthetic {
            Self::Synthetic
        } else if point.continuous {
            Self::Continuous
        } else {
            Self::Other
        }
    }

    fn color(self) -> Color {
        match self {
            Self::Continuous => css::WHITE.into(),
            Self::Synthetic => css::AQUA.into(),
            Self::Snap => css::RED.into(),
            Self::Other => css::GRAY.into(),
        }
    }
}

/// One received state as drawn: where it is, how it came, and where its velocity arrow ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Mark {
    pub(super) at: Vec3,
    pub(super) kind: MarkKind,
    pub(super) arrow: Option<Vec3>,
}

/// What the gizmos keep of a running ghost that its playback forgets.
#[derive(Debug, Default)]
pub(super) struct Trace {
    /// The drawn pose, each with the real time it was drawn at, oldest first.
    trail: VecDeque<(f64, Vec3)>,
    /// The received states, by server time, oldest first.
    marks: VecDeque<Point>,
}

impl Trace {
    /// Take in a frame: the pose drawn at `now` (real seconds) and the states the playback keeps.
    pub(super) fn observe(&mut self, now: f64, drawn: Vec3, points: &[Point]) {
        self.trail.push_back((now, drawn));
        while self
            .trail
            .front()
            .is_some_and(|(at, _)| *at < now - TRAIL_SECS)
        {
            self.trail.pop_front();
        }
        for point in points {
            let newest = self.marks.back().map(|newest| newest.s);
            if newest.is_some_and(|newest| point.s < newest - ROLLBACK_SECS) {
                // another clock: what was kept is not comparable
                self.marks.clear();
            }
            match self
                .marks
                .binary_search_by(|kept| kept.s.total_cmp(&point.s))
            {
                // the same state resolved again: the playback's is the latest word
                Ok(i) => self.marks[i] = *point,
                Err(i) => self.marks.insert(i, *point),
            }
        }
        if let Some(newest) = self.marks.back().map(|newest| newest.s) {
            while self
                .marks
                .front()
                .is_some_and(|oldest| oldest.s < newest - MARK_SECS)
            {
                self.marks.pop_front();
            }
        }
    }

    /// Forget everything: the ghost moved where none of it stands.
    pub(super) fn clear(&mut self) {
        self.trail.clear();
        self.marks.clear();
    }

    pub(super) fn trail(&self) -> impl Iterator<Item = Vec3> + '_ {
        self.trail.iter().map(|(_, at)| *at)
    }

    pub(super) fn marks(&self) -> &VecDeque<Point> {
        &self.marks
    }
}

/// The playhead as drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Playhead {
    pub(super) at: Vec3,
    pub(super) extrapolating: bool,
    /// Past the newest state: that state, which a line joins to the playhead.
    pub(super) from_newest: Option<Vec3>,
}

/// What the gizmos draw of the ghost in a frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Drawing {
    pub(super) trail: Vec<Vec3>,
    pub(super) marks: Vec<Mark>,
    /// The path through the states the playback keeps, at the times it is drawn at.
    pub(super) curve: Vec<Vec3>,
    pub(super) playhead: Option<Playhead>,
    /// From the path at the playhead to the drawn pose, while a correction is hidden under it.
    pub(super) correction: Option<(Vec3, Vec3)>,
}

/// The playback as the gizmos read it in a frame.
pub(super) struct PathView<'a, F: Fn(f64) -> Option<Vec3>> {
    /// The states the playback keeps, oldest first.
    pub(super) points: &'a [Point],
    pub(super) t_play: Option<f64>,
    /// The correction hidden under the drawn pose, metres; the pose is the path's position plus it.
    pub(super) offset: Option<Vec3>,
    /// The path's position at a server time, as the pose reads it.
    pub(super) path: F,
}

/// What the gizmos draw of `trace` and the playback `view`.
pub(super) fn drawing<F: Fn(f64) -> Option<Vec3>>(trace: &Trace, view: &PathView<F>) -> Drawing {
    let marks = trace
        .marks()
        .iter()
        .map(|point| Mark {
            at: point.position,
            kind: MarkKind::of(point),
            arrow: point
                .velocity
                .filter(|velocity| velocity.length_squared() > 1e-6)
                .map(|velocity| point.position + velocity * ARROW_SECS),
        })
        .collect();
    let curve = match (view.points.first(), view.points.last()) {
        (Some(first), Some(last)) if last.s > first.s => {
            let steps = ((last.s - first.s) * CURVE_POINTS_PER_SEC).ceil() as usize;
            let mut times: Vec<f64> = (0..=steps)
                .map(|i| (first.s + i as f64 / CURVE_POINTS_PER_SEC).min(last.s))
                .chain(view.points.iter().map(|point| point.s))
                .collect();
            times.sort_by(f64::total_cmp);
            times.dedup();
            times.into_iter().filter_map(&view.path).collect()
        }
        _ => Vec::new(),
    };
    let newest = view.points.last();
    let playhead = view.t_play.and_then(|t_play| {
        let at = (view.path)(t_play)?;
        let extrapolating = newest.is_some_and(|newest| t_play > newest.s);
        Some(Playhead {
            at,
            extrapolating,
            from_newest: newest
                .filter(|_| extrapolating)
                .map(|newest| newest.position),
        })
    });
    let correction = playhead.zip(view.offset).and_then(|(playhead, offset)| {
        (offset.length_squared() > 1e-6).then_some((playhead.at, playhead.at + offset))
    });
    Drawing {
        trail: trace.trail().collect(),
        marks,
        curve,
        playhead,
        correction,
    }
}

/// Keep the running ghost's trace while the gizmos are on, after its pose is placed this frame.
pub(super) fn trace_ghost(
    mut replica: ResMut<SelfReplica>,
    ghosts: Query<(&GlobalTransform, &RemoteTimeline), With<SelfReplicaGhost>>,
    real: Res<Time<Real>>,
) {
    let SelfReplica { run, view, .. } = &mut *replica;
    let Some(run) = run.as_mut() else {
        return;
    };
    if !view.gizmos {
        return;
    }
    let Ok((transform, timeline)) = ghosts.get(run.ghost) else {
        return;
    };
    // drawn once a state reached it
    if timeline.probe().t_play.is_none() {
        return;
    }
    run.trace.observe(
        real.elapsed_secs_f64(),
        transform.translation(),
        timeline.points(),
    );
}

/// Draw the running ghost's trajectory while the gizmos are on.
pub(super) fn draw_trajectory(
    mut gizmos: Gizmos,
    replica: Res<SelfReplica>,
    timelines: Query<&RemoteTimeline, With<SelfReplicaGhost>>,
) {
    if !replica.view.gizmos {
        return;
    }
    let Some(run) = replica.run.as_ref() else {
        return;
    };
    let Ok(timeline) = timelines.get(run.ghost) else {
        return;
    };
    let view = PathView {
        points: timeline.points(),
        t_play: timeline.probe().t_play,
        offset: timeline.correction_offset(),
        path: |t: f64| timeline.path_at(t),
    };
    let drawn = drawing(&run.trace, &view);
    gizmos.linestrip(drawn.trail, css::YELLOW);
    gizmos.linestrip(drawn.curve, css::LIME);
    for mark in drawn.marks {
        let color = mark.kind.color();
        gizmos.sphere(Isometry3d::from_translation(mark.at), MARK_RADIUS, color);
        if let Some(end) = mark.arrow {
            gizmos.arrow(mark.at, end, color);
        }
    }
    if let Some(playhead) = drawn.playhead {
        let color = if playhead.extrapolating {
            css::ORANGE
        } else {
            css::LIME
        };
        gizmos.sphere(
            Isometry3d::from_translation(playhead.at),
            PLAYHEAD_RADIUS,
            color,
        );
        if let Some(newest) = playhead.from_newest {
            gizmos.line(newest, playhead.at, css::ORANGE);
        }
    }
    if let Some((from, to)) = drawn.correction {
        gizmos.line(from, to, css::MAGENTA);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote_timeline::legacy_animation::Announced;

    /// A state of the regular stream at `s` server seconds, `x` metres east, walking east at
    /// 2 m/s.
    fn point(s: f64, x: f32) -> Point {
        Point {
            s,
            position: Vec3::X * x,
            velocity: Some(Vec3::X * 2.0),
            yaw: 0.0,
            grounded: true,
            jump_count: 0,
            announced: Announced::None,
            movement_blend: None,
            full_velocity: false,
            snap: false,
            teleport: false,
            continuous: true,
            synthetic: false,
            observed: Vec3::X * x,
            half_step: Vec3::ZERO,
        }
    }

    /// the trail keeps the poses of the last second; the marks keep the states of the last 2.5
    /// server seconds in order, a state resolved again replacing the one kept, and start over at
    /// a state of another clock
    #[test]
    fn the_trace_keeps_a_second_of_poses_and_seconds_of_states() {
        let mut trace = Trace::default();
        for i in 0..=12 {
            // quarter seconds, exact in binary
            let now = f64::from(i) * 0.25;
            trace.observe(now, Vec3::X * now as f32, &[point(10.0 + now, now as f32)]);
        }
        let trail: Vec<Vec3> = trace.trail().collect();
        assert_eq!(
            trail,
            [2.0, 2.25, 2.5, 2.75, 3.0].map(|x| Vec3::X * x).to_vec()
        );
        let times = |trace: &Trace| trace.marks().iter().map(|p| p.s).collect::<Vec<f64>>();
        assert_eq!(times(&trace).len(), 11);
        assert_eq!(times(&trace)[0], 10.5);
        assert_eq!(*times(&trace).last().unwrap(), 13.0);

        // the same state again, now a snap; a late one in its place
        let snapped = Point {
            snap: true,
            ..point(12.0, 2.0)
        };
        trace.observe(3.25, Vec3::ZERO, &[snapped, point(11.1, 1.1)]);
        let kept = times(&trace);
        assert_eq!(kept.len(), 12);
        assert!(kept.windows(2).all(|w| w[0] < w[1]), "{kept:?}");
        assert!(trace.marks().iter().any(|p| p.s == 12.0 && p.snap));

        // another clock
        trace.observe(3.5, Vec3::ZERO, &[point(-90.0, 0.0)]);
        assert_eq!(times(&trace), vec![-90.0]);
        trace.clear();
        assert!(trace.marks().is_empty() && trace.trail().next().is_none());
    }

    /// each state is a mark of its kind with an arrow of its velocity; the path is drawn at 60
    /// points a second and at every state; the playhead past the newest state is extrapolating
    /// and joined to it; a correction is a line from the path to the pose
    #[test]
    fn the_drawing_marks_the_states_the_path_the_playhead_and_the_correction() {
        let points = [
            point(1.0, 0.0),
            Point {
                synthetic: true,
                continuous: false,
                velocity: None,
                ..point(1.5, 1.0)
            },
            Point {
                snap: true,
                ..point(2.0, 2.0)
            },
            Point {
                continuous: false,
                ..point(2.5, 3.0)
            },
        ];
        let mut trace = Trace::default();
        trace.observe(0.0, Vec3::ZERO, &points);
        // a straight path at 2 m/s from the origin at 1 s
        let path = |t: f64| Some(Vec3::X * ((t - 1.0) * 2.0) as f32);
        let view = |t_play: Option<f64>, offset: Option<Vec3>| PathView {
            points: &points,
            t_play,
            offset,
            path,
        };

        let drawn = drawing(&trace, &view(Some(3.0), Some(Vec3::Z * 0.5)));
        assert_eq!(drawn.trail, vec![Vec3::ZERO]);
        let kinds: Vec<MarkKind> = drawn.marks.iter().map(|mark| mark.kind).collect();
        assert_eq!(
            kinds,
            [
                MarkKind::Continuous,
                MarkKind::Synthetic,
                MarkKind::Snap,
                MarkKind::Other
            ]
        );
        let arrow = drawn.marks[0].arrow.expect("a velocity");
        assert!((arrow - Vec3::X * 0.4).length() < 1e-6, "{arrow}");
        assert_eq!(drawn.marks[1].arrow, None);
        // 1.5 s at 60 a second, both ends included; the states fall on that grid
        assert_eq!(drawn.curve.len(), 91);
        assert_eq!(drawn.curve[0], Vec3::ZERO);
        assert_eq!(*drawn.curve.last().unwrap(), Vec3::X * 3.0);
        let playhead = drawn.playhead.expect("a playhead");
        assert!(playhead.extrapolating);
        assert_eq!(playhead.at, Vec3::X * 4.0);
        assert_eq!(playhead.from_newest, Some(Vec3::X * 3.0));
        assert_eq!(
            drawn.correction,
            Some((Vec3::X * 4.0, Vec3::X * 4.0 + Vec3::Z * 0.5))
        );

        let inside = drawing(&trace, &view(Some(2.0), Some(Vec3::ZERO)));
        let playhead = inside.playhead.expect("a playhead");
        assert!(!playhead.extrapolating && playhead.from_newest.is_none());
        assert_eq!(playhead.at, Vec3::X * 2.0);
        assert_eq!(inside.correction, None);

        let before = drawing(&trace, &view(None, None));
        assert_eq!((before.playhead, before.correction), (None, None));
        let empty = drawing(
            &Trace::default(),
            &PathView {
                points: &[],
                t_play: None,
                offset: None,
                path,
            },
        );
        assert_eq!(empty, Drawing::default());
    }
}
