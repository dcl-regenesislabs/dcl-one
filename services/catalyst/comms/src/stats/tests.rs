//! Source-derived fixtures: decentraland/archipelago-workers at
//! 64dc515987175c679e4009fe557ea60fdf50bc6c (Stats handlers and locked HTTP middleware).
//! These assertions do not substitute for deployed-host differential captures.
use super::*;
use crate::gatekeeper::bus::InProcessBus;
use crate::protocol::bus::statistics::{Peer, SNAPSHOTS_SUBJECT, frames};

#[test]
fn indexed_changes_preserve_order_and_rebuild_after_removal_and_recovery() {
    use crate::protocol::bus::statistics::Frames;
    let bus = InProcessBus::new();
    let reader = Arc::new(Reader::default());
    let _subscription = reader.subscribe(&bus);
    let producer = uuid::Uuid::new_v4();
    let peer = |address: &str, time| Peer {
        address: address.into(),
        position: [0.; 3],
        time,
    };
    let send = |sequence, update| {
        for frame in Frames::new(&update, producer, sequence, 1024).unwrap() {
            bus.inject(SNAPSHOTS_SUBJECT, &frame);
        }
    };
    send(
        1,
        Update::Snapshot {
            revision: 0,
            state: Snapshot {
                peers: vec![peer("A", 1), peer("b", 2), peer("c", 3)],
                ..Default::default()
            },
        },
    );
    let retained = reader.snapshot();
    for (revision, change) in [
        (1, Change::Peer(peer("b", 4))),
        (2, Change::Remove("A".into())),
        (3, Change::Peer(peer("c", 5))),
        (4, Change::Remove("b".into())),
        (5, Change::Peer(peer("A", 6))),
    ] {
        send(revision + 1, Update::Change { revision, change });
    }
    assert_eq!(reader.snapshot().peers, vec![peer("c", 5), peer("A", 6)]);
    assert_eq!(
        retained.peers,
        vec![peer("A", 1), peer("b", 2), peer("c", 3)]
    );
    send(
        7,
        Update::Snapshot {
            revision: 5,
            state: Snapshot {
                peers: vec![peer("Z", 7), peer("c", 8)],
                ..Default::default()
            },
        },
    );
    send(
        8,
        Update::Change {
            revision: 6,
            change: Change::Peer(peer("c", 9)),
        },
    );
    assert_eq!(reader.snapshot().peers, vec![peer("Z", 7), peer("c", 9)]);
    send(
        9,
        Update::Snapshot {
            revision: 6,
            state: Snapshot {
                peers: vec![peer("c", 10), peer("c", 11), peer("A", 12)],
                ..Default::default()
            },
        },
    );
    send(
        10,
        Update::Change {
            revision: 7,
            change: Change::Peer(peer("c", 13)),
        },
    );
    assert_eq!(
        reader.snapshot().peers,
        vec![peer("c", 13), peer("c", 11), peer("A", 12)]
    );
    send(
        11,
        Update::Change {
            revision: 8,
            change: Change::Remove("c".into()),
        },
    );
    send(
        12,
        Update::Change {
            revision: 9,
            change: Change::Peer(peer("A", 14)),
        },
    );
    assert_eq!(reader.snapshot().peers, vec![peer("A", 14)]);
    send(
        13,
        Update::Snapshot {
            revision: 9,
            state: Snapshot {
                peers: vec![
                    peer("x", 15),
                    peer("d", 16),
                    peer("x", 17),
                    peer("b", 18),
                    peer("d", 19),
                    peer("z", 20),
                ],
                ..Default::default()
            },
        },
    );
    for (revision, change) in [
        (10, Change::Remove("x".into())),
        (11, Change::Peer(peer("d", 21))),
        (12, Change::Peer(peer("b", 22))),
        (13, Change::Remove("missing".into())),
        (14, Change::Peer(peer("d", 23))),
        (15, Change::Remove("z".into())),
        (16, Change::Peer(peer("new", 24))),
    ] {
        send(revision + 4, Update::Change { revision, change });
    }
    assert_eq!(
        reader.snapshot().peers,
        vec![peer("d", 23), peer("b", 22), peer("d", 19), peer("new", 24)]
    );
}

#[test]
fn every_contiguous_change_is_visible_at_callback_completion_and_gaps_require_recovery() {
    use crate::protocol::bus::statistics::{Change, Frames, Update};
    let bus = InProcessBus::new();
    let reader = Arc::new(Reader::default());
    let _subscription = reader.subscribe(&bus);
    let epoch = uuid::Uuid::new_v4();
    let send = |sequence, update| {
        for frame in Frames::new(&update, epoch, sequence, 100).unwrap() {
            bus.inject(SNAPSHOTS_SUBJECT, &frame);
        }
    };
    send(
        1,
        Update::Snapshot {
            revision: 0,
            state: Snapshot::default(),
        },
    );
    let peer = Peer {
        address: "AbC".into(),
        position: [-0., f64::INFINITY, 16.],
        time: -123,
    };
    send(
        2,
        Update::Change {
            revision: 1,
            change: Change::Peer(peer.clone()),
        },
    );
    let held = reader.snapshot();
    assert_eq!(held.peers[0], peer);
    send(
        3,
        Update::Change {
            revision: 2,
            change: Change::Remove("AbC".into()),
        },
    );
    assert!(reader.snapshot().peers.is_empty());
    assert_eq!(
        held.peers.len(),
        1,
        "retained readers keep one coherent version"
    );
    send(
        4,
        Update::Change {
            revision: 3,
            change: Change::Peer(peer.clone()),
        },
    );
    send(
        6,
        Update::Change {
            revision: 5,
            change: Change::Remove("AbC".into()),
        },
    );
    assert_eq!(
        reader.snapshot().peers.len(),
        1,
        "gap retains complete state"
    );
    send(
        7,
        Update::Change {
            revision: 4,
            change: Change::Remove("AbC".into()),
        },
    );
    assert_eq!(
        reader.snapshot().peers.len(),
        1,
        "late update cannot repair an unknown gap"
    );
    send(
        8,
        Update::Snapshot {
            revision: 5,
            state: Snapshot::default(),
        },
    );
    assert!(reader.snapshot().peers.is_empty());
    send(
        9,
        Update::Change {
            revision: 6,
            change: Change::Peer(peer),
        },
    );
    assert_eq!(reader.snapshot().peers.len(), 1);
}

#[test]
fn reader_exposes_only_complete_views_and_retains_them_across_outage() {
    let bus = InProcessBus::new();
    let reader = Arc::new(Reader::default());
    assert!(reader.snapshot().peers.is_empty());
    let _sub = reader.subscribe(&bus);
    let snapshot = Snapshot {
        peers: vec![Peer {
            address: "AbC".into(),
            position: [-0.1, 2., 32.],
            time: 123,
        }],
        ..Default::default()
    };
    let epoch = uuid::Uuid::new_v4();
    let packets = frames(&snapshot, epoch, 1, 70).unwrap();
    for packet in &packets[..packets.len() - 1] {
        bus.inject(SNAPSHOTS_SUBJECT, packet);
    }
    assert!(reader.snapshot().peers.is_empty());
    bus.inject(SNAPSHOTS_SUBJECT, packets.last().unwrap());
    assert_eq!(*reader.snapshot(), snapshot);
    bus.set_connected(false);
    assert_eq!(*reader.snapshot(), snapshot);
    bus.set_connected(true);
    for packet in frames(&Snapshot::default(), epoch, 2, 70).unwrap() {
        bus.inject(SNAPSHOTS_SUBJECT, &packet);
    }
    assert!(reader.snapshot().peers.is_empty());
    drop(_sub);
    for packet in frames(&snapshot, epoch, 3, 70).unwrap() {
        bus.inject(SNAPSHOTS_SUBJECT, &packet);
    }
    assert!(reader.snapshot().peers.is_empty());
}

#[path = "render_tests.rs"]
mod render_tests;

#[path = "content_tests.rs"]
mod content_tests;

#[path = "http_tests.rs"]
mod http_tests;
#[test]
fn reader_retains_last_valid_view_on_corrupt_topology_and_interrupted_replacement() {
    let bus = InProcessBus::new();
    let reader = Arc::new(Reader::default());
    let _sub = reader.subscribe(&bus);
    let epoch = uuid::Uuid::new_v4();
    let first = Snapshot {
        peers: vec![Peer {
            address: "retained".into(),
            position: [16777217., 0., -68719476737.],
            time: 7,
        }],
        ..Default::default()
    };
    for bytes in frames(&first, epoch, 1, 100).unwrap() {
        bus.inject(SNAPSHOTS_SUBJECT, &bytes);
    }
    let corrupt = Snapshot {
        islands: vec![255],
        ..Default::default()
    };
    for bytes in frames(&corrupt, epoch, 2, 100).unwrap() {
        bus.inject(SNAPSHOTS_SUBJECT, &bytes);
    }
    assert_eq!(*reader.snapshot(), first);
    let replacement = frames(&Snapshot::default(), epoch, 3, 50).unwrap();
    bus.inject(SNAPSHOTS_SUBJECT, &replacement[0]);
    assert_eq!(*reader.snapshot(), first);
    assert!(render::peers(&reader.snapshot(), &[]).contains(r#""parcel":[1048576,-4294967297]"#));
    for bytes in frames(&Snapshot::default(), epoch, 4, 100).unwrap() {
        bus.inject(SNAPSHOTS_SUBJECT, &bytes);
    }
    assert!(reader.snapshot().peers.is_empty());
}

mod members {
    use super::*;
    use crate::protocol::bus::statistics::{Frames, Member};

    fn wallet(i: usize) -> String {
        format!("0x{i:040x}")
    }
    fn member(i: usize, parcel: (i32, i32), updated_ms: i64) -> Member {
        Member {
            wallet: wallet(i).into(),
            realm: Some("main".into()),
            position: [
                f64::from(parcel.0) * 16.0 + 1.5,
                0.5,
                f64::from(parcel.1) * 16.0 + 2.5,
            ],
            parcel: Some(parcel),
            updated_ms,
        }
    }
    fn change(revision: u64, taken_at_ms: i64, upserts: Vec<Member>, removes: &[usize]) -> Update {
        Update::Change {
            revision,
            change: Change::Members {
                taken_at_ms,
                upserts,
                removes: removes.iter().map(|&i| wallet(i)).collect(),
            },
        }
    }
    fn sorted(snapshot: &Snapshot) -> Vec<Member> {
        let mut members = snapshot.members.clone();
        members.sort_by(|a, b| a.wallet.cmp(&b.wallet));
        members
    }
    struct Stream {
        bus: InProcessBus,
        reader: Arc<Reader>,
        _subscription: NatsSubscription,
        producer: uuid::Uuid,
        sequence: u64,
    }
    impl Stream {
        fn new() -> Self {
            let bus = InProcessBus::new();
            let reader = Arc::new(Reader::default());
            let subscription = reader.subscribe(&bus);
            Self {
                bus,
                reader,
                _subscription: subscription,
                producer: uuid::Uuid::new_v4(),
                sequence: 0,
            }
        }
        fn send(&mut self, update: &Update) {
            self.sequence += 1;
            for frame in Frames::new(update, self.producer, self.sequence, 1024).unwrap() {
                self.bus.inject(SNAPSHOTS_SUBJECT, &frame);
            }
        }
    }

    #[test]
    fn changes_apply_in_order_by_wallet_and_leave_retained_snapshots_alone() {
        let mut stream = Stream::new();
        stream.send(&Update::Snapshot {
            revision: 0,
            state: Snapshot {
                members: (0..4_i32)
                    .map(|i| member(usize::try_from(i).unwrap(), (i, 0), 10))
                    .collect(),
                taken_at_ms: 100,
                ..Default::default()
            },
        });
        let retained = stream.reader.snapshot();
        assert_eq!(retained.members.len(), 4);
        // Move 1 to a new parcel, join 9, leave 0: upserts by wallet, removes by wallet.
        stream.send(&change(
            1,
            200,
            vec![member(1, (5, 5), 20), member(9, (9, 0), 20)],
            &[0],
        ));
        // A removal of a wallet that is not there changes nothing; 0 can join again.
        stream.send(&change(2, 300, vec![member(0, (7, 7), 30)], &[2, 77]));
        let now = stream.reader.snapshot();
        assert_eq!(
            sorted(&now),
            vec![
                member(0, (7, 7), 30),
                member(1, (5, 5), 20),
                member(3, (3, 0), 10),
                member(9, (9, 0), 20),
            ]
        );
        assert_eq!(now.taken_at_ms, 300);
        assert_eq!(
            retained.members.len(),
            4,
            "readers holding a snapshot keep it"
        );
        assert_eq!(retained.taken_at_ms, 100);
        // The wallet index survives removals from the middle and the end.
        stream.send(&change(3, 400, vec![member(3, (4, 4), 40)], &[0, 9]));
        assert_eq!(
            sorted(&stream.reader.snapshot()),
            vec![member(1, (5, 5), 20), member(3, (4, 4), 40)]
        );
        // A new checkpoint replaces the table and its index.
        stream.send(&Update::Snapshot {
            revision: 3,
            state: Snapshot {
                members: vec![member(5, (1, 1), 50)],
                taken_at_ms: 500,
                ..Default::default()
            },
        });
        stream.send(&change(
            4,
            600,
            vec![member(5, (2, 2), 60), member(1, (1, 1), 60)],
            &[],
        ));
        assert_eq!(
            sorted(&stream.reader.snapshot()),
            vec![member(1, (1, 1), 60), member(5, (2, 2), 60)]
        );
    }

    #[test]
    fn a_gap_ignores_member_changes_until_the_next_snapshot() {
        let mut stream = Stream::new();
        stream.send(&Update::Snapshot {
            revision: 0,
            state: Snapshot {
                members: vec![member(1, (1, 1), 10)],
                taken_at_ms: 100,
                ..Default::default()
            },
        });
        stream.send(&change(1, 200, vec![member(2, (2, 2), 20)], &[]));
        // Revision 2 is lost; 3 opens a gap and neither it nor 4 is applied.
        stream.send(&change(3, 400, vec![member(3, (3, 3), 40)], &[1]));
        stream.send(&change(4, 500, vec![member(4, (4, 4), 50)], &[]));
        let stale = stream.reader.snapshot();
        assert_eq!(
            sorted(&stale),
            vec![member(1, (1, 1), 10), member(2, (2, 2), 20)]
        );
        assert_eq!(stale.taken_at_ms, 200);
        // A change that is contiguous with the last applied one is still refused after a gap.
        stream.send(&change(2, 250, vec![member(6, (6, 6), 25)], &[]));
        assert_eq!(stream.reader.snapshot().members.len(), 2);
        stream.send(&Update::Snapshot {
            revision: 5,
            state: Snapshot {
                members: vec![member(7, (7, 7), 70)],
                taken_at_ms: 700,
                ..Default::default()
            },
        });
        stream.send(&change(6, 800, vec![member(8, (8, 8), 80)], &[7]));
        let recovered = stream.reader.snapshot();
        assert_eq!(sorted(&recovered), vec![member(8, (8, 8), 80)]);
        assert_eq!(recovered.taken_at_ms, 800);
    }

    #[test]
    fn a_bad_member_is_dropped_and_the_good_ones_still_apply() {
        let mut stream = Stream::new();
        let mut bad = member(9, (9, 9), 90);
        bad.wallet = format!("0x{}", "AB".repeat(20)).into();
        // A checkpoint carrying one bad member keeps the rest of its table.
        stream.send(&Update::Snapshot {
            revision: 0,
            state: Snapshot {
                members: vec![member(1, (1, 1), 10), bad.clone(), member(2, (2, 2), 20)],
                taken_at_ms: 10,
                ..Default::default()
            },
        });
        assert_eq!(
            sorted(&stream.reader.snapshot()),
            vec![member(1, (1, 1), 10), member(2, (2, 2), 20)]
        );
        // The next revision is accepted, not treated as a gap, and its good records apply.
        stream.send(&change(1, 100, vec![bad, member(3, (3, 3), 30)], &[2]));
        let view = stream.reader.snapshot();
        assert_eq!(
            sorted(&view),
            vec![member(1, (1, 1), 10), member(3, (3, 3), 30)]
        );
        assert_eq!(view.taken_at_ms, 100);
        stream.send(&change(2, 200, vec![member(4, (4, 4), 40)], &[]));
        assert_eq!(stream.reader.snapshot().members.len(), 3);
    }

    #[test]
    fn a_dropped_upsert_keeps_the_old_record_and_repeated_wallets_keep_the_first() {
        let mut stream = Stream::new();
        let old = member(1, (1, 1), 10);
        stream.send(&Update::Snapshot {
            revision: 0,
            state: Snapshot {
                members: vec![old.clone()],
                ..Default::default()
            },
        });
        // An upsert for a known wallet that is malformed is dropped: the old record stays.
        let mut moved = member(1, (5, 5), 50);
        moved.position[0] = f64::NAN;
        stream.send(&change(1, 100, vec![moved], &[]));
        assert_eq!(sorted(&stream.reader.snapshot()), vec![old.clone()]);
        // Repeated wallets in one change keep the first record.
        stream.send(&change(
            2,
            200,
            vec![member(1, (6, 6), 60), member(1, (7, 7), 70)],
            &[],
        ));
        assert_eq!(
            sorted(&stream.reader.snapshot()),
            vec![member(1, (6, 6), 60)]
        );
        // The same holds inside a checkpoint.
        stream.send(&Update::Snapshot {
            revision: 3,
            state: Snapshot {
                members: vec![member(2, (1, 1), 10), member(2, (2, 2), 20)],
                ..Default::default()
            },
        });
        assert_eq!(
            sorted(&stream.reader.snapshot()),
            vec![member(2, (1, 1), 10)]
        );
    }

    #[test]
    fn an_update_with_every_record_dropped_still_applies_its_other_parts() {
        let mut stream = Stream::new();
        stream.send(&Update::Snapshot {
            revision: 0,
            state: Snapshot {
                members: vec![member(1, (1, 1), 10)],
                taken_at_ms: 10,
                ..Default::default()
            },
        });
        let mut bad = member(2, (2, 2), 20);
        bad.realm = Some("".into());
        // Nothing valid is left, yet the change is accepted: the table is unchanged, the
        // timestamp advances and the next revision is not a gap.
        stream.send(&change(1, 100, vec![bad.clone()], &[]));
        let view = stream.reader.snapshot();
        assert_eq!(sorted(&view), vec![member(1, (1, 1), 10)]);
        assert_eq!(view.taken_at_ms, 100);
        stream.send(&change(2, 200, vec![member(3, (3, 3), 30)], &[]));
        assert_eq!(stream.reader.snapshot().members.len(), 2);
        // A checkpoint whose members are all bad replaces the table with an empty one and
        // keeps its peers.
        stream.send(&Update::Snapshot {
            revision: 3,
            state: Snapshot {
                peers: vec![Peer {
                    address: "0xabc".into(),
                    position: [1.0, 2.0, 3.0],
                    time: 1,
                }],
                members: vec![bad],
                ..Default::default()
            },
        });
        let view = stream.reader.snapshot();
        assert!(view.members.is_empty());
        assert_eq!(view.peers.len(), 1);
    }

    #[test]
    fn a_held_snapshot_shares_member_strings_with_the_next_view() {
        let mut stream = Stream::new();
        stream.send(&Update::Snapshot {
            revision: 0,
            state: Snapshot {
                members: vec![member(1, (1, 1), 10), member(2, (2, 2), 20)],
                ..Default::default()
            },
        });
        let held = stream.reader.snapshot();
        stream.send(&change(1, 100, vec![member(3, (3, 3), 30)], &[]));
        let next = stream.reader.snapshot();
        assert_eq!(held.members.len(), 2);
        assert_eq!(next.members.len(), 3);
        let first = |view: &Snapshot| {
            view.members
                .iter()
                .find(|m| m.wallet == member(1, (1, 1), 10).wallet)
                .unwrap()
                .wallet
                .clone()
        };
        assert!(std::sync::Arc::ptr_eq(&first(&held), &first(&next)));
    }

    /// Deterministic spread of wallets and positions over the Pulse parcel grid.
    struct Crowd(u64);
    impl Crowd {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 11
        }
        fn between(&mut self, low: i32, high: i32) -> i32 {
            low + i32::try_from(self.next() % u64::try_from(high - low + 1).unwrap()).unwrap()
        }
        /// A value in `0..limit` thousandths.
        fn millis(&mut self, limit: u64) -> f64 {
            f64::from(u32::try_from(self.next() % limit).unwrap()) / 1000.0
        }
        fn member(&mut self) -> Member {
            let (x, y) = (self.between(-150, 163), self.between(-150, 158));
            let wallet = format!(
                "0x{:016x}{:016x}{:08x}",
                self.next() << 8,
                self.next() << 8,
                self.next() & 0xffff_ffff
            );
            Member {
                wallet: wallet[..42].into(),
                realm: Some("main".into()),
                position: [
                    f64::from(x) * 16.0 + self.millis(16_000),
                    self.millis(40_000),
                    f64::from(y) * 16.0 + self.millis(16_000),
                ],
                parcel: Some((x, y)),
                updated_ms: 1_700_000_000_000 + i64::try_from(self.next() % 5000).unwrap(),
            }
        }
    }

    /// Sends one update through the reader's own path and reports
    /// (payload bytes, frames, wire bytes, microseconds to decode, validate and apply).
    fn transfer(stream: &mut Stream, update: &Update) -> (usize, usize, usize, u128) {
        stream.sequence += 1;
        let frames: Vec<_> = Frames::new(update, stream.producer, stream.sequence, 64 * 1024)
            .unwrap()
            .collect();
        let wire: usize = frames.iter().map(Vec::len).sum();
        let started = std::time::Instant::now();
        for frame in &frames {
            stream.bus.inject(SNAPSHOTS_SUBJECT, frame);
        }
        let micros = started.elapsed().as_micros();
        (
            wire - frames.len() * crate::protocol::bus::statistics::HEADER_BYTES,
            frames.len(),
            wire,
            micros,
        )
    }

    /// Run with `cargo test -p catalyst-comms --lib measure_member_stream -- --ignored --nocapture`.
    #[test]
    #[ignore = "prints measurements; run on demand"]
    fn measure_member_stream_sizes_and_apply_time() {
        for count in [5000_usize, 8000] {
            let mut crowd = Crowd(7);
            let mut members: Vec<Member> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            while members.len() < count {
                let member = crowd.member();
                if seen.insert(member.wallet.clone()) {
                    members.push(member);
                }
            }
            let mut stream = Stream::new();
            let checkpoint = Update::Snapshot {
                revision: 0,
                state: Snapshot {
                    members: members.clone(),
                    taken_at_ms: 1_700_000_005_000,
                    ..Default::default()
                },
            };
            let (payload, frames, wire, micros) = transfer(&mut stream, &checkpoint);
            assert_eq!(stream.reader.snapshot().members.len(), count);
            println!(
                "members={count} checkpoint payload_bytes={payload} frames={frames} wire_bytes={wire} bytes_per_member={} decode_validate_apply_us={micros}",
                payload / count
            );
            for (revision, share) in [(1_u64, 5_usize), (2, 20)] {
                let crossing = count * share / 100;
                let upserts: Vec<Member> = members[..crossing]
                    .iter()
                    .map(|m| {
                        let (x, y) = m.parcel.unwrap();
                        let x = if x < 163 { x + 1 } else { x - 1 };
                        Member {
                            position: [f64::from(x) * 16.0 + 0.5, m.position[1], m.position[2]],
                            parcel: Some((x, y)),
                            updated_ms: m.updated_ms + 1000,
                            ..m.clone()
                        }
                    })
                    .collect();
                let update = Update::Change {
                    revision,
                    change: Change::Members {
                        taken_at_ms: 1_700_000_006_000,
                        upserts,
                        removes: vec![],
                    },
                };
                let (payload, frames, wire, micros) = transfer(&mut stream, &update);
                println!(
                    "members={count} change crossing={share}% upserts={crossing} payload_bytes={payload} frames={frames} wire_bytes={wire} decode_validate_apply_us={micros}"
                );
                assert_eq!(stream.reader.snapshot().members.len(), count);
            }
        }
    }
}
