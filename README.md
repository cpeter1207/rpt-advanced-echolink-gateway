# RPT Advanced EchoLink gateway

This supervised worker owns native EchoLink Direct and standard Proxy accounts
and station-approved concurrent QSOs. The standalone controller retains
admission, chat forwarding, routing and transmit policy. This package does not
provide an Asterisk host. Both systemd units ship inactive.

The standalone client authenticates the system manager socket. The accepted
process verifies the station UID before negotiating a bounded channel. Each
frame binds both incarnations and the next sequence number. Only a staged
row can carry a private credential. Its zeroizing buffers are bounded to 64 KiB
for the entire frame and 4 KiB for each decoded password. The directory and
Proxy credentials are independently scoped and versioned. A Direct row
carries no Proxy credential. The worker holds at most 256 distinct station
slots across an activation.

Activation follows the existing prepare, apply, publish or reverse, and finish
barriers. Preparation alone opens no network connection. Registration is a
separate observation. No published account grants an incoming peer. Disconnect
or a 15-second idle interval ends the lease. The station must explicitly
reselect after loss. The paired standalone client replays only confirmed
account rows against a fresh worker. It retires previous grants and queued
dial attempts, and requires new registration and fresh directory evidence
before a new call. An uncertain native transition cannot advance the basis.

## Audio and call ownership

A Call request must identify a published account and its native generation,
an exact numeric peer, a fresh endpoint and a monotonic deadline within ten
minutes. The station can request an outbound dial or one 350 ms incoming
admission window. A separate Listen request selects the exact active account
and endpoint for one inbound proposal when the station has no prior node
number. This operation cannot dial. It returns the provider's numeric node,
callsign, QSO generation and verified IPv4 source identity. A proposed
identity grants no audio. The station checks the
actual directory identity and source before echoing the proposal and offering
a separate authenticated PCM1 descriptor. Each call retains its own grant,
queues, diagnostics and finish receipts. Duplicate endpoint or account and
remote combinations are refused. The account cannot be replaced while
its calls are active. The station can still apply and
reverse a compatible live policy update.

The common gateway PCM task owns the descriptor. The native serial callback
uses bounded rings. Station audio consists of 640 mono 8 kHz samples per
packet. A gap resets encoder history. Backpressure retains the original
packet and timestamp until expiry. Provider acceptance reports the original
sample position, separately from remote key edges. Neither grants local
transmission. Codec concealment and unresolved gaps retain source distance
without presenting synthetic digits as received PCM.

The station observes finite source ends through the authenticated control
channel. Each completion applies once to that attachment, token and exclusive
end. Only a completed station playout may be reported as played. Explicit
discard is distinct. Socket loss, expiry or provider closure retires the
endpoint. A new attachment always requires a new station decision.

The initial station grant lasts 30 seconds. The authenticated station can
renew only its still-current endpoint for up to ten more minutes. Renewals
preserve original queued packet deadlines and never revive a closed
descriptor. Inspection checks the exact endpoint and sequence. Native
account and peer snapshots include source jitter, drops, ingress capacity and
text admission. These counters convey no authority.

A peer with the provider's text capability can exchange literal chat over
that same authenticated endpoint. Preallocated queues hold up to eight
messages apiece. Messages expire after two seconds at most and never outlive
the original grant. Only the remote provider supplies a represented node.
Station policy still controls forwarding. Full queues drop new messages.
No text is interpreted as a command or written to the diagnostic stream.

A native terminal event also revokes PCM immediately. The worker retains
at most 256 terminal counter snapshots for a single matching Release within
two seconds. Release can then return an observed receipt with the native
first cause. No active grant, PCM, pending finish or chat travels with it.
If the worker process dies or the station cannot confirm a receipt within
250 ms, only the previous samples remain. A missing native cause is unknown.

## Verification

The worker uses the released dynamic EchoLink, common PCM, GSM, Speex, jitter
and standalone control providers. Tests retain the original controller ABI fault
fixture. Process tests require a fresh loopback-only network namespace and
synthetic credentials. The peer exercises both directions and independently
decodes the actual received GSM frames.

The paired test runs as `tests/station.py WORKER STANDALONE_TEST_EXECUTABLE`
with the matching dynamic provider directory and the existing namespace
guard. It drives the actual standalone managed-provider and peer callback
tables. The first worker dies during a bidirectional exchange. The test
requires a fresh registration, rejects the previous handle, dials two
simultaneous synthetic peers, checks bidirectional literal text and GSM,
and admits a separate inbound call from the same synthetic endpoint
after a quiet interval. The fixture supplies the Product callbacks.
No live directory or station credentials are needed.
