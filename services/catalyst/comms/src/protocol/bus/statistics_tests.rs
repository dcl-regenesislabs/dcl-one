use super::*;
#[test]
fn producer_churn_keeps_recent_fences_and_never_refuses_a_new_incarnation() {
    let mut assembler = Assembler::default();
    let mut now = std::time::Instant::now();
    let id = |n: usize| uuid::Uuid::from_u128(n as u128);
    for producer in 0..=MAX_PRODUCERS + 1 {
        let frame = frames(&Snapshot::default(), id(producer), 1, 1024).unwrap();
        assert!(assembler.receive_update(&frame[0], now).is_some());
        now += PRODUCER_QUIET;
    }
    assert_eq!(assembler.retired.len(), MAX_PRODUCERS);
    assert_eq!(assembler.retired_order.len(), MAX_PRODUCERS);
    assert!(
        !assembler.retired.contains(&id(0)),
        "the oldest fence is forgotten at capacity"
    );
    // Past the fence capacity, a new Pulse incarnation still replaces a quiet one.
    let extra = id(100_000);
    let frame = frames(&Snapshot::default(), extra, 1, 1024).unwrap();
    assert!(assembler.receive_update(&frame[0], now).is_some());
    assert_eq!(assembler.retired.len(), MAX_PRODUCERS);
    assert!(assembler.retired.contains(&id(MAX_PRODUCERS + 1)));
    assert!(!assembler.retired.contains(&id(1)));
    // Recently retired incarnations stay fenced, even after the active one goes quiet.
    now += PRODUCER_QUIET;
    for retired in [MAX_PRODUCERS + 1, MAX_PRODUCERS, 2] {
        let stale = frames(&Snapshot::default(), id(retired), 999, 1024).unwrap();
        assert!(assembler.receive_update(&stale[0], now).is_none());
    }
    let current = frames(&snapshot(1), extra, 2, 1024).unwrap();
    assert!(assembler.receive_update(&current[0], now).is_some());
    for producer in 100_001..100_101 {
        let partial = frames(&snapshot(10), id(producer), 1, 100).unwrap();
        assert!(assembler.receive_update(&partial[0], now).is_none());
        assert!(assembler.pending.iter().flatten().count() <= 2);
    }
    // An incarnation whose fence was forgotten can again replace a quiet producer.
    now += PRODUCER_QUIET;
    let returning = frames(&Snapshot::default(), id(0), 1, 1024).unwrap();
    assert!(assembler.receive_update(&returning[0], now).is_some());
}

#[test]
fn transfer_byte_limit_discards_the_whole_partial_population() {
    let mut assembler = Assembler::default();
    let mut frame = vec![b' '; MAX_FRAME_BYTES];
    frame[..4].copy_from_slice(MAGIC);
    frame[4..20].copy_from_slice(uuid::Uuid::nil().as_bytes());
    frame[20..28].copy_from_slice(&1_u64.to_le_bytes());
    let chunks = MAX_TRANSFER_BYTES.div_ceil(MAX_FRAME_BYTES - HEADER_BYTES) as u64 + 1;
    frame[36..44].copy_from_slice(&chunks.to_le_bytes());
    for index in 0..chunks {
        frame[28..36].copy_from_slice(&index.to_le_bytes());
        assert!(assembler.receive(&frame).is_none());
        assert!(
            assembler
                .pending
                .iter()
                .flatten()
                .all(|t| t.bytes.len() <= MAX_TRANSFER_BYTES)
        );
    }
    assert!(assembler.pending.iter().all(Option::is_none));
    let recovery = frames(&snapshot(1), uuid::Uuid::nil(), 2, 1024).unwrap();
    assert_eq!(assembler.receive(&recovery[0]), Some(snapshot(1)));
}
#[test]
fn incomplete_transfer_expires_without_more_frames_and_overlap_keeps_active_writer() {
    let a = uuid::Uuid::new_v4();
    let b = uuid::Uuid::new_v4();
    let now = std::time::Instant::now();
    let mut assembler = Assembler::default();
    let partial = frames(&snapshot(100), a, 1, 100).unwrap();
    assert!(assembler.receive_update(&partial[0], now).is_none());
    assert!(assembler.pending.iter().any(Option::is_some));
    assembler.expire(now + TRANSFER_TIMEOUT);
    assert!(assembler.pending.iter().all(Option::is_none));
    let empty_a = frames(&Snapshot::default(), a, 2, 1024).unwrap();
    assert!(
        assembler
            .receive_update(&empty_a[0], now + TRANSFER_TIMEOUT)
            .is_some()
    );
    let empty_b = frames(&Snapshot::default(), b, 1, 1024).unwrap();
    assert!(
        assembler
            .receive_update(&empty_b[0], now + TRANSFER_TIMEOUT)
            .is_none()
    );
    assert!(
        assembler
            .receive_update(&empty_b[0], now + TRANSFER_TIMEOUT + PRODUCER_QUIET)
            .is_some()
    );
    let stale = frames(&Snapshot::default(), a, 3, 1024).unwrap();
    assert!(
        assembler
            .receive_update(&stale[0], now + TRANSFER_TIMEOUT + PRODUCER_QUIET * 3)
            .is_none()
    );
    assert_eq!(assembler.retired.len(), 1);
}

#[test]
fn advertised_unbounded_chunks_are_refused_before_allocation() {
    let mut frame = frames(&Snapshot::default(), uuid::Uuid::new_v4(), 1, 1024)
        .unwrap()
        .remove(0);
    frame[36..44].copy_from_slice(&u64::MAX.to_le_bytes());
    let mut assembler = Assembler::default();
    assert!(assembler.receive(&frame).is_none());
    assert!(assembler.pending.iter().all(Option::is_none));
}
#[test]
fn invalid_candidate_cannot_retire_a_working_statistics_producer() {
    let producer = uuid::Uuid::new_v4();
    let mut assembler = Assembler::default();
    assert!(
        assembler
            .receive(&frames(&Snapshot::default(), producer, 1, 1024).unwrap()[0])
            .is_some()
    );
    for _ in 0..5000 {
        let mut invalid =
            frames(&Snapshot::default(), uuid::Uuid::new_v4(), 1, 1024).unwrap()[0].clone();
        invalid[HEADER_BYTES] = b'!';
        assert!(assembler.receive(&invalid).is_none());
    }
    assert!(
        assembler
            .receive(&frames(&Snapshot::default(), producer, 2, 1024).unwrap()[0])
            .is_some()
    );
}
fn snapshot(count: usize) -> Snapshot {
    Snapshot {
        peers: (0..count)
            .map(|i| Peer {
                address: format!("0x{i:040x}"),
                position: [-0.01, 1.25, 16.0],
                time: 1234,
            })
            .collect(),
        islands: vec![],
        discovery: vec![],
        ..Default::default()
    }
}
#[test]
fn statistics_observation_roundtrip_preserves_identity_and_float_bits() {
    let message = Observation {
        version: 2,
        incarnation: uuid::Uuid::new_v4(),
        generation: 123,
        producer: uuid::Uuid::nil(),
        sequence: 4,
        event: Event::Heartbeat {
            address: "0xAbCd".into(),
            position: [f64::INFINITY, -0.0, f64::NAN],
        },
    };
    let decoded = Observation::decode(&message.encode().unwrap()).unwrap();
    assert_eq!(decoded.producer, message.producer);
    assert_eq!(decoded.incarnation, message.incarnation);
    assert_eq!(decoded.generation, message.generation);
    let Event::Heartbeat { address, position } = decoded.event else {
        panic!()
    };
    assert_eq!(address, "0xAbCd");
    assert_eq!(
        position.map(f64::to_bits),
        [f64::INFINITY, -0.0, f64::NAN].map(f64::to_bits)
    );
    let mut bad = message;
    bad.version = 1;
    assert!(bad.encode().is_none());
    assert!(Observation::decode(&serde_json::to_vec(&bad).unwrap()).is_none());
    assert!(Observation::decode(&vec![0; MAX_FRAME_BYTES + 1]).is_none());
    let grant = ProducerGrant {
        incarnation: uuid::Uuid::new_v4(),
        producer: uuid::Uuid::new_v4(),
        generation: 1,
        challenge: uuid::Uuid::new_v4(),
    };
    for request in [
        ProducerRequest::Status,
        ProducerRequest::Begin {
            incarnation: grant.incarnation,
            producer: grant.producer,
        },
        ProducerRequest::Confirm(grant.clone()),
    ] {
        assert_eq!(
            ProducerRequest::decode(&request.encode().unwrap()),
            Some(request)
        );
    }
    for reply in [
        ProducerReply::Status {
            incarnation: grant.incarnation,
        },
        ProducerReply::Grant(grant.clone()),
        ProducerReply::Active(grant.clone()),
        ProducerReply::Rejected {
            incarnation: grant.incarnation,
        },
    ] {
        assert_eq!(ProducerReply::decode(&reply.encode().unwrap()), Some(reply));
    }
    assert!(ProducerRequest::decode(&vec![0; MAX_FRAME_BYTES + 1]).is_none());
    assert!(ProducerReply::decode(&vec![0; MAX_FRAME_BYTES + 1]).is_none());
    let frame = frames(&Snapshot::default(), grant.incarnation, 1, 1024).unwrap();
    assert_eq!(frame_producer(&frame[0]), Some(grant.incarnation));
    assert!(frame_producer(&[]).is_none());
}
#[test]
fn statistics_large_full_transfer_is_atomic_and_not_native_capacity_limited() {
    let expected = snapshot(30_000);
    let started = std::time::Instant::now();
    let frames = frames(&expected, uuid::Uuid::nil(), 1, 1024).unwrap();
    let encoded = started.elapsed();
    let bytes: usize = frames.iter().map(Vec::len).sum();
    assert!(frames.len() > 1000);
    let mut receiver = Assembler::default();
    for frame in &frames[..frames.len() - 1] {
        assert!(frame.len() <= 1024);
        assert!(receiver.receive(frame).is_none());
    }
    assert_eq!(receiver.receive(frames.last().unwrap()).unwrap(), expected);
    eprintln!(
        "statistics diagnostic: peers=30000 frame_limit=1024 frames={} wire_bytes={bytes} encode_us={} assemble_us={} max_incomplete_bytes={} max_slots=2; authority-loop impact not measured",
        frames.len(),
        encoded.as_micros(),
        started.elapsed().saturating_sub(encoded).as_micros(),
        MAX_TRANSFER_BYTES
    );
    for frame in &frames {
        assert!(receiver.receive(frame).is_none(), "duplicate transfer");
    }
}
#[test]
fn statistics_interruption_stale_frames_empty_state_and_new_epoch() {
    let epoch = uuid::Uuid::nil();
    let old = frames(&snapshot(20), epoch, 1, 256).unwrap();
    let new = frames(&Snapshot::default(), epoch, 2, 256).unwrap();
    let mut reader = Assembler::default();
    assert!(reader.receive(&old[0]).is_none());
    assert_eq!(reader.receive(&new[0]), Some(Snapshot::default()));
    for part in old {
        assert!(reader.receive(&part).is_none());
    }
    let restarted = frames(&snapshot(1), uuid::Uuid::from_u128(1), 1, 1024).unwrap();
    assert_eq!(
        reader
            .receive_update(&restarted[0], std::time::Instant::now() + PRODUCER_QUIET)
            .map(|(_, update)| update),
        Some(Update::Snapshot {
            revision: 1,
            state: snapshot(1)
        })
    );
    assert!(
        reader.receive(&new[0]).is_none(),
        "retired producer cannot replace current state"
    );
}
#[test]
fn statistics_missing_or_reordered_chunks_never_commit() {
    let parts = frames(&snapshot(30), uuid::Uuid::nil(), 1, 256).unwrap();
    let mut reader = Assembler::default();
    assert!(reader.receive(&parts[0]).is_none());
    for part in parts.iter().skip(2) {
        assert!(reader.receive(part).is_none());
    }
    let retry = frames(&snapshot(30), uuid::Uuid::nil(), 2, 256).unwrap();
    let mut result = None;
    for part in retry {
        result = reader.receive(&part);
    }
    assert_eq!(result, Some(snapshot(30)));
    assert!(frames(&snapshot(1), uuid::Uuid::nil(), 3, 1).is_none());
}

#[test]
fn statistics_snapshot_retains_nonfinite_and_signed_zero_bits() {
    let mut view = snapshot(1);
    view.peers[0].position = [f64::NAN, f64::NEG_INFINITY, -0.0];
    let parts = frames(&view, uuid::Uuid::nil(), 1, 1024).unwrap();
    let decoded = Assembler::default().receive(&parts[0]).unwrap();
    assert_eq!(
        decoded.peers[0].position.map(f64::to_bits),
        view.peers[0].position.map(f64::to_bits)
    );
}

fn wallet(i: u32) -> String {
    format!("0x{i:040x}")
}
fn member(i: u32) -> Member {
    Member {
        wallet: wallet(i).into(),
        realm: Some("main".into()),
        position: [-0.01 + f64::from(i), 1.25, 16.5],
        parcel: Some((i32::try_from(i).unwrap() - 150, 3)),
        updated_ms: 1_700_000_000_000 + i64::from(i),
    }
}
fn members(count: usize) -> Vec<Member> {
    (0..u32::try_from(count).unwrap()).map(member).collect()
}
fn with_members(count: usize) -> Snapshot {
    Snapshot {
        members: members(count),
        taken_at_ms: 1_700_000_000_500,
        ..Default::default()
    }
}
fn members_change(upserts: Vec<Member>, removes: Vec<String>) -> Update {
    Update::Change {
        revision: 2,
        change: Change::Members {
            taken_at_ms: 1_700_000_001_000,
            upserts,
            removes,
        },
    }
}
fn snapshot_update(state: Snapshot) -> Update {
    Update::Snapshot { revision: 1, state }
}
/// Send `first` then `second` as one producer; the second is what the reader would apply.
fn deliver(first: &Update, second: &Update) -> Option<Update> {
    let producer = uuid::Uuid::new_v4();
    let mut assembler = Assembler::default();
    let now = std::time::Instant::now();
    for frame in Frames::new(first, producer, 1, MAX_FRAME_BYTES).unwrap() {
        assembler.receive_update(&frame, now);
    }
    let mut out = None;
    for frame in Frames::new(second, producer, 2, MAX_FRAME_BYTES).unwrap() {
        out = assembler.receive_update(&frame, now);
    }
    out.map(|(_, update)| update)
}

#[test]
fn members_roundtrip_through_frames_and_assembler_with_exact_float_bits() {
    let mut state = with_members(3);
    state.members[0].position = [f64::MAX, -0.0, 1e-300];
    state.members[1].realm = None;
    state.members[1].parcel = None;
    let snapshot = snapshot_update(state.clone());
    let change = members_change(vec![member(7), member(1)], vec![wallet(2), wallet(0)]);
    let Some(Update::Snapshot { state: decoded, .. }) =
        deliver(&snapshot, &snapshot_update(state.clone()))
    else {
        panic!("snapshot refused")
    };
    assert_eq!(decoded, state);
    assert_eq!(
        decoded.members[0].position.map(f64::to_bits),
        state.members[0].position.map(f64::to_bits)
    );
    assert_eq!(deliver(&snapshot, &change), Some(change));
}

#[test]
fn a_5000_member_checkpoint_transfers_in_chunks() {
    let expected = with_members(5000);
    let update = snapshot_update(expected.clone());
    for limit in [1024, MAX_FRAME_BYTES] {
        let producer = uuid::Uuid::new_v4();
        let frames: Vec<_> = Frames::new(&update, producer, 1, limit).unwrap().collect();
        assert!(frames.len() > 1, "a 5,000-member checkpoint is chunked");
        assert!(frames.iter().all(|frame| frame.len() <= limit));
        let mut assembler = Assembler::default();
        let now = std::time::Instant::now();
        for frame in &frames[..frames.len() - 1] {
            assert!(assembler.receive_update(frame, now).is_none());
        }
        let (_, received) = assembler
            .receive_update(frames.last().unwrap(), now)
            .expect("complete checkpoint");
        assert_eq!(received, update);
    }
}

#[test]
fn a_snapshot_from_a_producer_without_members_decodes_with_an_empty_member_table() {
    let old = r#"{"Snapshot":{"revision":3,"state":{"peers":[],"islands":[],"discovery":[]}}}"#;
    let Update::Snapshot { revision, state } = serde_json::from_str(old).unwrap() else {
        panic!()
    };
    assert_eq!(revision, 3);
    assert!(state.members.is_empty());
    assert_eq!(state.taken_at_ms, 0);
    assert_eq!(state, Snapshot::default());
}

/// Sanitize a copy and return what is left of its members and how many were dropped.
fn sanitized(update: &Update) -> (Update, usize) {
    let mut copy = update.clone();
    let dropped = copy.sanitize();
    (copy, dropped)
}
fn kept_upserts(update: &Update) -> Vec<Member> {
    match update {
        Update::Change {
            change: Change::Members { upserts, .. },
            ..
        } => upserts.clone(),
        _ => panic!("not a member change"),
    }
}
fn kept_removes(update: &Update) -> Vec<String> {
    match update {
        Update::Change {
            change: Change::Members { removes, .. },
            ..
        } => removes.clone(),
        _ => panic!("not a member change"),
    }
}

#[test]
fn wallets_must_be_canonical_lower_case() {
    let good = member(1);
    assert!(good.valid());
    let bad = |wallet: &str| {
        let mut m = good.clone();
        m.wallet = wallet.into();
        m
    };
    for wallet in [
        "0x00000000000000000000000000000000000000AB",
        "0X00000000000000000000000000000000000000ab",
        "00000000000000000000000000000000000000ab",
        "0x00000000000000000000000000000000000000a",
        "0x00000000000000000000000000000000000000abc",
        "0x0000000000000000000000000000000000000zzz",
        "",
    ] {
        assert!(!bad(wallet).valid(), "{wallet}");
        let mut state = with_members(2);
        state.members.push(bad(wallet));
        let (Update::Snapshot { state: kept, .. }, dropped) = sanitized(&snapshot_update(state))
        else {
            panic!()
        };
        assert_eq!((kept.members, dropped), (members(2), 1), "{wallet}");
        let (change, dropped) = sanitized(&members_change(
            vec![member(5), bad(wallet)],
            vec![wallet.into(), self::wallet(6)],
        ));
        assert_eq!(dropped, 2, "{wallet}");
        assert_eq!(kept_upserts(&change), vec![member(5)]);
        assert_eq!(kept_removes(&change), vec![self::wallet(6)]);
    }
}

#[test]
fn duplicate_wallets_keep_the_first_and_an_upsert_overrides_its_removal() {
    let mut twice = members(2);
    twice[1].wallet = twice[0].wallet.clone();
    let (Update::Snapshot { state: kept, .. }, dropped) = sanitized(&snapshot_update(Snapshot {
        members: twice.clone(),
        ..Default::default()
    })) else {
        panic!()
    };
    assert_eq!((kept.members, dropped), (vec![twice[0].clone()], 1));
    let (change, dropped) = sanitized(&members_change(twice, vec![wallet(7), wallet(7)]));
    assert_eq!(dropped, 2);
    assert_eq!(kept_upserts(&change).len(), 1);
    assert_eq!(kept_removes(&change), vec![wallet(7)]);
    let (change, dropped) = sanitized(&members_change(vec![member(1)], vec![wallet(1), wallet(2)]));
    assert_eq!(dropped, 1);
    assert_eq!(kept_upserts(&change), vec![member(1)]);
    assert_eq!(kept_removes(&change), vec![wallet(2)]);
    assert_eq!(sanitized(&members_change(vec![], vec![])).1, 0);
}

#[test]
fn a_valid_duplicate_survives_a_malformed_first_copy_of_its_wallet() {
    let mut bad = member(1);
    bad.realm = Some("".into());
    let (change, dropped) = sanitized(&members_change(vec![bad, member(1)], vec![]));
    assert_eq!(dropped, 1);
    assert_eq!(kept_upserts(&change), vec![member(1)]);
}

#[test]
fn a_malformed_upsert_still_overrides_the_removal_of_its_wallet() {
    let mut bad = member(1);
    bad.realm = Some("".into());
    let (change, dropped) = sanitized(&members_change(vec![bad], vec![wallet(1), wallet(2)]));
    assert_eq!(
        dropped, 2,
        "the malformed upsert and the overridden removal"
    );
    assert!(kept_upserts(&change).is_empty());
    assert_eq!(
        kept_removes(&change),
        vec![wallet(2)],
        "the wallet keeps its last good record instead of being removed"
    );
}

#[test]
fn an_assemblers_drop_warning_is_rate_limited_by_its_own_state() {
    fn feed(assembler: &mut Assembler, producer: uuid::Uuid, sequence: u64, update: &Update) {
        let now = std::time::Instant::now();
        for frame in Frames::new(update, producer, sequence, MAX_FRAME_BYTES).unwrap() {
            assembler.receive_update(&frame, now);
        }
    }
    let mut bad = member(5);
    bad.realm = Some("".into());
    let producer = uuid::Uuid::new_v4();
    let mut assembler = Assembler::default();
    feed(
        &mut assembler,
        producer,
        1,
        &snapshot_update(Snapshot::default()),
    );
    assert!(assembler.last_drop_warning.is_none(), "nothing was dropped");
    let dropping = |other: u32| members_change(vec![bad.clone(), member(other)], vec![]);
    feed(&mut assembler, producer, 2, &dropping(6));
    let first = assembler.last_drop_warning;
    assert!(first.is_some(), "the first drop warns");
    feed(&mut assembler, producer, 3, &dropping(7));
    assert_eq!(
        assembler.last_drop_warning, first,
        "a second drop inside the interval stays quiet"
    );
}

#[test]
fn dropped_member_records_are_counted_and_the_warning_is_rate_limited() {
    let mut bad = member(5);
    bad.realm = Some("".into());
    let mut last_warning = None;
    let mut first_warning = None;
    let rendered = crate::pulse::metrics::render_recorded(|| {
        let out = deliver(
            &snapshot_update(Snapshot::default()),
            &members_change(vec![bad, member(6)], vec![]),
        );
        assert_eq!(kept_upserts(&out.unwrap()), vec![member(6)]);
        report_dropped(2, &mut last_warning);
        first_warning = last_warning;
        report_dropped(3, &mut last_warning);
    });
    assert!(first_warning.is_some());
    assert_eq!(
        last_warning, first_warning,
        "the second drop does not warn again"
    );
    assert!(
        rendered.contains("comms_statistics_member_records_dropped_total 6"),
        "{rendered}"
    );
}

#[test]
fn realms_must_be_non_empty_but_have_no_length_rule() {
    use crate::protocol::realm::DEFAULT_MAX_REALM_LENGTH;
    let with_realm = |realm: Option<&str>| Member {
        realm: realm.map(Into::into),
        ..member(1)
    };
    assert!(with_realm(None).valid());
    assert!(with_realm(Some("main")).valid());
    assert!(!with_realm(Some("")).valid());
    // The handshake limit is configurable and zero means unlimited, so the stream accepts
    // whatever the server can admit.
    assert!(with_realm(Some(&"r".repeat(DEFAULT_MAX_REALM_LENGTH + 1))).valid());
    assert!(with_realm(Some(&"r".repeat(5000))).valid());
}

#[test]
fn a_member_has_a_pinned_wire_form() {
    let member = Member {
        wallet: "0x00000000000000000000000000000000000000a1".into(),
        realm: Some("main".into()),
        position: [1.0, 2.0, 0.0],
        parcel: Some((3, -4)),
        updated_ms: 1_700_000_000_000,
    };
    let wire = r#"{"wallet":"0x00000000000000000000000000000000000000a1","realm":"main","position":[4607182418800017408,4611686018427387904,0],"parcel":[3,-4],"updated_ms":1700000000000}"#;
    assert_eq!(serde_json::to_string(&member).unwrap(), wire);
    assert_eq!(serde_json::from_str::<Member>(wire).unwrap(), member);
}

#[test]
fn positions_must_be_finite() {
    for axis in 0..3 {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut m = member(1);
            m.position[axis] = value;
            assert!(!m.valid());
            let (change, dropped) = sanitized(&members_change(vec![m, member(2)], vec![]));
            assert_eq!(dropped, 1);
            assert_eq!(kept_upserts(&change), vec![member(2)]);
        }
    }
}

#[test]
fn malformed_member_records_are_dropped_and_the_update_still_commits() {
    let producer = uuid::Uuid::new_v4();
    let mut assembler = Assembler::default();
    let now = std::time::Instant::now();
    let mut dirty = with_members(3);
    dirty.members[1].wallet = format!("0x{}", "AB".repeat(20)).into();
    let mut received = None;
    for frame in Frames::new(
        &snapshot_update(dirty.clone()),
        producer,
        1,
        MAX_FRAME_BYTES,
    )
    .unwrap()
    {
        received = assembler.receive_update(&frame, now);
    }
    let Some((_, Update::Snapshot { state, .. })) = received else {
        panic!("a checkpoint with one bad member was refused")
    };
    assert_eq!(state.members, vec![member(0), member(2)]);
    assert_eq!(state.taken_at_ms, dirty.taken_at_ms);
    let change = members_change(
        vec![
            member(5),
            Member {
                realm: Some("".into()),
                ..member(6)
            },
        ],
        vec![wallet(0)],
    );
    let mut received = None;
    for frame in Frames::new(&change, producer, 2, MAX_FRAME_BYTES).unwrap() {
        received = assembler.receive_update(&frame, now);
    }
    let Some((_, applied)) = received else {
        panic!("a change with one bad member was refused")
    };
    assert_eq!(kept_upserts(&applied), vec![member(5)]);
    assert_eq!(kept_removes(&applied), vec![wallet(0)]);
}

/// Pinned wire forms: a change here is a change to what every reader decodes.
#[test]
fn member_wire_forms_are_pinned() {
    let member = Member {
        wallet: "0x00000000000000000000000000000000000000a1".into(),
        realm: Some("genesis".into()),
        position: [1.5, 0.0, -2.25],
        parcel: Some((3, -4)),
        updated_ms: 1_700_000_000_000,
    };
    let placed_nowhere = Member {
        wallet: "0x00000000000000000000000000000000000000b2".into(),
        realm: None,
        position: [0.0; 3],
        parcel: None,
        updated_ms: 1_700_000_000_001,
    };
    assert_eq!(
        serde_json::to_string(&member).unwrap(),
        r#"{"wallet":"0x00000000000000000000000000000000000000a1","realm":"genesis","position":[4609434218613702656,0,13835621005235585024],"parcel":[3,-4],"updated_ms":1700000000000}"#
    );
    assert_eq!(
        serde_json::to_string(&placed_nowhere).unwrap(),
        r#"{"wallet":"0x00000000000000000000000000000000000000b2","realm":null,"position":[0,0,0],"parcel":null,"updated_ms":1700000000001}"#
    );
    let update = Update::Change {
        revision: 7,
        change: Change::Members {
            taken_at_ms: 1_700_000_000_002,
            upserts: vec![member],
            removes: vec!["0x00000000000000000000000000000000000000c3".into()],
        },
    };
    assert_eq!(
        serde_json::to_string(&update).unwrap(),
        r#"{"Change":{"revision":7,"change":{"Members":{"taken_at_ms":1700000000002,"upserts":[{"wallet":"0x00000000000000000000000000000000000000a1","realm":"genesis","position":[4609434218613702656,0,13835621005235585024],"parcel":[3,-4],"updated_ms":1700000000000}],"removes":["0x00000000000000000000000000000000000000c3"]}}}}"#
    );
    let decoded: Update = serde_json::from_str(&serde_json::to_string(&update).unwrap()).unwrap();
    assert_eq!(decoded, update);
}
