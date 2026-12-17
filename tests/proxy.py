"""Standard Proxy with independent fixture credentials, no host networking."""

import hashlib
import socket
import struct
from concurrent.futures import ThreadPoolExecutor
from queue import Queue
from threading import Event, Lock
from time import monotonic, monotonic_ns

from qso import SDES, attach, endpoint_id, exchange, request_qso
from worker import Station, binding, direct, guard, uid

PROXY_SECRET = b"proxy-fixture-only"
DIRECTORY_SECRET = b"fixture-writeonly"
NONCE = b"12345678"


def send(connection, kind, body):
    connection.sendall(struct.pack("<B4xI", kind, len(body)) + body)


class Media:
    def __init__(self):
        self.audio = Queue()
        self.ready = Event()
        self.sending = Lock()
        self.peer = None

    def sendto(self, payload, source):
        assert source == ("127.0.0.1", 5198)
        self.send(5, payload)

    def send(self, kind, payload):
        with self.sending:
            self.peer.sendall(
                struct.pack("<B4sI", kind, b"\x7f\x00\x00\x02", len(payload)) + payload
            )

    def information(self, label):
        deadline = monotonic() + 3
        while True:
            packet = self.audio.get(timeout=max(0, deadline - monotonic()))
            if packet == b"oNDATA\r" + label + b"\0":
                return

    def recvfrom(self, maximum):
        payload = self.audio.get(timeout=3)
        assert len(payload) <= maximum
        return payload, ("127.0.0.1", 5198)


DIRECTORY = b"@@@\n1\nN0CALL\nPeer\n123456\n127.0.0.2\n+++\n"


def serve(listener, finished, callsign, media):
    listener.settimeout(8)
    peer, _ = listener.accept()
    with peer:
        peer.settimeout(8)
        peer.sendall(NONCE)
        expected = (
            callsign.encode()
            + b"\n"
            + hashlib.md5(PROXY_SECRET.upper() + NONCE, usedforsecurity=False).digest()
        )
        assert peer.recv(len(expected), socket.MSG_WAITALL) == expected
        media.peer = peer
        media.ready.set()
        awaiting = 1
        seen_login = False
        while not finished.is_set():
            header = peer.recv(9, socket.MSG_WAITALL)
            if not header:
                return
            assert len(header) == 9
            kind, address, length = struct.unpack("<B4sI", header)
            assert length <= 65536
            payload = peer.recv(length, socket.MSG_WAITALL)
            if kind == 5:
                assert address == b"\x7f\x00\x00\x02"
                media.audio.put(payload)
                continue
            if kind == 6:
                if callsign.encode() in payload and payload.startswith(b"\xc0\xc9"):
                    media.send(6, SDES)
                continue
            assert kind == awaiting
            with media.sending:
                if kind == 1:
                    assert not payload
                    send(peer, 4, bytes(4))
                    awaiting = 2
                elif kind == 2:
                    response = DIRECTORY
                    if b"OFF-V3.40" in payload or not seen_login:
                        assert (
                            DIRECTORY_SECRET in payload and PROXY_SECRET not in payload
                        )
                        seen_login = True
                        response = b"OK"
                    send(peer, 2, response)
                    awaiting = 3
                else:
                    assert not payload
                    send(peer, 3, b"")
                    awaiting = 1


def run():
    guard()
    key = dict(binding(), proxy_credential_version=uid())
    settings = direct(5198)
    settings["status_message"] = "Initial Proxy information"
    finished = Event()
    media = Media()
    with socket.socket() as listener, ThreadPoolExecutor(max_workers=1) as pool:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        settings["proxy"] = {"host": "127.0.0.1", "port": listener.getsockname()[1]}
        server = pool.submit(serve, listener, finished, settings["callsign"], media)
        try:
            with Station() as client:
                client.begin(0, 1)
                client.row(key, 1, settings, proxy_secret=PROXY_SECRET)
                client.exchange({"observe": key}, "refused")
                for phase in (1, 2, 4):
                    client.step(phase)
                generation = client.active(key)
                assert media.ready.is_set()
                observation = client.exchange({"observe": key}, "observed")[
                    "observation"
                ]
                assert observation["native"]["transport"] == 1
                client.exchange(
                    {"observe": dict(key, proxy_credential_version=uid())}, "refused"
                )
                call = {
                    "key": key,
                    "generation": generation,
                    "remote": 123456,
                    "endpoint": uid(),
                    "inbound": False,
                    "expires": monotonic_ns() + 9_000_000_000,
                }
                proposal = request_qso(client, call)
                with attach(client, proposal) as pcm:
                    media.information(b"Initial Proxy information")
                    exchange(proposal, pcm, media, 5198)
                    client.begin(1, 2)
                    client.row(
                        dict(key, proxy_credential_version=uid()),
                        2,
                        settings,
                        status="refused",
                        proxy_secret=PROXY_SECRET,
                    )
                    client.row(
                        key,
                        2,
                        dict(settings, status_message="New Proxy information"),
                        proxy_secret=PROXY_SECRET,
                    )
                    client.step(1)
                    media.information(b"New Proxy information")
                    client.step(2)
                    client.step(3)
                    media.information(b"Initial Proxy information")
                    client.step(4)
                    assert client.active(key) == generation
                    observation = client.exchange({"observe": key}, "observed")[
                        "observation"
                    ]
                    assert observation["connected"] == endpoint_id(proposal)
                    client.exchange("withdraw")
        finally:
            finished.set()
        server.result()
    print(
        "PASS native Proxy credentials, bidirectional QSO, same-session policy commit and inverse"
    )


if __name__ == "__main__":
    run()
