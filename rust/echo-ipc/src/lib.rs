//! EchoLink selections and QSO admission. A control grant alone confers no audio access.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, ErrorKind, Write},
    num::NonZeroU32,
};
use uuid::Uuid;
use zeroize::Zeroizing;

pub const LIMIT: u32 = 65_536;
pub const SOCKET: &str = "/run/rpt-advanced-echolink-gateway.sock";

/// One freshly authenticated systemd connection has one station owner.
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub station: Uuid,
    pub worker: Uuid,
    pub sequence: u64,
}

/// Exact identity accepted by Product. Do not substitute a callsign or dial alias.
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub port: Uuid,
    pub account: Uuid,
    pub version: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_credential_version: Option<Uuid>,
    pub label: u64,
}

pub const DEFAULT_RECEIVE_SILENCE_TIMEOUT_MS: NonZeroU32 = NonZeroU32::new(500).unwrap();

fn default_receive_silence_timeout() -> NonZeroU32 {
    DEFAULT_RECEIVE_SILENCE_TIMEOUT_MS
}

fn is_default_receive_silence_timeout(value: &NonZeroU32) -> bool {
    *value == DEFAULT_RECEIVE_SILENCE_TIMEOUT_MS
}

/// Normalized network account settings; never contains credentials, paths or enable defaults.
#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Direct {
    pub aprs_server: String,
    pub callsign: String,
    pub node_number: u32,
    pub name: String,
    pub location: String,
    pub email: String,
    pub status_message: String,
    pub latitude: f64,
    pub longitude: f64,
    pub frequency_mhz: f64,
    pub tone_hz: f64,
    pub power_w: f64,
    pub antenna_height_m: f64,
    pub antenna_gain_db: f64,
    pub antenna_direction_deg: f64,
    pub directory_servers: Vec<String>,
    pub max_stations: u32,
    pub max_pending_handshakes: u32,
    pub heartbeat_interval_ms: u32,
    pub heartbeat_timeout_ms: u32,
    /// Quiet interval after the last accepted voice, not connection heartbeat liveness.
    #[serde(
        default = "default_receive_silence_timeout",
        skip_serializing_if = "is_default_receive_silence_timeout"
    )]
    pub receive_silence_timeout_ms: NonZeroU32,
    pub connect_timeout_ms: u32,
    pub directory_timeout_ms: u32,
    pub registration_refresh_ms: u32,
    pub directory_refresh_ms: u32,
    pub directory_retry_ms: u32,
    pub directory_freshness_ms: u32,
    pub receive_gain_db: f64,
    pub transmit_gain_db: f64,
    pub announcement: u32,
    pub telemetry: u32,
    pub telemetry_dynamic: bool,
    pub bind_address: std::net::Ipv4Addr,
    pub audio_port: u16,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<ProxySettings>,
}

/// Standard TCP EchoLink Proxy; settings select the transport but carry no secrets.
#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct ProxySettings {
    pub host: String,
    pub port: u16,
}

pub mod exchange;

/// Only an active, exact EchoLink selection can supply a numeric QSO.
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub key: Binding,
    pub generation: u64,
    pub endpoint: Uuid,
    pub remote: u32,
    pub inbound: bool,
    pub expires: u64,
}

#[derive(Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub text: bool,
    pub node: u32,
    pub generation: u64,
    pub callsign: String,
    pub source: Option<std::net::SocketAddrV4>,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    pub grant: Grant,
    pub call: Call,
    pub peer: Option<Identity>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub proposal: Proposal,
    pub allow: bool,
}

/// Bound both to the endpoint and to one finite source turn.
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub endpoint: Uuid,
    pub sequence: u64,
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Finish {
    pub attachment: Attachment,
    pub token: u64,
    pub end: u64,
}

/// Roles and steps retain the existing managed EchoLink ABI values.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Begin {
        basis: u64,
        attempt: u64,
    },
    Row {
        attempt: u64,
        key: Binding,
        role: u32,
        jitter: [u32; 3],
        settings: Box<Direct>,
    },
    Step {
        attempt: u64,
        phase: u32,
    },
    Call(Call),
    /// Open just this account for one bounded, identity-only inbound proposal.
    /// Unlike a directed Call, a numeric remote is supplied by the provider.
    Listen {
        key: Binding,
        generation: u64,
        endpoint: Uuid,
        expires: u64,
    },
    /// Extend only the same authenticated call before its current deadline.
    Renew {
        attachment: Attachment,
        expires: u64,
    },
    Release(Attachment),
    Complete {
        finish: Finish,
        played: bool,
    },
    /// Poll only one currently attached endpoint.
    Inspect {
        attachment: Attachment,
        text: Option<exchange::Message>,
    },
    Observe(Binding),
    Withdraw,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub grant: Grant,
    pub op: Operation,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<exchange::Message>,
    pub generation: u64,
    pub state: u32,
    pub registered: bool,
    pub fresh: bool,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<Attachment>,
    /// An accepted attachment can still be waiting for the remote peer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connected: Option<Attachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish: Option<Finish>,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Accepted,
    Refused,
    Observed,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub grant: Grant,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observation: Option<Observation>,
}

/// Borrow both independent credentials from the authenticated staging owner.
/// Never serialize them as part of the public request or settings.
#[derive(Clone, Copy, Default)]
pub struct CredentialSpans<'a> {
    pub directory: Option<&'a [u8]>,
    pub proxy: Option<&'a [u8]>,
}

/// Owned only for the lifetime of one authenticated private frame.
pub struct DecodedCredentials {
    pub directory: Option<Zeroizing<Vec<u8>>>,
    pub proxy: Option<Zeroizing<Vec<u8>>>,
}

const CREDENTIAL_MAX: usize = 4096;

fn scoped_credentials(request: &Request, directory: bool, proxy: bool) -> bool {
    match &request.op {
        Operation::Row { key, settings, .. } => {
            directory
                && proxy == settings.proxy.is_some()
                && match key.proxy_credential_version {
                    Some(version) => proxy && !version.is_nil(),
                    None => !proxy,
                }
        }
        _ => !directory && !proxy,
    }
}

fn append_secret(
    buffer: &mut [u8],
    position: usize,
    key: &[u8],
    secret: &[u8],
) -> io::Result<usize> {
    if !(1..=CREDENTIAL_MAX).contains(&secret.len()) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let mut tail = buffer.get_mut(position..).ok_or(ErrorKind::InvalidInput)?;
    tail.write_all(key)?;
    let written = STANDARD
        .encode_slice(secret, tail)
        .map_err(|_| ErrorKind::InvalidInput)?;
    *tail.get_mut(written).ok_or(ErrorKind::InvalidInput)? = b'"';
    Ok(position + key.len() + written + 1)
}

/// Serialize public metadata and write each scoped secret into the private
/// zeroizing frame, including on error. A Direct row keeps its exact old shape.
pub fn encode(
    request: &Request,
    credentials: CredentialSpans<'_>,
) -> io::Result<Zeroizing<Vec<u8>>> {
    if !scoped_credentials(
        request,
        credentials.directory.is_some(),
        credentials.proxy.is_some(),
    ) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let mut frame = Zeroizing::new(vec![0; LIMIT as usize]);
    let mut writer = io::Cursor::new(&mut frame[..]);
    writer.write_all(br#"{"request":"#)?;
    serde_json::to_writer(&mut writer, request)?;
    let mut position = writer.position() as usize;
    if let Some(directory) = credentials.directory {
        position = append_secret(&mut frame, position, br#","credential_b64":""#, directory)?;
    }
    if let Some(proxy) = credentials.proxy {
        position = append_secret(&mut frame, position, br#","proxy_credential_b64":""#, proxy)?;
    }
    *frame.get_mut(position).ok_or(ErrorKind::InvalidInput)? = b'}';
    frame.truncate(position + 1);
    Ok(frame)
}

fn decode_secret(encoded: &str) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut password = Zeroizing::new(vec![0; CREDENTIAL_MAX + 2]);
    let length = STANDARD
        .decode_slice(encoded, &mut password)
        .map_err(|_| ErrorKind::InvalidData)?;
    if !(1..=CREDENTIAL_MAX).contains(&length) {
        return Err(ErrorKind::InvalidData.into());
    }
    password.truncate(length);
    Ok(password)
}

/// Borrow base64 directly from the channel's zeroizing receive buffer.
pub fn decode(frame: &[u8]) -> io::Result<(Request, DecodedCredentials)> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Envelope<'a> {
        request: Request,
        #[serde(borrow)]
        credential_b64: Option<&'a str>,
        #[serde(borrow)]
        proxy_credential_b64: Option<&'a str>,
    }
    let data: Envelope = serde_json::from_slice(frame)?;
    if !scoped_credentials(
        &data.request,
        data.credential_b64.is_some(),
        data.proxy_credential_b64.is_some(),
    ) {
        return Err(ErrorKind::InvalidData.into());
    }
    let directory = data.credential_b64.map(decode_secret).transpose()?;
    let proxy = data.proxy_credential_b64.map(decode_secret).transpose()?;
    Ok((data.request, DecodedCredentials { directory, proxy }))
}

#[cfg(test)]
mod tests;
