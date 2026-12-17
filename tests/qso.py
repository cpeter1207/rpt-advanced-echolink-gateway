"""Loopback direct UDP peer and a station with independent PCM witnesses."""

import array
import ctypes
import math
import socket
import struct
import threading
import time
import uuid
from contextlib import contextmanager

from directory import Directory, guard
from worker import Station, binding, direct, local_pair, read, send, uid

# From tests/echolink_fixture.py and tests/managed_direct_echo.py.
SDES = bytes.fromhex(
    "c0c9000100000000c1ca000d00000000010843414c4c5349474e020f"
    "4e3043414c4c202020202020202020030843414c4c5349474e040530383a333000000000"
)
BYE = bytes.fromhex("c0c9000100000000c1cb000100000000")
DIRECT_TONE = bytes.fromhex(
    "d43dcb655a5521359ac9d528a961439ae9e32977c0d6b39d4aa355409e972f1985"
)


def decoded_signal(payload):
    """Decode the four actual GSM frames at the receiving end."""
    gsm = ctypes.CDLL("libgsm.so.1")
    gsm.gsm_create.argtypes = []
    gsm.gsm_create.restype = ctypes.c_void_p
    gsm.gsm_decode.argtypes = [
        ctypes.c_void_p,
        ctypes.POINTER(ctypes.c_ubyte),
        ctypes.POINTER(ctypes.c_short),
    ]
    gsm.gsm_decode.restype = ctypes.c_int
    gsm.gsm_destroy.argtypes = [ctypes.c_void_p]
    gsm.gsm_destroy.restype = None
    decoder = gsm.gsm_create()
    assert decoder, "GSM receiver allocation failed"
    try:
        peak = 0
        for offset in range(0, 132, 33):
            frame = (ctypes.c_ubyte * 33).from_buffer_copy(payload, offset)
            samples = (ctypes.c_short * 160)()
            assert gsm.gsm_decode(decoder, frame, samples) == 0, "invalid GSM frame"
            peak = max(peak, max(map(abs, samples)))
        return peak > 256
    finally:
        gsm.gsm_destroy(decoder)


@contextmanager
def setup():
    guard()
    with (
        Directory() as directory,
        Station() as client,
        socket.socket(type=socket.SOCK_DGRAM) as audio,
        socket.socket(type=socket.SOCK_DGRAM) as control,
    ):
        audio.bind(("127.0.0.2", 5198))
        control.bind(("127.0.0.2", 5199))
        audio.settimeout(3)
        control.settimeout(0.05)
        key = binding()
        port = local_pair()
        client.begin(0, 1)
        client.row(key, 1, direct(port))
        for phase in (1, 2, 4):
            client.step(phase)
        generation = client.active(key)
        deadline = time.monotonic() + 3
        while not (directory.events / "fresh-1").exists():
            assert time.monotonic() < deadline
            time.sleep(0.02)
        stop = threading.Event()
        endpoint = ("127.0.0.1", port + 1)

        def answer():
            while not stop.is_set():
                try:
                    packet, source = control.recvfrom(2048)
                except TimeoutError:
                    continue
                if (
                    source == endpoint
                    and b"K1ABC-R" in packet
                    and packet.startswith(b"\xc0\xc9")
                ):
                    control.sendto(SDES, source)

        thread = threading.Thread(target=answer)
        thread.start()
        try:
            request = {
                "key": key,
                "remote": 123456,
                "endpoint": uid(),
                "generation": generation,
                "inbound": False,
                "expires": time.monotonic_ns() + 9_000_000_000,
            }
            yield client, request, audio, control, port
        finally:
            stop.set()
            thread.join(2)
            assert not thread.is_alive()


def request_qso(client, call, expect=True, *, listen=False):
    client.sequence += 1
    grant = {
        "station": client.station,
        "worker": client.worker,
        "sequence": client.sequence,
    }
    op = {"call": call}
    if listen:
        op = {
            "listen": {
                name: call[name]
                for name in ("key", "generation", "endpoint", "expires")
            }
        }
    send(client.peer, {"request": {"grant": grant, "op": op}})
    proposal = read(client.peer)
    if listen and proposal["peer"] is None:
        assert proposal["grant"] == grant and proposal["call"] == dict(call, remote=0)
        return None
    assert proposal["grant"] == grant and proposal["call"] == call
    identity = proposal["peer"]
    if expect:
        assert identity["node"] == call["remote"] and identity["text"]
        assert (
            identity["callsign"] == {123456: "N0CALL", 654321: "N0TEST"}[call["remote"]]
        )
        assert identity["generation"] > 0
        assert bool(identity["source"]) is call["inbound"]
    else:
        assert identity is None
    return proposal


def prefix(proposal, kind, value=0, count=0, start=0, expires=None):
    grant = proposal["grant"]
    call = proposal["call"]
    ids = [
        uuid.UUID(s).bytes
        for s in (grant["station"], grant["worker"], call["endpoint"])
    ]
    return struct.pack(
        "!4sBBH16s16s16sQQQ",
        b"PCM1",
        kind,
        value,
        count,
        *ids,
        grant["sequence"],
        start,
        expires or call["expires"],
    )


def attach(client, proposal):
    grant = proposal["grant"]
    send(client.peer, {"proposal": proposal, "allow": True})
    offered, remote = socket.socketpair(type=socket.SOCK_SEQPACKET)
    with remote:
        offered.settimeout(3)
        extra = struct.pack("!QI", 0, 8000)
        offered.send(prefix(proposal, 1) + extra)
        rights = array.array("i", [remote.fileno()])
        client.peer.sendmsg([b"P"], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, rights)])
    response = read(client.peer)
    assert response == {"grant": grant, "status": "accepted"}, response
    assert offered.recv(256) == prefix(proposal, 2) + extra
    return offered


def exchange(proposal, pcm, audio, port, *, lease=None):
    audio_bytes = struct.pack("!640f", *(0.25 * math.sin(n * 0.5) for n in range(640)))
    expires = lease or (time.monotonic_ns() + 1_000_000_000)
    # On the outbound dial, signal a 160-sample gap to reset encoder history.
    start = 0 if proposal["call"]["inbound"] else 160
    header = prefix(
        proposal, 3, value=int(start > 0), count=640, start=start, expires=expires
    )
    pcm.send(header + audio_bytes)
    deadline = time.monotonic() + 3
    while True:
        payload, source = audio.recvfrom(2048)
        assert source == ("127.0.0.1", port)
        if len(payload) == 144 and payload[0] == 0xC0 and payload[1] & 127 == 3:
            break
        assert time.monotonic() < deadline, "no Direct RTP packet"
    assert decoded_signal(payload[12:])
    receipt = pcm.recv(4096)
    assert receipt == prefix(proposal, 6, count=1, start=start, expires=expires)
    for seq in range(1, 4):
        audio.sendto(
            struct.pack("!BBHII", 0xC0, 3, seq, seq * 640, 0) + DIRECT_TONE * 4, source
        )
    keyed = signal = False
    while not (keyed and signal):
        data = pcm.recv(4096)
        assert data[8:64] == prefix(proposal, 4)[8:64]
        if data[4] == 6:
            keyed |= data[5:8] == b"\x03\x00\x01"
        else:
            count = struct.unpack("!H", data[6:8])[0]
            assert data[4] == 4 and 0 < count <= 960
            samples = struct.unpack(f"!{count}f", data[80:])
            signal |= max(map(abs, samples)) > 0.01


def endpoint_id(proposal):
    return {
        "endpoint": proposal["call"]["endpoint"],
        "sequence": proposal["grant"]["sequence"],
    }


def finite(client, proposal, played):
    endpoint = endpoint_id(proposal)
    deadline = time.monotonic() + 4
    while True:
        observation = client.exchange({"observe": proposal["call"]["key"]}, "observed")[
            "observation"
        ]
        if finish := observation.get("finish"):
            break
        assert time.monotonic() < deadline, "provider did not request finite playout"
        time.sleep(0.02)
    assert observation.get("connected") == endpoint
    assert (
        finish["attachment"] == endpoint and finish["token"] > 0 and finish["end"] > 0
    )
    # Retain the actual finite playout across multiple native callback turns.
    # Repeated native finish indications must not issue a fresh station receipt.
    for _ in range(4):
        time.sleep(0.02)
        held = client.exchange({"observe": proposal["call"]["key"]}, "observed")[
            "observation"
        ]
        assert held.get("connected") == endpoint and held.get("finish") == finish
    client.exchange(
        {"complete": {"finish": dict(finish, end=0), "played": played}}, "refused"
    )
    client.exchange(
        {"complete": {"finish": dict(finish, token=0), "played": played}}, "refused"
    )
    complete = {"complete": {"finish": finish, "played": played}}
    client.exchange(complete)
    client.exchange(complete, "refused")
    print("PASS exact finite station disposition", played, flush=True)


def incoming(client, call, control, port, expect=True, *, listen=False):
    send_sdes = threading.Timer(0.05, control.sendto, (SDES, ("127.0.0.1", port + 1)))
    send_sdes.start()
    try:
        deadline = time.monotonic() + 2
        while True:
            proposal = request_qso(
                client, dict(call, inbound=True), expect, listen=listen
            )
            if proposal is not None:
                return proposal
            assert time.monotonic() < deadline
            time.sleep(0.01)
    finally:
        send_sdes.join(1)


def expired_matching_attach():
    with setup() as (client, call, *_):
        expires = time.monotonic_ns() + 1_200_000_000
        proposal = request_qso(client, dict(call, expires=expires))
        send(client.peer, {"proposal": proposal, "allow": True})
        offered, remote = socket.socketpair(type=socket.SOCK_SEQPACKET)
        with offered, remote:
            offered.settimeout(2)
            offered.send(prefix(proposal, 1) + struct.pack("!QI", 0, 8000))
            time.sleep(max(0, (expires - time.monotonic_ns()) / 1e9) + 0.02)
            rights = array.array("i", [remote.fileno()])
            client.peer.sendmsg(
                [b"P"], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, rights)]
            )
            remote.close()
            assert read(client.peer) == {
                "grant": proposal["grant"],
                "status": "refused",
            }
            assert offered.recv(256) == b""
        assert client.active(call["key"]) == call["generation"]
        client.exchange("withdraw")
    print(
        "PASS native expired matching PCM grant refuses only the attachment", flush=True
    )

    with setup() as (client, call, *_):
        proposal = request_qso(client, call)
        send(client.peer, {"proposal": proposal, "allow": True})
        stream, peer = socket.socketpair()
        with stream, peer:
            rights = array.array("i", [peer.fileno()])
            client.peer.sendmsg(
                [b"P"], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, rights)]
            )
            assert client.peer.recv(1) == b""
            assert client.proc.wait(5) != 0
    print(
        "PASS native wrong descriptor type closes the invalid control channel",
        flush=True,
    )


def denied_and_revoked():
    with setup() as (client, call, _, control, port):
        proposal = incoming(client, call, control, port, listen=True)
        assert proposal["peer"]["source"] == "127.0.0.2:5199"
        proposal["peer"]["source"] = "127.0.0.9:5199"
        send(client.peer, {"proposal": proposal, "allow": True})
        assert client.peer.recv(1) == b""
        assert client.proc.wait(5) != 0
        print("PASS inbound discovery rejects a substituted SDES source", flush=True)
    with setup() as (client, call, _, control, port):
        incoming(client, dict(call, remote=111111), control, port, False)
        client.exchange("withdraw")
    with setup() as (client, call, _, _, port):
        for change in (
            {"expires": 1},
            {"remote": 0},
            {"endpoint": str(uuid.UUID(int=0))},
        ):
            request_qso(client, dict(call, **change), False)
        client.begin(1, 2)
        request_qso(client, call, False)
        client.step(3)
        client.step(4)
        proposal = request_qso(client, call)
        send(client.peer, {"proposal": proposal, "allow": False})
        assert read(client.peer) == {"grant": proposal["grant"], "status": "refused"}
        client.exchange({"release": endpoint_id(proposal)}, "refused")
        client.exchange("withdraw")
    with setup() as (client, call, *_):
        proposal = request_qso(client, call)
        proposal["peer"]["generation"] += 1
        send(client.peer, {"proposal": proposal, "allow": True})
        assert client.peer.recv(1) == b""
        assert client.proc.wait(5) != 0
    print(
        "PASS refused, stale, malformed or edited authority never grants PCM",
        flush=True,
    )
    for fault in ["short", "digit", "lost"]:
        with setup() as (client, call, _, _, port):
            proposal = request_qso(client, call)
            with attach(client, proposal) as pcm:
                client.begin(1, 2)
                client.row(call["key"], 3, direct(port), "refused")
                client.step(3)
                client.step(4)
                if fault == "short":
                    pcm.send(prefix(proposal, 3, count=1) + struct.pack("!f", 0.1))
                elif fault == "digit":
                    pcm.send(prefix(proposal, 5, 1, ord("1"), 1))
                else:
                    pcm.close()
                if fault != "lost":
                    assert pcm.recv(4096) == b""
            assert client.active(call["key"]) == call["generation"]
            time.sleep(0.05)
            client.exchange({"release": endpoint_id(proposal)}, "refused")
            client.exchange("withdraw")
    print(
        "PASS invalid PCM packet size, forbidden digit and PCM socket loss retire only the selected QSO",
        flush=True,
    )


def simultaneous():
    # Both authenticated peers must retain their own queues and observations.
    with (
        setup() as (client, call, audio, _, port),
        socket.socket(type=socket.SOCK_DGRAM) as control,
    ):
        control.bind(("127.0.0.4", 5199))
        control.settimeout(2)
        first = request_qso(client, call)
        with attach(client, first):
            request_qso(client, dict(call, remote=654321), False)
            second = request_qso(client, dict(call, endpoint=uid(), remote=654321))
            with attach(client, second) as other:
                packet, source = control.recvfrom(2048)
                assert source == ("127.0.0.1", port + 1) and b"K1ABC-R" in packet
                control.sendto(SDES.replace(b"N0CALL", b"N0TEST"), source)
                endpoint = endpoint_id(first)
                another = endpoint_id(second)
                deadline = time.monotonic() + 3
                for attached in (endpoint, another):
                    while time.monotonic() < deadline:
                        record = client.exchange(
                            {"inspect": {"attachment": attached}}, "observed"
                        )["observation"]
                        assert record["endpoint"] == attached
                        if (
                            record.get("connected") == attached
                            and record.get("native", {}).get("state") == 1
                        ):
                            break
                        time.sleep(0.01)
                    else:
                        raise AssertionError(
                            "missing connected QSO and native snapshot"
                        )
                account = client.exchange({"observe": call["key"]}, "observed")[
                    "observation"
                ]
                assert "connected" not in account and "finish" not in account
                native = account["native"]
                assert (
                    native["generation"] == call["generation"]
                    and native["directory_operations"] > 0
                )
                assert native["admitted"] == 2 and native["transport"] == 0
                message = {
                    "sender": "K1ABC-R",
                    "body": "plain",
                    "represented": 0,
                    "expires": time.monotonic_ns() + 1_000_000_000,
                }
                for change in [
                    {"represented": 1},
                    {"body": "\0"},
                    {"expires": call["expires"] + 1},
                ]:
                    client.exchange(
                        {
                            "inspect": {
                                "attachment": endpoint,
                                "text": dict(message, **change),
                            }
                        },
                        "refused",
                    )
                client.exchange(
                    {
                        "inspect": {
                            "attachment": dict(endpoint, sequence=another["sequence"]),
                            "text": message,
                        }
                    },
                    "refused",
                )
                client.exchange(
                    {"inspect": {"attachment": endpoint, "text": message}}, "observed"
                )
                deadline = time.monotonic() + 3
                while True:
                    payload, source = audio.recvfrom(2048)
                    assert time.monotonic() < deadline
                    if source == ("127.0.0.1", port) and b"plain" in payload:
                        audio.sendto(payload.replace(b"K1ABC-R", b"N0CALL"), source)
                        break
                while True:
                    record = client.exchange(
                        {"inspect": {"attachment": endpoint}}, "observed"
                    )["observation"]
                    if text := record.get("text"):
                        assert text["sender"] == "N0CALL" and text["body"] == "plain"
                        assert time.monotonic_ns() < text["expires"] <= call["expires"]
                        break
                    assert time.monotonic() < deadline
                    time.sleep(0.01)
                assert (
                    "text"
                    not in client.exchange(
                        {"inspect": {"attachment": another}}, "observed"
                    )["observation"]
                )
                other.close()
                while True:
                    observation = client.exchange({"observe": call["key"]}, "observed")[
                        "observation"
                    ]
                    if observation.get("connected") == endpoint:
                        break
                    assert time.monotonic() < deadline
                    time.sleep(0.01)
                client.exchange({"inspect": {"attachment": another}}, "refused")
                client.exchange({"release": endpoint})
        client.exchange("withdraw")
        print(
            "PASS simultaneous QSO isolation, native account and peer diagnostics, text forgery rejection and isolated socket loss",
            flush=True,
        )


def orderly_close():
    with setup() as (client, call, _, control, port):
        proposal = request_qso(client, call)
        endpoint = endpoint_id(proposal)
        with attach(client, proposal) as pcm:
            deadline = time.monotonic() + 3
            while True:
                record = client.exchange(
                    {"inspect": {"attachment": endpoint}}, "observed"
                )["observation"]
                if record.get("connected") == endpoint:
                    break
                assert time.monotonic() < deadline
                time.sleep(0.01)
            control.sendto(BYE, ("127.0.0.1", port + 1))
            pcm.settimeout(2)
            assert pcm.recv(4096) == b"", (
                "remote BYE must revoke PCM before any observation"
            )
            assert client.active(call["key"]) == call["generation"]
            client.exchange(
                {
                    "renew": {
                        "attachment": endpoint,
                        "expires": time.monotonic_ns() + 300_000_000_000,
                    }
                },
                "refused",
            )
            client.exchange({"release": dict(endpoint, sequence=0)}, "refused")
            report = client.exchange({"release": endpoint}, "observed")["observation"]
            assert (
                report["endpoint"] == endpoint
                and report["generation"] == call["generation"]
            )
            assert (
                "connected" not in report
                and "finish" not in report
                and "text" not in report
            )
            assert report["native"]["first_cause"] == 2 and report["native"][
                "state"
            ] in (2, 3)
            client.exchange({"release": endpoint}, "refused")
        client.exchange("withdraw")
        print(
            "PASS remote BYE retires PCM immediately and leaves one bounded endpoint-specific terminal receipt",
            flush=True,
        )


def run():
    orderly_close()
    denied_and_revoked()
    expired_matching_attach()
    simultaneous()
    with setup() as (client, call, audio, _, port):
        request_qso(client, dict(call, generation=call["generation"] + 1), False)
        proposal = request_qso(client, call)
        with attach(client, proposal) as pcm:
            request_qso(client, dict(call, endpoint=uid()), False)
            identity = endpoint_id(proposal)
            deadline = time.monotonic_ns() + 30_000_000_000
            for invalid, until in [
                (dict(identity, sequence=0), deadline),
                (dict(identity, endpoint=uid()), deadline),
                (identity, call["expires"]),
                (identity, time.monotonic_ns() + 601_000_000_000),
            ]:
                client.exchange(
                    {"renew": {"attachment": invalid, "expires": until}}, "refused"
                )
            extension = {"renew": {"attachment": identity, "expires": deadline}}
            client.exchange(extension)
            client.exchange(extension, "refused")
            exchange(proposal, pcm, audio, port, lease=deadline)
            print(
                "PASS endpoint-bound renewal and fresh PCM beyond the old grant",
                flush=True,
            )
            print(
                "PASS authorized real outbound native Direct QSO, negotiated PCM both directions, key and native delivery events",
                flush=True,
            )
            endpoint = endpoint_id(proposal)
            finite(client, proposal, True)
            client.exchange({"release": dict(endpoint, sequence=0)}, "refused")
            client.exchange({"release": endpoint})
            client.exchange({"release": endpoint}, "refused")
            client.exchange(
                {"renew": {"attachment": identity, "expires": deadline + 1}}, "refused"
            )
            assert client.active(call["key"]) == call["generation"]
        client.exchange("withdraw")
        print(
            "PASS stale release refused and account retained through explicit QSO withdrawal",
            flush=True,
        )

    with setup() as (client, call, audio, control, port):
        proposal = incoming(client, call, control, port)
        with attach(client, proposal) as pcm:
            exchange(proposal, pcm, audio, port)
            finite(client, proposal, False)
            print(
                "PASS authorized inbound Direct QSO, PCM both directions and explicit discard",
                flush=True,
            )
            client.exchange("withdraw")
            while trailing := pcm.recv(4096):
                assert trailing[8:64] == prefix(proposal, 4)[8:64]
                assert trailing[4] in (4, 6)


if __name__ == "__main__":
    run()
