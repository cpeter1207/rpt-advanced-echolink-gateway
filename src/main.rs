//! One socket-activated Direct owner. All native lifecycle work is off executor.
mod direct;
mod front;
mod media;
mod observations;
#[cfg(test)]
mod tests;
use front::{Frontend, Outcome};
use rptadv_echo_ipc::{
    CredentialSpans, Decision, LIMIT, Operation, Proposal, Reply, Status, decode,
};
use rptadv_gateway_pcm_sdk as pcm;
use rptadv_station_ipc::Channel;
use std::{
    env,
    io::{self, ErrorKind},
    os::{fd::AsFd, unix::net::UnixStream},
    os::{
        linux::net::SocketAddrExt,
        unix::{
            ffi::OsStrExt,
            net::{SocketAddr, UnixDatagram},
        },
    },
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{task::spawn_blocking, time::timeout};
use uuid::Uuid;

const CONTROL: Duration = Duration::from_secs(2);
const BUDGET: Duration = Duration::from_secs(10);
const LEASE: Duration = Duration::from_secs(15);
type Owner = Arc<Mutex<Frontend>>;

async fn authorize(
    channel: &mut Channel<LIMIT>,
    owner: &Owner,
    sdk: &pcm::Sdk,
    proposal: Proposal,
) -> io::Result<Option<Status>> {
    timeout(CONTROL, channel.send(&proposal)).await??;
    if proposal.peer.is_none() {
        return Ok(None);
    }
    let decision: Decision =
        serde_json::from_slice(&timeout(CONTROL, channel.receive_bytes()).await??)?;
    if decision.proposal != proposal {
        return Err(ErrorKind::InvalidData.into());
    }
    let offer = if decision.allow {
        let socket = channel.as_ref();
        let grant = pcm_grant(&proposal);
        match timeout(
            CONTROL,
            socket.async_io(tokio::io::Interest::READABLE, || {
                sdk.accept_offer(socket.as_fd(), &grant)
            }),
        )
        .await?
        {
            Ok(pair) => Some(pair),
            // Native authenticated refusal consumed the exact matching marker and
            // descriptor. Clear only the pending QSO, not the station channel.
            Err(error) if error.kind() == ErrorKind::PermissionDenied => None,
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let handle = Arc::clone(owner);
    let attach = spawn_blocking(move || handle.lock().unwrap().decide(proposal, offer));
    let result = timeout(CONTROL, attach).await??;
    Ok(Some(if result.is_some() {
        Status::Accepted
    } else {
        Status::Refused
    }))
}

/// Send from the control task itself. A stalled or stopped worker must
/// never have a separate timer still claiming progress on its behalf.
fn watchdog(starting: bool) -> std::io::Result<()> {
    let Some(path) = env::var_os("NOTIFY_SOCKET") else {
        return Ok(());
    };
    let target = match path.as_bytes().strip_prefix(b"@") {
        Some(name) => SocketAddr::from_abstract_name(name)?,
        None => SocketAddr::from_pathname(path)?,
    };
    let message: &[u8] = if starting {
        b"READY=1\nWATCHDOG=1"
    } else {
        b"WATCHDOG=1"
    };
    let socket = UnixDatagram::unbound()?;
    socket.set_nonblocking(true)?;
    socket.send_to_addr(message, &target)?;
    Ok(())
}

async fn drive(mut channel: Channel<LIMIT>, owner: &Owner, sdk: &pcm::Sdk) -> io::Result<()> {
    let worker = Uuid::new_v4();
    timeout(CONTROL, channel.send(&serde_json::json!({"worker":worker}))).await??;
    let mut station = None;
    let mut sequence = 0_u64;
    loop {
        // No background timer can keep an unresponsive owner alive.
        if sequence != 0 {
            watchdog(false)?;
        }
        sequence = sequence.checked_add(1).ok_or(ErrorKind::InvalidData)?;
        let (request, secrets) = decode(&timeout(LEASE, channel.receive_bytes()).await??)?;
        let grant = request.grant;
        if grant.worker != worker
            || grant.sequence != sequence
            || grant.station.is_nil()
            || *station.get_or_insert(grant.station) != grant.station
        {
            return Err(ErrorKind::InvalidData.into());
        }
        watchdog(sequence == 1)?;
        let withdraw = matches!(request.op, Operation::Withdraw);
        let handle = Arc::clone(owner);
        let job = spawn_blocking(move || {
            let credentials = CredentialSpans {
                directory: secrets.directory.as_deref().map(Vec::as_slice),
                proxy: secrets.proxy.as_deref().map(Vec::as_slice),
            };
            handle.lock().unwrap().dispatch(request.op, credentials)
        });
        let output = tokio::select! {
            biased;
            _=channel.interrupted()=>return Err(ErrorKind::BrokenPipe.into()),
            result=timeout(BUDGET,job)=>result??,
        };
        let (status, observation) = match output {
            Ok(Outcome::Accepted) => (Status::Accepted, None),
            Ok(Outcome::Observed(record)) => (Status::Observed, Some(record)),
            Ok(Outcome::Proposed(call, peer)) => {
                let Some(status) =
                    authorize(&mut channel, owner, sdk, Proposal { call, peer, grant }).await?
                else {
                    continue;
                };
                (status, None)
            }
            Err(_) => (Status::Refused, None),
        };
        timeout(
            CONTROL,
            channel.send(&Reply {
                grant,
                status,
                observation,
            }),
        )
        .await??;
        if withdraw {
            return Ok(());
        }
    }
}

async fn run() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let name = args.next().ok_or(ErrorKind::InvalidInput)?;
    let directory = PathBuf::from(args.next().ok_or(ErrorKind::InvalidInput)?);
    let uid = nix::unistd::User::from_name(&name)?
        .ok_or(ErrorKind::NotFound)?
        .uid
        .as_raw();
    let socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    socket.set_nonblocking(true)?;
    let stream = tokio::net::UnixStream::from_std(socket)?;
    let channel = timeout(CONTROL, Channel::<LIMIT>::negotiate(stream, uid)).await??;
    // SAFETY: this fixed SONAME resolves the required installed Debian library.
    let sdk =
        unsafe { pcm::Sdk::load_verified(std::path::Path::new("librptadv_gateway_pcm.so.1")) }?;
    sdk.require_worker()?;
    let closing = Arc::new(AtomicBool::new(false));
    let owner = Arc::new(Mutex::new(Frontend::new(directory, Arc::clone(&closing))));
    let result = drive(channel, &owner, &sdk).await;
    closing.store(true, Ordering::Release);
    retire(owner).await;
    result
}

async fn retire(owner: Owner) {
    let handle = Arc::clone(&owner);
    let drain = spawn_blocking(move || handle.lock().unwrap().stop().is_ok());
    // If the native join cannot be proved, keep callback owners alive through exit.
    if !matches!(timeout(BUDGET, drain).await, Ok(Ok(true))) {
        std::process::exit(1);
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    if run().await.is_ok() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

fn monotonic_ns() -> u64 {
    use rustix::time::{ClockId, clock_gettime};
    let stamp = clock_gettime(ClockId::Monotonic);
    stamp.tv_sec as u64 * 1_000_000_000 + stamp.tv_nsec as u64
}

fn pcm_grant(proposal: &Proposal) -> pcm::PcmGrant {
    pcm::PcmGrant {
        station: *proposal.grant.station.as_bytes(),
        worker: *proposal.grant.worker.as_bytes(),
        endpoint: *proposal.call.endpoint.as_bytes(),
        generation: proposal.grant.sequence,
        downlink: 0,
        uplink: 0,
        rate: 8_000,
        expires: proposal.call.expires,
    }
}
