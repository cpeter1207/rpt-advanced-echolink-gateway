use super::*;
use rptadv_peer_support::echolink::abi::{JitterObservation, ProxyObservation};

#[test]
fn account_wire_preserves_record_and_nested_proxy_values() {
    let mut value = AccountObservation {
        struct_size: 256,
        abi_version: 1,
        retry_in_ms: u64::MAX,
        callsign: *b"K0ABC\0\0\0\0\0\0\0\0\0\0\0",
        proxy: ProxyObservation {
            queued_bytes: 89,
            ..Default::default()
        },
        ..Default::default()
    };
    value.cause_detail[0] = b'x';
    let wire = account(value);
    assert_eq!(wire.as_object().unwrap().len(), 29);
    assert_eq!(wire["proxy"].as_object().unwrap().len(), 7);
    assert_eq!(wire["abi_version"], 1);
    assert_eq!(wire["retry_in_ms"], u64::MAX);
    assert_eq!(wire["proxy"]["queued_bytes"], 89);
    assert_eq!(wire["callsign"][0], b'K');
    assert_eq!(wire["callsign"].as_array().unwrap().len(), 16);
    assert_eq!(wire["cause_detail"][0], b'x');
    assert_eq!(wire["cause_detail"].as_array().unwrap().len(), 32);
}

#[test]
fn peer_wire_preserves_full_nested_jitter_counters() {
    let value = PeerObservation {
        struct_size: 248,
        abi_version: 1,
        state: 3,
        heartbeat_due_ms: u64::MAX,
        ingress_retained_bytes: 136,
        jitter: JitterObservation {
            delay_samples: 160,
            overload_samples: u64::MAX,
            ..Default::default()
        },
        ..Default::default()
    };
    let wire = peer(value);
    assert_eq!(wire.as_object().unwrap().len(), 28);
    assert_eq!(wire["jitter"].as_object().unwrap().len(), 12);
    assert_eq!(wire["state"], 3);
    assert_eq!(wire["jitter"]["delay_samples"], 160);
    assert_eq!(wire["jitter"]["overload_samples"], u64::MAX);
    assert_eq!(wire["heartbeat_due_ms"], u64::MAX);
    assert_eq!(wire["ingress_retained_bytes"], 136);
}
