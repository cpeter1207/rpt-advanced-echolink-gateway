//! Borrow one complete resolved provider record without retaining parser state in a host.
use rptadv_echo_ipc::Direct;
use rptadv_peer_support::echolink::abi as echo;

fn bytes(value: &str) -> echo::ByteSpan {
    echo::ByteSpan {
        data: value.as_ptr(),
        length: value.len(),
    }
}
fn list(value: &[echo::ByteSpan]) -> echo::StringList {
    echo::StringList {
        items: value.as_ptr(),
        count: value.len(),
    }
}

/// Project an admitted network account into the provider's borrowed ABI.
pub(crate) fn visit_account<T>(
    local: &str,
    settings: &Direct,
    consume: impl FnOnce(&echo::TimedAccountConfig) -> T,
) -> T {
    let servers: Vec<_> = settings
        .directory_servers
        .iter()
        .map(|value| bytes(value))
        .collect();
    let allow: Vec<_> = settings.allow.iter().map(|value| bytes(value)).collect();
    let deny: Vec<_> = settings.deny.iter().map(|value| bytes(value)).collect();
    let bind = settings.bind_address.to_string();
    let (kind, host, port) = settings
        .proxy
        .as_ref()
        .map_or((0, "", 0), |p| (1, p.host.as_str(), p.port));
    let prefix = echo::AccountConfig {
        local_node: bytes(local),
        enabled: 1,
        node_number: settings.node_number,
        callsign: bytes(&settings.callsign),
        aprs_server: bytes(&settings.aprs_server),
        station: echo::StationMetadata {
            name: bytes(&settings.name),
            location: bytes(&settings.location),
            email: bytes(&settings.email),
            status_message: bytes(&settings.status_message),
            latitude: settings.latitude,
            longitude: settings.longitude,
            frequency_mhz: settings.frequency_mhz,
            tone_hz: settings.tone_hz,
            power_w: settings.power_w,
            antenna_height_m: settings.antenna_height_m,
            antenna_gain_db: settings.antenna_gain_db,
            antenna_direction_deg: settings.antenna_direction_deg,
        },
        transport: echo::TransportConfig {
            kind,
            bind_address: bytes(&bind),
            audio_port: settings.audio_port,
            proxy_port: port,
            proxy_host: bytes(host),
            directory_servers: list(&servers),
        },
        policy: echo::AccountPolicy {
            max_stations: settings.max_stations,
            max_pending_handshakes: settings.max_pending_handshakes,
            heartbeat_interval_ms: settings.heartbeat_interval_ms,
            heartbeat_timeout_ms: settings.heartbeat_timeout_ms,
            connect_timeout_ms: settings.connect_timeout_ms,
            directory_timeout_ms: settings.directory_timeout_ms,
            registration_refresh_ms: settings.registration_refresh_ms,
            directory_refresh_ms: settings.directory_refresh_ms,
            directory_retry_ms: settings.directory_retry_ms,
            directory_freshness_ms: settings.directory_freshness_ms,
            receive_gain_db: settings.receive_gain_db,
            transmit_gain_db: settings.transmit_gain_db,
            announcement: settings.announcement,
            telemetry: settings.telemetry,
            telemetry_dynamic: u32::from(settings.telemetry_dynamic),
            allow: list(&allow),
            deny: list(&deny),
        },
        ..echo::AccountConfig::default()
    };
    consume(&echo::TimedAccountConfig::new(
        prefix,
        settings.receive_silence_timeout_ms,
    ))
}
