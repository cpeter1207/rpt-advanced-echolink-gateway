//! The provider's serial owner alone touches the retained encoder and read turn.
//! Native callbacks do bounded work on the lock-free ends of the common PCM rings.
use rptadv_echo_ipc::{Attachment, Binding, Finish, Proposal, exchange};
use rptadv_gateway_pcm_sdk as pcm;
use rptadv_peer_support::echolink::{
    abi,
    host::{Error, Peer, Registration},
};
use std::{
    cell::UnsafeCell,
    ffi::c_void,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

#[derive(Default)]
struct State {
    terminal: std::sync::OnceLock<(u64, abi::PeerObservation)>,
    closed: AtomicBool,
    connected: AtomicBool,
    // Single serial writer publishes a finite end before a new token. Control
    // may only change the two low state bits from pending to played/discarded.
    turn: AtomicU64,
    end: AtomicU64,
}
const PENDING: u64 = 1;
impl State {
    fn record(&self, result: Result<abi::PeerObservation, Error>) {
        if let Ok(raw) = result
            && raw.state >= 2
            && raw.first_cause != 0
        {
            let _ = self.terminal.set((crate::monotonic_ns(), raw));
        }
    }
    fn retired(&self, now: u64, expires: u64) -> bool {
        self.closed.load(Ordering::Acquire) || now >= expires
    }
    fn finish(&self, attachment: Attachment) -> Option<Finish> {
        let turn = self.turn.load(Ordering::Acquire);
        (turn % 4 == PENDING).then(|| Finish {
            attachment,
            token: turn / 4,
            end: self.end.load(Ordering::Relaxed),
        })
    }
    fn complete(&self, finish: Finish, played: bool) -> Result<(), Error> {
        let pending = finish.token.wrapping_mul(4) + PENDING;
        if self.finish(finish.attachment) != Some(finish) {
            return Err(Error::Contract);
        }
        self.turn
            .compare_exchange(
                pending,
                pending + if played { 1 } else { 2 },
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map_err(|_| Error::Contract)?;
        Ok(())
    }
}

pub(crate) struct Live {
    pub(crate) key: Binding,
    pub(crate) id: Attachment,
    pub(crate) remote: u32,
    pub(crate) generation: u64,
    pub(crate) reports: exchange::Reader<abi::PeerObservation>,
    grant: pcm::PcmGrant,
    text: bool,
    lease: pcm::Lease,
    state: Arc<State>,
    pump: tokio::task::AbortHandle,
    // Declaration order matters: join the provider before releasing its context.
    registration: Registration,
    _context: Box<UnsafeCell<Bridge>>,
}
fn chat_authority(enabled: bool, represented: u32, connected: bool) -> Result<(), Error> {
    if !enabled || represented != 0 || !connected {
        return Err(Error::Contract);
    }
    Ok(())
}
impl Live {
    pub(crate) fn attach(
        peer: Arc<Peer>,
        proposal: Proposal,
        mut worker: pcm::Pump,
        mut audio: pcm::Audio,
    ) -> Option<Self> {
        let call = proposal.call;

        let lease = worker.claim_lease(&mut audio).ok()?;
        let events = worker.open_events().ok()?;
        let state = Arc::new(State::default());
        assert_current(&state, &audio, crate::monotonic_ns(), call.expires).ok()?;
        let (publish, reports) = exchange::pair();
        let context = Box::new(UnsafeCell::new(Bridge {
            peer: peer.clone(),
            audio,
            events,
            state: state.clone(),
            lease: lease.clone(),
            edges: 0,
            publish,
            next_snapshot: 0,
            received: 0,
            delivery: Delivery::default(),
        }));
        // SAFETY: Peer::attach revalidates the exact pending QSO. The exclusively
        // serialized callback may run immediately and owns this cell through join.
        let registration = unsafe { peer.attach(Some(step), context.get().cast()) }.ok()?;
        registration.wake();
        let observe = state.clone();
        let pump=tokio::spawn(async move {
            tokio::select! {
                _=async { loop { if worker.turn(crate::monotonic_ns()).is_err() { break; } tokio::time::sleep(Duration::from_millis(1)).await; } }=>observe.closed.store(true,Ordering::Release),
                _=async{while !observe.closed.load(Ordering::Acquire){tokio::time::sleep(Duration::from_millis(10)).await;}}=>{}
            }
        }).abort_handle();
        Some(Self {
            key: call.key,
            reports,
            text: peer.identity().capabilities & 8 != 0,
            remote: call.remote,
            generation: call.generation,
            id: Attachment {
                endpoint: call.endpoint,
                sequence: proposal.grant.sequence,
            },
            lease,
            grant: crate::pcm_grant(&proposal),
            state,
            pump,
            registration,
            _context: context,
        })
    }

    pub(crate) fn send(&mut self, message: exchange::Message) -> Result<(), Error> {
        chat_authority(self.text, message.represented, self.connected())?;
        self.reports
            .text
            .incoming(message, crate::monotonic_ns(), self.lease.expires())
            .map_err(|_| Error::Contract)?;
        self.registration.wake();
        Ok(())
    }
    pub(crate) fn terminal(&self) -> Option<(u64, abi::PeerObservation)> {
        self.state.terminal.get().copied()
    }
    pub(crate) fn ended(&self) -> bool {
        self.state
            .retired(crate::monotonic_ns(), self.lease.expires())
    }
    pub(crate) fn renew(&self, expires: u64) -> Result<(), Error> {
        self.lease
            .renew(
                crate::monotonic_ns(),
                &pcm::PcmGrant {
                    expires,
                    ..self.grant
                },
            )
            .map_err(|_| Error::Contract)
    }
    pub(crate) fn connected(&self) -> bool {
        self.state.connected.load(Ordering::Acquire)
    }
    pub(crate) fn finish(&self) -> Option<Finish> {
        self.state.finish(self.id)
    }
    pub(crate) fn complete(&self, finish: Finish, played: bool) -> Result<(), Error> {
        self.state.complete(finish, played)?;
        self.registration.wake();
        Ok(())
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.state.closed.store(true, Ordering::Release);
        self.registration.stop();
        self.pump.abort();
    }
}

struct Bridge {
    peer: Arc<Peer>,
    audio: pcm::Audio,
    events: pcm::Events,
    state: Arc<State>,
    lease: pcm::Lease,
    edges: u64,
    publish: exchange::Writer<abi::PeerObservation>,
    next_snapshot: u64,
    received: u64,
    delivery: Delivery,
}

unsafe extern "C" fn step(context: *mut c_void) -> i32 {
    // SAFETY: only the provider's single serialized turn accesses this cell.
    let bridge = unsafe { &mut *context.cast::<Bridge>() };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let result = bridge.tick();
        if result.is_err() {
            // SAFETY: this is the last native serial turn. Capture only a
            // real terminal report, never synthesize a cause on socket loss.
            bridge.state.record(unsafe { bridge.peer.observe() });
        }
        result
    })) {
        Ok(Ok(())) => 0,
        _ => {
            bridge.state.closed.store(true, Ordering::Release);
            -1
        }
    }
}

struct Ingress<'a> {
    now: u64,
    expires: u64,
    audio: &'a mut pcm::Audio,
    end: &'a mut u64,
    blocked: bool,
}

unsafe extern "C" fn audio(
    context: *mut c_void,
    start: u64,
    samples: *const f32,
    n: usize,
    concealed: u32,
) -> usize {
    // SAFETY: peer_read borrows this sink and a nonempty PCM span synchronously.
    let sink = unsafe { &mut *context.cast::<Ingress<'_>>() };
    if sink.blocked {
        return 0;
    }
    let count = n.min(pcm::MAX_FRAMES);
    *sink.end = start.saturating_add(count as u64);
    if concealed == 0 {
        // Full drops the newest block. Concealment and unresolved gaps remain
        // source-time holes, never apparent digits or time-compressed audio.
        let data = unsafe { std::slice::from_raw_parts(samples, count) };
        sink.audio.publish(sink.now, start, sink.expires, data);
    }
    count
}

unsafe extern "C" fn gap(context: *mut c_void, start: u64, count: u32) -> u32 {
    // SAFETY: the provider borrows the same exclusive, synchronous sink.
    let sink = unsafe { &mut *context.cast::<Ingress<'_>>() };
    if sink.blocked {
        return 0;
    }
    *sink.end = start.saturating_add(u64::from(count));
    count
}

struct BorrowedText {
    expires: u64,
    received: Option<exchange::Text>,
}
unsafe extern "C" fn chat(context: *mut c_void, sender: abi::ByteSpan, body: abi::ByteSpan) {
    // SAFETY: the QSO's read callback synchronously borrows at most one
    // complete, nonempty message. No pointers escape this call.
    let text = unsafe { &mut *context.cast::<BorrowedText>() };
    if sender.data.is_null() || body.data.is_null() || sender.length > 64 || body.length > 4096 {
        return;
    }
    let sender = unsafe { std::slice::from_raw_parts(sender.data, sender.length) };
    let body = unsafe { std::slice::from_raw_parts(body.data, body.length) };
    text.received = exchange::Text::copy(sender, body, text.expires);
}

// A missing counter sample cannot stop the QSO. Always try a final
// terminal snapshot even if the regular 50 ms interval has not elapsed.
fn snapshot(
    publish: &mut exchange::Writer<abi::PeerObservation>,
    next: &mut u64,
    now: u64,
    state: u32,
    read: impl FnOnce() -> Result<abi::PeerObservation, Error>,
) {
    if now >= *next || state > 1 {
        *next = now.saturating_add(50_000_000);
        if let Ok(record) = read() {
            publish.publish(record);
        }
    }
}
impl Bridge {
    fn tick(&mut self) -> Result<(), Error> {
        let now = crate::monotonic_ns();
        let expires = self.lease.expires();
        assert_current(&self.state, &self.audio, now, expires)?;
        if self
            .events
            .receive(now)
            .map_err(|_| Error::Contract)?
            .is_some()
        {
            return Err(Error::Contract);
        }
        let turn = self.state.turn.load(Ordering::Acquire);
        let mut ingress = Ingress {
            now,
            expires: expires.min(now.saturating_add(250_000_000)),
            audio: &mut self.audio,
            end: &mut self.received,
            blocked: turn % 4 != 0,
        };
        let sink = abi::PcmSink {
            struct_size: size_of::<abi::PcmSink>() as u32,
            abi_version: 1,
            context: std::ptr::from_mut(&mut ingress).cast(),
            audio: Some(audio),
            gap: Some(gap),
        };
        let completion = (turn % 4).saturating_sub(1) as u32;
        // SAFETY: the sink lives through this serial read and cannot reenter.
        let mut text = BorrowedText {
            expires: expires.min(now.saturating_add(exchange::TTL)),
            received: None,
        };
        let context = std::ptr::from_mut(&mut text).cast();
        let result = unsafe { self.peer.read(completion, Some(&sink), Some(chat), context) }?;
        if let Some(mut message) = text.received {
            message.represented = result.represented_node_number;
            self.publish.text.queue(message);
        }
        // SAFETY: no other provider calls overlap this serial turn.
        snapshot(
            &mut self.publish,
            &mut self.next_snapshot,
            now,
            result.state,
            || unsafe { self.peer.observe() },
        );
        let connected = connected(&result)?;
        self.state.connected.store(connected, Ordering::Release);
        if result.activity != 0 {
            self.edges += 1;
            let event = pcm::Event {
                kind: pcm::EventKind::RemoteKey(result.activity == 1),
                token: self.edges,
                expires,
            };
            post(&mut self.events, now, event)?;
        }
        if completion != 0 {
            self.state.turn.store(turn & !3, Ordering::Release);
        } else if result.finish_pending != 0 && turn % 4 == 0 {
            self.state.end.store(self.received, Ordering::Relaxed);
            self.state.turn.store(turn + 4 + PENDING, Ordering::Release);
        }
        if connected {
            if let Some(text) = self.publish.text.next_current(now) {
                // SAFETY: single serial owner, bounded literal spans alive until return.
                // The native peer's observation counts any transport rejection.
                let _ = unsafe { self.peer.send_text(text.sender(), text.body()) };
            }
            self.delivery
                .advance(&self.peer, &mut self.audio, &mut self.events, now)?;
        }
        // SAFETY: a relative wake on this serial owner, never the audio thread.
        unsafe { self.peer.set_deadline(5_000_000) }
    }
}

fn assert_current(state: &State, audio: &pcm::Audio, now: u64, expires: u64) -> Result<(), Error> {
    if state.retired(now, expires) || !audio.active(now) {
        return Err(Error::Contract);
    }
    Ok(())
}

fn connected(result: &abi::ReadResult) -> Result<bool, Error> {
    match result.state {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Error::Contract),
    }
}

fn post(events: &mut pcm::Events, now: u64, event: pcm::Event) -> Result<(), Error> {
    if !matches!(events.send(now, event), Ok(true)) {
        return Err(Error::Contract);
    }
    Ok(())
}

#[derive(Default)]
struct Delivery {
    expected: u64,
    pending: Option<Packet>,
}

struct Packet {
    from: u64,
    timestamp: u32,
    expires: u64,
    data: [u8; 264],
    len: usize,
}

const FRAMES: usize = 640;

fn encoded(result: &rptadv_codec_client::EncodeResultRaw) -> Result<usize, Error> {
    if result.struct_size < size_of_val(result) as u32
        || result.status != 0
        || result.consumed_frames != FRAMES
        || result.packet_frames as usize != FRAMES
        || result.source_frames != result.packet_frames
        || !(1..=264).contains(&result.encoded_bytes)
    {
        return Err(Error::Contract);
    }
    Ok(result.encoded_bytes)
}

impl Delivery {
    fn advance(
        &mut self,
        peer: &Peer,
        audio: &mut pcm::Audio,
        events: &mut pcm::Events,
        now: u64,
    ) -> Result<(), Error> {
        self.prepare(|expected| {
            let Some(block) = audio.receive(now).map_err(|_| Error::Contract)? else {
                return Ok(None);
            };
            if block.samples().len() != FRAMES {
                return Err(Error::Contract);
            }
            if expected != block.position() {
                // SAFETY: the serial owner exclusively resets discarded history.
                unsafe { peer.reset_encoder() }?;
            }
            let mut data = [0u8; 264];
            // SAFETY: zero-initializable released codec result, borrowed only
            // during synchronous encoding on this QSO's registered owner.
            let mut record: rptadv_codec_client::EncodeResultRaw = unsafe { std::mem::zeroed() };
            record.struct_size = size_of_val(&record) as u32;
            let result = std::ptr::from_mut(&mut record).cast();
            unsafe { peer.prepare_audio(block.samples(), &mut data, 0, result) }?;
            let len = encoded(&record)?;
            Ok(Some(Packet {
                from: block.position(),
                timestamp: peer.elapsed_ms()? as u32,
                expires: block.expires(),
                data,
                len,
            }))
        })?;
        self.submit(audio, events, crate::monotonic_ns(), |packet| {
            // SAFETY: this owner submits exactly the prepared span and the
            // original pacing hints. Full/Pending retains both unchanged.
            unsafe {
                peer.send_prepared(&packet.data[..packet.len], FRAMES as u32, packet.timestamp)
            }
        })
    }

    fn prepare(
        &mut self,
        encode: impl FnOnce(u64) -> Result<Option<Packet>, Error>,
    ) -> Result<(), Error> {
        if self.pending.is_none() {
            self.pending = encode(self.expected)?;
        }
        Ok(())
    }

    fn submit(
        &mut self,
        audio: &pcm::Audio,
        events: &mut pcm::Events,
        now: u64,
        send: impl FnOnce(&Packet) -> Result<bool, Error>,
    ) -> Result<(), Error> {
        let Some(packet) = self.pending.take() else {
            return Ok(());
        };
        if packet.expires <= now || !audio.active(now) {
            return Ok(());
        }
        if send(&packet)? {
            self.expected = packet.from + FRAMES as u64;
            let receipt = pcm::Event {
                kind: pcm::EventKind::Audio(true),
                token: packet.from,
                expires: packet.expires,
            };
            post(events, now, receipt)?;
        } else {
            self.pending = Some(packet);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
