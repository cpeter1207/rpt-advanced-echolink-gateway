//! Convert released native diagnostic records to the exact station wire keys.
use rptadv_peer_support::echolink::abi::{AccountObservation, PeerObservation};
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

macro_rules! fields {
    ($record:expr; $($field:ident),+ $(,)?) => {{
        let record = $record;
        let mut values = serde_json::Map::new();
        $( values.insert(stringify!($field).into(), json!(record.$field)); )+
        Value::Object(values)
    }};
}

pub(super) fn account(record: AccountObservation) -> Value {
    let mut snapshot = fields!(record;
        struct_size,
        abi_version,
        state,
        transport,
        node_number,
        fresh,
        registered,
        available,
        generation,
        first_cause,
        cause_detail,
        directory_failures,
        directory_operations,
        registration_age_ms,
        snapshot_age_ms,
        retry_in_ms,
        admitted,
        pending,
        selected_node,
        selected_generation,
        receiving,
        suppressed_packets,
        control_overflows,
        routed_packets,
        dropped_packets,
        malformed_packets,
        ingress_full_packets,
        callsign,
    );
    snapshot["proxy"] = fields!(record.proxy;
        admitted,
        sent,
        expired,
        stalls,
        stall_ms,
        queued_bytes,
        head_age_ms,
    );
    snapshot
}

pub(super) fn peer(record: PeerObservation) -> Value {
    let mut snapshot = fields!(record;
        struct_size,
        abi_version,
        state,
        first_cause,
        cause_detail,
        codec,
        raw_receiving,
        selected,
        transport,
        last_valid_age_ms,
        heartbeat_due_ms,
        liveness_due_ms,
        retained_age_ms,
        stale_packets,
        malformed_packets,
        out_of_order_packets,
        codec_plc_samples,
        fallback_gap_samples,
        direct_datagrams,
        blocked_sends,
        proxy_admitted,
        text_admitted,
        text_rejected,
        ingress_full_packets,
        ingress_queued_packets,
        ingress_capacity_packets,
        ingress_retained_bytes,
    );
    snapshot["jitter"] = fields!(record.jitter;
        queued_packets,
        delay_samples,
        buffered_samples,
        duplicate_drops,
        late_drops,
        full_drops,
        missing_samples,
        insertion_samples,
        skipped_samples,
        limit_resets,
        overload_drops,
        overload_samples,
    );
    snapshot
}
