use std::{collections::VecDeque, ops::Range, time::Instant};

const SCENE_CALLS: usize = 32;
const SCENE_BYTES: usize = 1024 * 1024;
const HOST_CALLS: usize = 1024;
const HOST_BYTES: usize = 8 * 1024 * 1024;
const SYSTEM_CALLS: usize = 64;
const SYSTEM_BYTES: usize = 2 * 1024 * 1024;

pub(crate) struct Call {
    pub(crate) scene: u64,
    pub(crate) system: bool,
    pub(crate) frame: Box<[u8]>,
    pub(crate) channels: Range<u64>,
    pub(crate) deadline: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ready {
    Send,
    Cancel,
    Refuse,
}

#[derive(Default)]
struct Queues {
    lanes: VecDeque<Lane>,
    count: usize,
    bytes: usize,
}

struct Lane {
    scene: u64,
    waiting: VecDeque<Call>,
    bytes: usize,
}

impl Queues {
    fn push(&mut self, call: Call, host_calls: usize, host_bytes: usize) -> Result<(), Call> {
        let bytes = call.frame.len();
        if self.count >= host_calls || bytes > SCENE_BYTES || bytes > host_bytes - self.bytes {
            return Err(call);
        }
        let lane = self.lanes.iter().position(|lane| lane.scene == call.scene);
        let lane = match lane {
            Some(index) => &mut self.lanes[index],
            None => {
                self.lanes.push_back(Lane {
                    scene: call.scene,
                    waiting: VecDeque::new(),
                    bytes: 0,
                });
                self.lanes.back_mut().unwrap()
            }
        };
        if lane.waiting.len() >= SCENE_CALLS || bytes > SCENE_BYTES - lane.bytes {
            return Err(call);
        }
        lane.bytes += bytes;
        lane.waiting.push_back(call);
        self.count += 1;
        self.bytes += bytes;
        Ok(())
    }

    fn next(&mut self, ready: &mut impl FnMut(&Call) -> Option<Ready>) -> Option<(Call, Ready)> {
        for _ in 0..self.lanes.len() {
            let mut lane = self.lanes.pop_front().unwrap();
            if let Some(action) = ready(lane.waiting.front().unwrap()) {
                let call = lane.waiting.pop_front().unwrap();
                let bytes = call.frame.len();
                self.count -= 1;
                self.bytes -= bytes;
                lane.bytes -= bytes;
                if !lane.waiting.is_empty() {
                    self.lanes.push_back(lane);
                }
                return Some((call, action));
            }
            self.lanes.push_back(lane);
        }
        None
    }

    fn cancel_channel(&mut self, id: u64) -> Option<Call> {
        let (lane_index, call_index) =
            self.lanes.iter().enumerate().find_map(|(index, lane)| {
                lane.waiting
                    .iter()
                    .position(|call| call.channels.contains(&id))
                    .map(|call_index| (index, call_index))
            })?;
        let lane = &mut self.lanes[lane_index];
        let call = lane.waiting.remove(call_index).unwrap();
        let bytes = call.frame.len();
        lane.bytes -= bytes;
        self.bytes -= bytes;
        self.count -= 1;
        if lane.waiting.is_empty() {
            self.lanes.remove(lane_index);
        }
        Some(call)
    }
}

#[derive(Default)]
pub(crate) struct Deferred {
    normal: Queues,
    system: Queues,
}

impl Deferred {
    pub(crate) fn contains(&self, scene: u64) -> bool {
        self.system
            .lanes
            .iter()
            .chain(&self.normal.lanes)
            .any(|lane| lane.scene == scene)
    }

    pub(crate) fn has_waiters(&self, system: bool) -> bool {
        if system {
            self.system.count > 0
        } else {
            self.normal.count > 0
        }
    }

    pub(crate) fn push(&mut self, call: Call) -> Result<(), Call> {
        if call.system {
            self.system.push(call, SYSTEM_CALLS, SYSTEM_BYTES)
        } else {
            self.normal.push(call, HOST_CALLS, HOST_BYTES)
        }
    }

    pub(crate) fn next(
        &mut self,
        mut ready: impl FnMut(&Call) -> Option<Ready>,
    ) -> Option<(Call, Ready)> {
        self.system
            .next(&mut ready)
            .or_else(|| self.normal.next(&mut ready))
    }

    pub(crate) fn cancel_channel(&mut self, id: u64) -> Option<Call> {
        self.system
            .cancel_channel(id)
            .or_else(|| self.normal.cancel_channel(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(scene: u64, sequence: u64, system: bool, size: usize) -> Call {
        Call {
            scene,
            system,
            frame: vec![0; size].into_boxed_slice(),
            channels: sequence..sequence + 1,
            deadline: Instant::now(),
        }
    }

    #[test]
    fn takes_turns_across_scenes_and_keeps_fifo_within_each_scene() {
        let mut pending = Deferred::default();
        assert!(pending.push(call(1, 1, false, 10)).is_ok());
        assert!(pending.push(call(1, 2, false, 10)).is_ok());
        assert!(pending.push(call(2, 3, false, 10)).is_ok());
        let actual: Vec<_> = std::iter::from_fn(|| pending.next(|_| Some(Ready::Send)))
            .map(|(call, _)| call.channels.start)
            .collect();
        assert_eq!(actual, [1, 3, 2]);
        assert!(!pending.contains(1));
    }

    #[test]
    fn serves_system_first_and_looks_past_other_blocked_scenes() {
        let mut pending = Deferred::default();
        assert!(pending.push(call(1, 1, false, 10)).is_ok());
        assert!(pending.push(call(2, 2, false, 10)).is_ok());
        assert!(pending.push(call(3, 3, true, 10)).is_ok());
        let (system, selected) = pending.next(|_| Some(Ready::Send)).unwrap();
        assert_eq!(system.scene, 3);
        assert_eq!(selected, Ready::Send);
        let (next, selected) = pending
            .next(|call| {
                (call.scene != 1 && call.deadline <= Instant::now()).then_some(Ready::Refuse)
            })
            .unwrap();
        assert_eq!(next.scene, 2);
        assert_eq!(selected, Ready::Refuse);
        assert!(pending.contains(1));
    }

    #[test]
    fn bounds_bytes_per_scene_and_host_without_charging_system_capacity() {
        let mut pending = Deferred::default();
        assert!(pending.push(call(1, 1, false, SCENE_BYTES)).is_ok());
        assert!(pending.push(call(1, 2, false, 1)).is_err());
        for scene in 2..=8 {
            assert!(pending.push(call(scene, scene, false, SCENE_BYTES)).is_ok());
        }
        assert!(pending.push(call(9, 9, false, 1)).is_err());
        assert!(pending.push(call(10, 10, true, 1)).is_ok());
        assert!(pending.has_waiters(true));
        assert!(pending.has_waiters(false));
        assert_eq!(pending.next(|_| Some(Ready::Send)).unwrap().0.scene, 10);
        assert_eq!(pending.next(|_| Some(Ready::Send)).unwrap().0.scene, 1);
        assert!(pending.push(call(9, 9, false, 1)).is_ok());
    }

    #[test]
    fn bounds_call_count_even_for_small_requests() {
        let mut pending = Deferred::default();
        for scene in 0..HOST_CALLS / SCENE_CALLS {
            for sequence in 0..SCENE_CALLS {
                assert!(pending
                    .push(call(scene as u64, sequence as u64, false, 1))
                    .is_ok());
            }
            assert!(pending.push(call(scene as u64, 33, false, 1)).is_err());
        }
        assert!(pending.push(call(200, 34, false, 1)).is_err());
        assert!(pending.push(call(300, 35, true, 1)).is_ok());
    }

    #[test]
    fn notification_waits_behind_a_deferred_rpc_and_is_released_after_its_cancel() {
        let mut pending = Deferred::default();
        let mut notification = call(1, 2, false, 1);
        notification.channels = 2..2;
        assert!(pending.push(call(1, 1, false, 1)).is_ok());
        assert!(pending.push(notification).is_ok());

        assert!(pending
            .next(|call| call.channels.is_empty().then_some(Ready::Send))
            .is_none());
        let (_, action) = pending.next(|_| Some(Ready::Cancel)).unwrap();
        assert_eq!(action, Ready::Cancel);
        let (notification, action) = pending
            .next(|call| call.channels.is_empty().then_some(Ready::Send))
            .unwrap();
        assert_eq!(notification.channels.start, 2);
        assert_eq!(action, Ready::Send);
    }

    #[test]
    fn cancel_removes_a_call_behind_a_blocked_head() {
        let mut pending = Deferred::default();
        assert!(pending.push(call(1, 1, false, 1)).is_ok());
        assert!(pending.push(call(1, 2, false, SCENE_BYTES - 1)).is_ok());
        assert!(pending.push(call(1, 3, false, 1)).is_err());
        assert_eq!(pending.cancel_channel(2).unwrap().channels, 2..3);
        assert!(pending.push(call(1, 3, false, 1)).is_ok());
        assert_eq!(
            pending.next(|_| Some(Ready::Send)).unwrap().0.channels,
            1..2
        );
        assert_eq!(
            pending.next(|_| Some(Ready::Send)).unwrap().0.channels,
            3..4
        );
    }
}
