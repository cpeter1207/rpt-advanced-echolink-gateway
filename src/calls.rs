//! Admit each EchoLink QSO only after a second, identity-bound station decision.
use super::{EchoError, Frontend};
use crate::media::Live;
use rptadv_echo_ipc::{Attachment, Call, Identity, Proposal};
use rptadv_gateway_pcm_sdk as pcm;
use rptadv_peer_support::echolink::host::Peer;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, mpsc},
    time::Duration,
};

type Incoming = (u64, Arc<Peer>);
const ADMISSIONS: usize = 256;
#[derive(Clone, Copy)]
pub(super) struct Receipt {
    pub key: rptadv_echo_ipc::Binding,
    generation: u64,
    at: u64,
    native: rptadv_peer_support::echolink::abi::PeerObservation,
}
impl Receipt {
    pub(super) fn project(
        self,
        id: Attachment,
        mut result: rptadv_echo_ipc::Observation,
    ) -> Result<rptadv_echo_ipc::Observation, EchoError> {
        if result.generation != self.generation {
            return Err(EchoError::Contract);
        }
        result.endpoint = Some(id);
        result.connected = None;
        result.finish = None;
        result.native = Some(crate::observations::peer(self.native));
        Ok(result)
    }
    fn remember(self, receipts: &mut BTreeMap<Attachment, Receipt>, id: Attachment, now: u64) {
        if now.saturating_sub(self.at) < 2_000_000_000 && receipts.len() < ADMISSIONS {
            receipts.insert(id, self);
        }
    }
}
pub(super) struct Calls {
    pub(super) receipts: BTreeMap<Attachment, Receipt>,
    pub(super) send: mpsc::SyncSender<Incoming>,
    incoming: mpsc::Receiver<Incoming>,
    waiting: VecDeque<Incoming>,
    pending: Option<Arc<Peer>>,
    pub(super) active: BTreeMap<Attachment, Live>,
}

// Reject a reused endpoint or the same remote on the same binding.
// Listen proposals do not learn the real remote until after SDES admission.
fn distinct(call: Call, endpoint: uuid::Uuid, key: rptadv_echo_ipc::Binding, remote: u32) -> bool {
    call.endpoint != endpoint && (key != call.key || remote != call.remote)
}
impl Calls {
    fn available(&self, call: Call) -> Option<()> {
        self.active
            .values()
            .all(|live| distinct(call, live.id.endpoint, live.key, live.remote))
            .then_some(())
    }
    pub(super) fn new() -> Self {
        let (send, incoming) = mpsc::sync_channel(ADMISSIONS);
        Self {
            send,
            incoming,
            pending: None,
            waiting: VecDeque::new(),
            active: BTreeMap::new(),
            receipts: BTreeMap::new(),
        }
    }

    pub(super) fn current(&self, id: Attachment) -> Result<&Live, EchoError> {
        self.active.get(&id).ok_or(EchoError::Contract)
    }
    /// Keep application delivery nonblocking for active calls. Only the
    /// selected account can claim a pending peer, and only within two seconds.
    fn poll(
        &mut self,
        account: &Arc<rptadv_peer_support::echolink::host::Account>,
    ) -> Option<Arc<Peer>> {
        let now = crate::monotonic_ns();
        self.waiting
            .retain(|(at, _)| now.saturating_sub(*at) < 2_000_000_000);
        self.waiting.extend(
            self.incoming
                .try_iter()
                .take(ADMISSIONS - self.waiting.len())
                .filter(|(at, _)| now.saturating_sub(*at) < 2_000_000_000),
        );
        let n = self
            .waiting
            .iter()
            .position(|(_, p)| p.belongs_to(account))?;
        self.waiting.remove(n).map(|(_, peer)| peer)
    }
    // Retire media immediately. Only bounded metadata survives for one
    // authenticated Release by the same station and worker incarnation.
    pub(super) fn retire(&mut self) {
        let now = crate::monotonic_ns();
        let receipts = &mut self.receipts;
        receipts.retain(|_, r| now.saturating_sub(r.at) < 2_000_000_000);
        self.active.retain(|id, live| {
            if !live.ended() {
                return true;
            }
            if let Some((at, native)) = live.terminal() {
                Receipt {
                    key: live.key,
                    generation: live.generation,
                    at,
                    native,
                }
                .remember(receipts, *id, now);
            }
            false
        });
    }
    pub(super) fn clear(&mut self) {
        self.receipts.clear();
        self.active.clear();
        self.pending = None;
        self.waiting.clear();
        self.incoming.try_iter().take(ADMISSIONS).for_each(drop);
    }
}

impl Frontend {
    pub(super) fn propose(&mut self, call: &mut Call, discover: bool) -> Option<Identity> {
        self.calls.available(*call)?;
        if self.slot.is_some()
            || call.endpoint.is_nil()
            || !discover && call.remote == 0
            || !(1..=600_000_000_000).contains(&call.expires.saturating_sub(crate::monotonic_ns()))
        {
            return None;
        }
        let row = self.current(call.key).ok()?;
        if call.generation != row.generation {
            return None;
        }
        let account = row.native.account();
        let peer = if discover {
            // A station Listen arms only this authenticated generation. It
            // never admits media. Delivery still needs the next exact decision.
            row.native.admit(true);
            self.calls.poll(account)?
        } else if call.inbound {
            // Directed one-shot requests preserve the original bounded wait.
            let _ = self.calls.incoming.try_recv();
            row.native.admit(true);
            let incoming = self.calls.incoming.recv_timeout(Duration::from_millis(350));
            row.native.admit(false);
            self.accounts.as_ref()?.drain_admissions().ok()?;
            let _ = self.calls.incoming.try_recv();
            incoming.ok()?.1
        } else {
            account.dial(call.remote).ok()?
        };
        let mut candidate = *call;
        if discover {
            candidate.remote = peer.identity().node_number;
            self.calls.available(candidate)?;
        }
        let identity = validate(
            candidate,
            peer.belongs_to(account),
            peer.identity(),
            crate::monotonic_ns(),
        )?;
        peer.revalidate().ok()?;
        *call = candidate;
        self.calls.pending = Some(peer);
        Some(identity)
    }

    // The control reader has compared every field before allowing this call.
    pub(crate) fn decide(
        &mut self,
        proposal: Proposal,
        offer: Option<(pcm::Pump, pcm::Audio)>,
    ) -> Option<()> {
        let peer = self.calls.pending.take()?;
        let (worker, audio) = offer?;
        let live = Live::attach(peer, proposal, worker, audio)?;
        self.calls.active.insert(live.id, live);
        Some(())
    }
}

fn validate(
    call: Call,
    owner: bool,
    id: &rptadv_peer_support::echolink::host::Identity,
    now: u64,
) -> Option<Identity> {
    if !owner
        || id.account_generation != call.generation
        || id.node_number == 0
        || id.node_number != call.remote
        || id.source.is_some() != call.inbound
        || id.capabilities & 6 != 6
        || now >= call.expires
    {
        return None;
    }
    Some(Identity {
        text: id.capabilities & 8 != 0,
        node: id.node_number,
        generation: id.qso_generation,
        callsign: id.callsign.clone(),
        source: id.source,
    })
}

#[cfg(test)]
#[path = "calls/tests.rs"]
mod tests;
