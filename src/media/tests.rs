use super::*;
use std::os::fd::AsFd;
use uuid::Uuid;

fn rings() -> (pcm::Pump, pcm::Audio, pcm::Events, (pcm::Pump, pcm::Audio)) {
    let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
    let grant = pcm::PcmGrant {
        station: *Uuid::new_v4().as_bytes(),
        worker: *Uuid::new_v4().as_bytes(),
        endpoint: *Uuid::new_v4().as_bytes(),
        generation: 1,
        downlink: 0,
        uplink: 0,
        rate: 8000,
        expires: crate::monotonic_ns() + 3_000_000_000,
    };
    let sdk =
        unsafe { pcm::Sdk::load_verified(std::path::Path::new("librptadv_gateway_pcm.so.1")) }
            .unwrap();
    let offer = sdk.offer(a.as_fd(), &grant).unwrap();
    let (mut task, pcm) = sdk.accept_offer(b.as_fd(), &grant).unwrap();
    let station = offer.confirm().unwrap();
    let events = task.open_events().unwrap();
    (task, pcm, events, station)
}

#[test]
fn finite_turn_rejects_audio_and_gaps_until_disposition() {
    let (_worker, mut pcm, _events, _station) = rings();
    let samples = [0.5; pcm::MAX_FRAMES + 1];
    let mut end = 0;
    let mut sink = Ingress {
        now: 5,
        expires: 40,
        audio: &mut pcm,
        end: &mut end,
        blocked: true,
    };
    unsafe {
        let context = std::ptr::from_mut(&mut sink).cast();
        assert_eq!(audio(context, 7, samples.as_ptr(), samples.len(), 0), 0);
        assert_eq!(gap(context, 12, 45), 0);
    }
    assert_eq!(*sink.end, 0);
    sink.blocked = false;
    unsafe {
        let context = std::ptr::from_mut(&mut sink).cast();
        assert_eq!(
            audio(context, 7, samples.as_ptr(), samples.len(), 0),
            pcm::MAX_FRAMES
        );
        assert_eq!(audio(context, 967, samples.as_ptr(), 160, 1), 160);
        assert_eq!(gap(context, 1127, 33), 33);
    }
    assert_eq!(*sink.end, 1160);
}

#[test]
fn full_retries_preserve_timestamp_and_bytes_and_expiry_never_acknowledges() {
    let (worker, pcm, mut events, _station) = rings();
    let mut delivery = Delivery::default();
    let packet = || Packet {
        from: 80,
        expires: 40,
        timestamp: 12,
        data: [43; 264],
        len: 132,
    };
    delivery
        .prepare(|p| {
            assert_eq!(p, 0);
            Ok(Some(packet()))
        })
        .unwrap();
    delivery
        .submit(&pcm, &mut events, 15, |pkt| {
            assert_eq!((pkt.timestamp, pkt.data), (12, [43; 264]));
            Ok(false)
        })
        .unwrap();
    delivery
        .prepare(|_| panic!("encoded a retained packet twice"))
        .unwrap();
    delivery
        .submit(&pcm, &mut events, 16, |pkt| {
            assert_eq!((pkt.timestamp, pkt.data), (12, [43; 264]));
            Ok(true)
        })
        .unwrap();
    assert_eq!(delivery.expected, 720);
    delivery.prepare(|_| Ok(Some(packet()))).unwrap();
    delivery
        .submit(&pcm, &mut events, 40, |_| panic!("expired"))
        .unwrap();
    assert!(delivery.pending.is_none());
    delivery.prepare(|_| Ok(Some(packet()))).unwrap();
    drop(worker);
    delivery
        .submit(&pcm, &mut events, 22, |_| panic!("abandoned"))
        .unwrap();
    assert!(delivery.pending.is_none());
}

#[test]
fn expired_revoked_and_abandoned_owners_and_failed_event_publication_stop() {
    let (worker, pcm, mut events, _station) = rings();
    let state = State::default();
    assert!(assert_current(&state, &pcm, 1, 2).is_ok());
    assert!(assert_current(&state, &pcm, 2, 2).is_err());
    state.closed.store(true, Ordering::Release);
    assert!(assert_current(&state, &pcm, 1, 2).is_err());
    drop(worker);
    assert!(assert_current(&State::default(), &pcm, 1, 2).is_err());
    assert!(
        post(
            &mut events,
            1,
            pcm::Event {
                kind: pcm::EventKind::RemoteKey(true),
                token: 1,
                expires: 2
            }
        )
        .is_err()
    );
    let mut result = abi::ReadResult::default();
    assert!(!connected(&result).unwrap());
    result.state = 1;
    assert!(connected(&result).unwrap());
    result.state = 2;
    assert!(connected(&result).is_err());
}

#[test]
fn only_complete_encoder_records_are_eligible_for_provider_submission() {
    for case in 0..=6 {
        let mut record: rptadv_codec_client::EncodeResultRaw = unsafe { std::mem::zeroed() };
        record.struct_size = size_of_val(&record) as u32;
        record.source_frames = 640;
        record.consumed_frames = 640;
        record.packet_frames = 640;
        record.encoded_bytes = 132;
        match case {
            0 => record.struct_size = 0,
            1 => record.status = 2,
            2 => record.consumed_frames = 80,
            3 => record.packet_frames = 80,
            4 => record.source_frames = 641,
            5 => record.encoded_bytes = 0,
            _ => record.encoded_bytes = 265,
        }
        assert!(encoded(&record).is_err());
    }
}

#[test]
fn provider_chat_has_no_escaped_borrow_and_rejects_invalid_spans() {
    let payload = [b'b'; 4097];
    let span = |length| abi::ByteSpan {
        data: payload.as_ptr(),
        length,
    };
    let null = abi::ByteSpan {
        data: std::ptr::null(),
        length: 0,
    };
    let mut borrowed = BorrowedText {
        received: None,
        expires: 42,
    };
    for (sender, body) in [
        (null, span(1)),
        (span(1), null),
        (span(65), span(1)),
        (span(1), span(4097)),
        (span(0), span(1)),
    ] {
        unsafe { chat(std::ptr::from_mut(&mut borrowed).cast(), sender, body) };
        assert!(borrowed.received.is_none());
    }
    unsafe {
        chat(
            std::ptr::from_mut(&mut borrowed).cast(),
            span(64),
            span(4096),
        )
    };
    let owned = borrowed.received.unwrap();
    assert_eq!(owned.sender(), &payload[..64]);
    assert_eq!(owned.body(), &payload[..4096]);
}

#[test]
fn inactive_or_forged_chat_and_absent_or_failed_snapshots_are_isolated() {
    for (enabled, represented, connected) in [(false, 0, true), (true, 1, true), (true, 0, false)] {
        assert!(chat_authority(enabled, represented, connected).is_err());
    }
    assert!(chat_authority(true, 0, true).is_ok());
    let (mut writer, mut reader) = exchange::pair();
    let mut next = 10;
    snapshot(&mut writer, &mut next, 5, 1, || panic!("too early"));
    assert_eq!(next, 10);
    snapshot(&mut writer, &mut next, 10, 1, || Err(Error::Contract));
    assert!(reader.latest().is_none());
    assert!(next > 10);
    snapshot(&mut writer, &mut next, 11, 3, || {
        Ok(abi::PeerObservation {
            state: 3,
            first_cause: 4,
            ..Default::default()
        })
    });
    assert_eq!(reader.latest().unwrap().first_cause, 4);
}

#[test]
fn absent_native_snapshot_cannot_manufacture_a_terminal_reason() {
    let state = State::default();
    state.record(Err(Error::Contract));
    for (status, cause) in [(1, 2), (3, 0)] {
        state.record(Ok(abi::PeerObservation {
            state: status,
            first_cause: cause,
            ..Default::default()
        }));
    }
    assert!(state.terminal.get().is_none());
    for first_cause in [2, 4] {
        state.record(Ok(abi::PeerObservation {
            state: 3,
            first_cause,
            ..Default::default()
        }));
    }
    assert_eq!(state.terminal.get().unwrap().1.first_cause, 2);
}
