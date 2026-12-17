use super::*;
use rptadv_echo_ipc::Binding;
use uuid::Uuid;

#[test]
fn call_bound_to_owning_account_network_media_and_deadline() {
    let key = Binding {
        port: Uuid::new_v4(),
        account: Uuid::new_v4(),
        version: Uuid::new_v4(),
        proxy_credential_version: None,
        label: 42,
    };
    let call = Call {
        key,
        generation: 42,
        endpoint: Uuid::new_v4(),
        inbound: false,
        remote: 123456,
        expires: 91,
    };
    let other = Uuid::new_v4();
    assert!(!distinct(call, call.endpoint, key, 0));
    assert!(!distinct(call, other, key, call.remote));
    assert!(distinct(
        call,
        other,
        Binding { label: 41, ..key },
        call.remote
    ));
    assert!(distinct(call, other, key, 111111));
    let mut peer = rptadv_peer_support::echolink::host::Identity {
        account_generation: 42,
        node_number: 123456,
        qso_generation: 23,
        capabilities: 6,
        local: "K1ABC-R".into(),
        callsign: "N0CALL".into(),
        source: None,
    };
    assert!(validate(call, true, &peer, 90).is_some());
    peer.node_number = 0;
    assert!(validate(Call { remote: 0, ..call }, true, &peer, 90).is_none());
    peer.node_number = call.remote;
    assert!(validate(call, false, &peer, 90).is_none());
    assert!(validate(call, true, &peer, 91).is_none());
    assert!(
        validate(
            Call {
                generation: 41,
                ..call
            },
            true,
            &peer,
            90
        )
        .is_none()
    );
    assert!(validate(Call { remote: 1, ..call }, true, &peer, 90).is_none());
    assert!(
        validate(
            Call {
                inbound: true,
                ..call
            },
            true,
            &peer,
            90
        )
        .is_none()
    );
    for mask in [0, 1, 2, 4, 8] {
        peer.capabilities = mask;
        assert!(validate(call, true, &peer, 90).is_none());
    }
}

#[test]
fn terminal_receipts_cannot_revive_a_stale_or_different_call() {
    let id = Attachment {
        endpoint: Uuid::new_v4(),
        sequence: 7,
    };
    let key = Binding {
        port: Uuid::new_v4(),
        account: Uuid::new_v4(),
        version: Uuid::new_v4(),
        proxy_credential_version: None,
        label: 89,
    };
    let now = 3_000_000_000;
    let receipt = Receipt {
        at: now,
        generation: 4,
        key,
        native: rptadv_peer_support::echolink::abi::PeerObservation {
            state: 3,
            first_cause: 2,
            ..Default::default()
        },
    };
    let mut calls = Calls::new();
    Receipt { at: 0, ..receipt }.remember(&mut calls.receipts, id, now);
    assert!(calls.receipts.is_empty());
    for sequence in 1..=ADMISSIONS as u64 + 1 {
        receipt.remember(&mut calls.receipts, Attachment { sequence, ..id }, now);
    }
    assert_eq!(calls.receipts.len(), ADMISSIONS);
    let record = |generation| rptadv_echo_ipc::Observation {
        generation,
        state: 1,
        registered: false,
        fresh: false,
        available: false,
        connected: Some(id),
        endpoint: None,
        text: None,
        native: None,
        finish: None,
    };
    assert!(receipt.project(id, record(3)).is_err());
    assert!(receipt.project(id, record(4)).unwrap().connected.is_none());
    calls.receipts.values_mut().for_each(|record| record.at = 0);
    calls.retire();
    assert!(calls.receipts.is_empty());
}
