//! One serialized aggregate EchoLink selection in a supervised process.
use libloading::Library;
use rptadv_echo_ipc::{Binding, Call, CredentialSpans, Direct, Identity, Observation, Operation};
use rptadv_peer_support::{
    control::{Client, Descriptor},
    echolink::{
        JitterTiming, abi as echo,
        host::{Accounts, DirectEntry, Error as EchoError, Provider},
    },
};
use std::{
    collections::BTreeMap,
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
#[path = "calls.rs"]
mod calls;
pub(super) enum Outcome {
    Accepted,
    Observed(Observation),
    Proposed(Call, Option<Identity>),
}
#[path = "transition.rs"]
mod transition;
use transition::Journal;

type Station = [u8; 16];
type RowMap = BTreeMap<Station, Row>;
type Published = Arc<Mutex<RowMap>>;
#[derive(Clone)]
struct Row {
    station: Station,
    account: [u8; 16],
    version: [u8; 16],
    proxy_version: Option<[u8; 16]>,
    transport: u32,
    label: u64,
    wire: u32,
    native: DirectEntry,
    // Fixed by activation before the native owner can enter the published rows.
    generation: u64,
}
impl Row {
    fn observe(&self) -> Result<echo::AccountObservation, EchoError> {
        let r = self.native.account().observe()?;
        if !matches!(r.state, 1..=3)
            || r.transport != self.transport
            || r.node_number != self.wire
            || r.generation == 0
            || (self.generation != 0 && r.generation != self.generation)
        {
            return Err(EchoError::Contract);
        }
        Ok(r)
    }
    fn activate(&mut self) -> Result<(), EchoError> {
        unsafe { self.native.activate() }?;
        self.generation = self.observe()?.generation;
        Ok(())
    }
}
fn with_echo_resources<T>(
    directory: &Path,
    consume: impl FnOnce(&rptadv_peer_support::echolink::abi::RuntimeConfig) -> T,
) -> T {
    let jitter = directory.join("librptadv_jitter_adapter.so.1");
    let span = |value: &str| rptadv_peer_support::echolink::abi::ByteSpan {
        data: value.as_ptr(),
        length: value.len(),
    };
    let resources = rptadv_peer_support::echolink::abi::RuntimeConfig {
        gsm_library: span("librptadv_codec_gsm.so.1"),
        speex_library: span("librptadv_codec_speex.so.1"),
        jitter_library: span(
            jitter
                .to_str()
                .expect("UTF-8 build path with an ASCII filename"),
        ),
        ..Default::default()
    };
    consume(&resources)
}

struct Slot {
    attempt: u64,
    journal: Journal,
}

/// The selected control backend stays loaded through every callback and final drain.
pub(super) struct Frontend {
    calls: calls::Calls,
    slot: Option<Slot>,
    selected: RowMap,
    public: Published,
    closing: Arc<AtomicBool>,
    basis: u64,
    last: u64,
    accounts: Option<Accounts>,
    directory: PathBuf,
    backend: Option<Library>,
}

impl Frontend {
    pub(super) fn new(directory: PathBuf, closing: Arc<AtomicBool>) -> Self {
        Self {
            calls: calls::Calls::new(),
            slot: None,
            selected: RowMap::default(),
            public: Published::default(),
            closing,
            basis: 0,
            last: 0,
            accounts: None,
            directory,
            backend: None,
        }
    }

    fn owners(&mut self) -> Result<&Accounts, EchoError> {
        if self.accounts.is_none() {
            // SAFETY: the unit supplies a trusted installed library directory.
            // The process owns both DSO handles through account shutdown.
            let provider = with_echo_resources(&self.directory, |r| unsafe {
                Provider::load(Path::new("librptadv_echolink.so.1"), r)
            })?;
            let backend = unsafe {
                Library::new(
                    self.directory
                        .join("librptadv_control_standalone_adapter.so.1"),
                )
            }
            .map_err(|_| EchoError::Load)?;
            let control = unsafe {
                let descriptor = backend
                    .get::<unsafe extern "C" fn() -> *const Descriptor>(
                        b"rptadv_control_standalone_descriptor_v1\0",
                    )
                    .map_err(|_| EchoError::Load)?;
                Client::open(descriptor(), "rpt_advanced/echolink", 512)
            }
            .map_err(|_| EchoError::Control)?;
            self.backend = Some(backend);
            // Managed entries remain closed to all QSOs until the station has
            // authorized a separate media attachment. Never accept by default.
            let send = self.calls.send.clone();
            self.accounts = Some(Accounts::new(provider, Arc::new(control), move |peer| {
                let _ = send.try_send((crate::monotonic_ns(), peer));
            }));
        }
        Ok(self.accounts.as_ref().unwrap())
    }

    fn begin(&mut self, basis: u64, attempt: u64) -> Result<(), EchoError> {
        if self.slot.is_some()
            || self.basis != basis
            || attempt <= self.last
            || attempt > (u64::MAX - 1) / 2
        {
            return Err(EchoError::Contract);
        }
        self.slot = Some(Slot {
            attempt,
            journal: Journal::new(
                std::mem::take(&mut self.selected),
                Arc::clone(&self.public),
                Arc::clone(&self.closing),
                attempt,
            ),
        });
        self.last = attempt;
        Ok(())
    }

    fn row(
        &mut self,
        attempt: u64,
        key: Binding,
        role: u32,
        jitter: [u32; 3],
        settings: &Direct,
        credentials: CredentialSpans<'_>,
    ) -> Result<(), EchoError> {
        if self
            .slot
            .as_ref()
            .is_none_or(|slot| slot.attempt != attempt)
            || key.port.is_nil()
            || key.account.is_nil()
            || key.version.is_nil()
            || key.label == 0
            || !(1..=4).contains(&role)
            || (role == 3
                && self
                    .calls
                    .active
                    .values()
                    .any(|live| live.key.port == key.port))
        {
            return Err(EchoError::Contract);
        }
        let span = |bytes: &[u8]| echo::ByteSpan {
            data: bytes.as_ptr(),
            length: bytes.len(),
        };
        let directory = span(credentials.directory.ok_or(EchoError::Contract)?);
        let proxy = credentials.proxy.map(span);
        let timing = JitterTiming {
            minimum_ms: jitter[0],
            initial_ms: jitter[1],
            maximum_ms: jitter[2],
        };
        let accounts = self.owners()?;
        let station = *key.port.as_bytes();
        let native = crate::direct::visit_account(&key.label.to_string(), settings, |config| {
            // SAFETY: every span is borrowed synchronously and copied by the
            // checked provider. The authenticated frame is wiped after staging.
            unsafe { accounts.prepare_gateway_timed(config, directory, proxy, station, timing) }
        })?;
        let row = Row {
            station,
            account: *key.account.as_bytes(),
            version: *key.version.as_bytes(),
            proxy_version: key.proxy_credential_version.map(|value| *value.as_bytes()),
            transport: u32::from(settings.proxy.is_some()),
            label: key.label,
            wire: settings.node_number,
            native,
            generation: 0,
        };
        self.slot.as_mut().unwrap().journal.insert(role, row)
    }

    fn step(&mut self, attempt: u64, phase: u32) -> Result<(), EchoError> {
        let slot = self
            .slot
            .as_mut()
            .filter(|s| s.attempt == attempt)
            .ok_or(EchoError::Contract)?;
        if phase == 4 {
            if let Some(accounts) = &self.accounts {
                accounts.drain_admissions()?;
            }
        }
        slot.journal.phase(phase)?;
        if phase == 4 {
            let journal = self.slot.take().unwrap().journal;
            self.selected = journal.selection();
            if journal.published && !journal.reversed {
                self.basis = attempt;
            }
        }
        Ok(())
    }

    fn current(&self, key: Binding) -> Result<Row, EchoError> {
        self.public
            .lock()
            .map_err(|_| EchoError::Control)?
            .get(key.port.as_bytes())
            .filter(|row| {
                row.account == *key.account.as_bytes()
                    && row.version == *key.version.as_bytes()
                    && row.proxy_version
                        == key.proxy_credential_version.map(|value| *value.as_bytes())
                    && row.label == key.label
            })
            .cloned()
            .ok_or(EchoError::Contract)
    }

    fn observe(
        &self,
        key: Binding,
        endpoint: Option<rptadv_echo_ipc::Attachment>,
    ) -> Result<Observation, EchoError> {
        let record = self.current(key)?.observe()?;
        let mut matches = self.calls.active.values().filter(|live| live.key == key);
        let live = if let Some(id) = endpoint {
            Some(self.calls.current(id)?)
        } else {
            // Preserve the old single-call view without reporting an
            // arbitrary QSO as the account's sole caller.
            let first = matches.next();
            first.filter(|_| matches.next().is_none())
        };
        Ok(Observation {
            text: None,
            native: Some(crate::observations::account(record)),
            endpoint,
            generation: record.generation,
            state: record.state,
            registered: record.registered != 0,
            fresh: record.fresh != 0,
            available: record.available != 0,
            connected: live.filter(|live| live.connected()).map(|live| live.id),
            finish: live.and_then(|live| live.finish()),
        })
    }

    pub(super) fn dispatch(
        &mut self,
        op: Operation,
        credentials: CredentialSpans<'_>,
    ) -> Result<Outcome, EchoError> {
        self.calls.retire();
        match op {
            Operation::Begin { basis, attempt } => self.begin(basis, attempt)?,
            Operation::Row {
                attempt,
                key,
                role,
                jitter,
                settings,
            } => self.row(attempt, key, role, jitter, &settings, credentials)?,
            Operation::Step { attempt, phase } => self.step(attempt, phase)?,
            Operation::Call(mut call) => {
                let identity = self.propose(&mut call, false);
                return Ok(Outcome::Proposed(call, identity));
            }
            Operation::Listen {
                key,
                generation,
                endpoint,
                expires,
            } => {
                let mut call = Call {
                    key,
                    generation,
                    endpoint,
                    expires,
                    inbound: true,
                    remote: 0,
                };
                let identity = self.propose(&mut call, true);
                return Ok(Outcome::Proposed(call, identity));
            }
            Operation::Renew {
                attachment,
                expires,
            } => self.calls.current(attachment)?.renew(expires)?,
            Operation::Release(id) => {
                if let Some(receipt) = self.calls.receipts.remove(&id) {
                    return receipt
                        .project(id, self.observe(receipt.key, None)?)
                        .map(Outcome::Observed);
                }
                self.calls.current(id)?;
                self.calls.active.remove(&id);
            }
            Operation::Complete { finish, played } => self
                .calls
                .current(finish.attachment)?
                .complete(finish, played)?,
            Operation::Observe(key) => return self.observe(key, None).map(Outcome::Observed),
            Operation::Inspect {
                attachment: id,
                text,
            } => {
                let key = self.calls.current(id)?.key;
                let mut result = self.observe(key, Some(id))?;
                let live = self.calls.active.get_mut(&id).ok_or(EchoError::Contract)?;
                if let Some(message) = text {
                    live.send(message)?;
                }
                result.text = live.reports.text.outgoing(crate::monotonic_ns());
                result.native = live.reports.latest().map(crate::observations::peer);
                return Ok(Outcome::Observed(result));
            }
            Operation::Withdraw => self.stop()?,
        }
        Ok(Outcome::Accepted)
    }

    pub(super) fn stop(&mut self) -> Result<(), EchoError> {
        self.closing.store(true, Ordering::Release);
        self.calls.clear();
        self.public.lock().map_err(|_| EchoError::Control)?.clear();
        let mut stopped = self.slot.as_ref().is_none_or(|s| s.journal.stop());
        for row in self.selected.values() {
            stopped &= row.native.stop().is_ok();
        }
        if let Some(accounts) = &self.accounts {
            stopped &= accounts.stop().is_ok();
        }
        if !stopped {
            return Err(EchoError::Control);
        }
        self.slot = None;
        self.selected.clear();
        self.accounts = None;
        self.backend = None;
        Ok(())
    }
}
