"""Real local providers and a synthetic station, with no public account."""

import base64
import contextlib
import json
import os
import pwd
import socket
import struct
import subprocess
import sys
import time
import uuid
from pathlib import Path

from directory import Directory, guard


def uid():
    return str(uuid.uuid4())


def binding():
    return {"port": uid(), "account": uid(), "version": uid(), "label": 1}


def direct(port):
    value = json.loads(Path(__file__).with_name("direct.json").read_text())
    value["audio_port"] = port
    return value


def send(peer, body):
    data = json.dumps(body, separators=(",", ":")).encode()
    peer.sendall(struct.pack(">I", len(data)) + data)


def read(peer):
    size = struct.unpack(">I", peer.recv(4, socket.MSG_WAITALL))[0]
    assert 0 < size <= 65536
    return json.loads(peer.recv(size, socket.MSG_WAITALL))


class Station:
    def __enter__(self):
        self.peer, remote = socket.socketpair()
        self.peer.settimeout(10)
        with remote:
            self.proc = subprocess.Popen(
                [sys.argv[1], pwd.getpwuid(os.geteuid()).pw_name, sys.argv[2]],
                stdin=remote,
            )
        send(self.peer, {"versions": [1]})
        assert read(self.peer) == {"version": 1}
        self.worker = read(self.peer)["worker"]
        assert uuid.UUID(self.worker).version == 4
        self.station = uid()
        self.sequence = 0
        return self

    def __exit__(self, *_):
        self.peer.close()
        try:
            self.proc.wait(10)
        finally:
            if self.proc.poll() is None:
                self.proc.kill()
                self.proc.wait()

    def exchange(self, op, status="accepted", secret=None, proxy_secret=None):
        self.sequence += 1
        grant = {
            "station": self.station,
            "worker": self.worker,
            "sequence": self.sequence,
        }
        msg = {"request": {"grant": grant, "op": op}}
        if secret:
            msg["credential_b64"] = base64.b64encode(secret).decode()
        if proxy_secret:
            msg["proxy_credential_b64"] = base64.b64encode(proxy_secret).decode()
        send(self.peer, msg)
        result = read(self.peer)
        assert result["grant"] == grant
        if status:
            assert result["status"] == status, (
                op.keys() if isinstance(op, dict) else op,
                result["status"],
            )
        return result

    def begin(self, basis, attempt):
        self.exchange({"begin": {"basis": basis, "attempt": attempt}})
        self.attempt = attempt

    def row(self, key, role, settings, status="accepted", proxy_secret=None):
        row = {
            "key": key,
            "role": role,
            "attempt": self.attempt,
            "jitter": [40, 80, 240],
            "settings": settings,
        }
        self.exchange({"row": row}, status, b"fixture-writeonly", proxy_secret)

    def step(self, phase, status="accepted"):
        self.exchange({"step": {"phase": phase, "attempt": self.attempt}}, status)

    def active(self, key):
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            result = self.exchange({"observe": key}, "observed")["observation"]
            if result["fresh"] and result["registered"]:
                assert result["state"] == 2 and result["generation"] > 0
                return result["generation"]
            time.sleep(0.03)
        raise AssertionError("EchoLink profile did not register")


def local_pair():
    for _ in range(32):
        with contextlib.ExitStack() as reservation:
            audio = reservation.enter_context(socket.socket(type=socket.SOCK_DGRAM))
            control = reservation.enter_context(socket.socket(type=socket.SOCK_DGRAM))
            audio.bind(("127.0.0.1", 0))
            port = audio.getsockname()[1]
            if port == 65535:
                continue
            try:
                control.bind(("127.0.0.1", port + 1))
            except OSError:
                continue
            return port
    raise AssertionError("missing two adjacent ephemeral ports")


def watchdog():
    guard()
    with Directory() as directory:
        for address in (f"@echo-{uid()}", str(directory.events / "notify")):
            with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as notify:
                notify.bind("\0" + address[1:] if address.startswith("@") else address)
                notify.settimeout(2)
                os.environ["NOTIFY_SOCKET"] = address
                try:
                    with Station() as client:
                        client.begin(0, 1)
                        assert notify.recv(256) == b"READY=1\nWATCHDOG=1"
                        client.step(3)
                        assert notify.recv(256) == b"WATCHDOG=1"
                        client.step(4)
                        client.exchange("withdraw")
                finally:
                    del os.environ["NOTIFY_SOCKET"]
    print("PASS authenticated control drives systemd readiness and watchdog progress")


def select(client, key, source, directory=None):
    client.begin(0, 1)
    client.row(key, 1, source)
    if directory is not None:
        assert not (directory.events / "contact").exists()
        client.exchange({"observe": key}, "refused")
    for phase in (1, 2, 4):
        client.step(phase)
    return client.active(key)


def installed_smoke():
    """Exercise the optimized package's loader and startup/withdrawal only."""
    guard()
    with Directory() as directory:
        with Station() as client:
            assert select(client, binding(), direct(local_pair()), directory) > 0
            client.exchange("withdraw")
        assert client.proc.returncode == 0
        assert (directory.events / "logout-1").exists()
    print(
        "PASS extracted optimized worker registers and withdraws with signed providers"
    )


def run():
    guard()
    key = binding()
    port = local_pair()
    source = direct(port)
    with Directory() as directory:
        with Station() as client:
            before = select(client, key, source, directory)
            client.exchange({"observe": dict(key, label=2)}, "refused")
            client.exchange({"observe": dict(key, account=uid())}, "refused")
            print(
                "PASS dormant direct account, activation and exact registration observation"
            )
            client.begin(1, 2)
            client.row(key, 2, dict(source, transmit_gain_db=-3.0))
            client.row(key, 2, source, "refused")
            client.row(key, 3, source, "refused")
            client.step(1)
            client.step(1, "refused")
            client.step(2)
            client.step(2, "refused")
            client.step(3)
            client.step(2, "refused")
            client.step(4)
            assert client.active(key) == before
            client.exchange({"begin": {"basis": 1, "attempt": 2}}, "refused")
            client.begin(1, 3)
            client.row(key, 2, dict(source, receive_gain_db=-2.0))
            for phase in [1, 2, 4]:
                client.step(phase)
            assert client.active(key) == before
            print(
                "PASS live policy swap, reverse, replay refusal and finish retain generation"
            )
            client.exchange("withdraw")
        assert client.proc.returncode == 0
        assert (directory.events / "logout-1").exists()
    print("PASS real dynamic provider logout and release")


def replacement():
    key = binding()
    port = local_pair()
    source = direct(port)
    new = dict(key, version=uid(), label=2)
    with Directory(), Station() as client:
        select(client, key, source)
        for attempt, rollback in ((2, True), (3, False)):
            client.begin(1, attempt)
            client.step(2, "refused")
            client.row(key, 1, source, "refused")
            client.row(dict(key, account=uid()), 2, source, "refused")
            client.row(dict(key, label=2), 3, source, "refused")
            client.row(new, 4, source, "refused")
            client.row(key, 3, source)
            client.row(key, 4, source, "refused")
            client.row(key, 3, source, "refused")
            client.row(key, 2, source, "refused")
            client.row(new, 4, source)
            client.row(new, 4, source, "refused")
            client.active(key)
            client.exchange({"observe": new}, "refused")
            for phase in (1, 2):
                client.step(phase)
                for k in (new, key):
                    client.exchange({"observe": k}, "refused")
            if rollback:
                client.step(3)
            client.step(4)
            client.active(key if rollback else new)
            client.exchange({"observe": new if rollback else key}, "refused")
        client.begin(3, 4)
        client.row(new, 3, source)
        for phase in (1, 2, 4):
            client.step(phase)
        client.exchange({"observe": new}, "refused")
        client.exchange("withdraw")
    assert client.proc.returncode == 0
    print("PASS backup and replacement roles, same-port reversal, finish and removal")


def refuse_invalid():
    zero = str(uuid.UUID(int=0))
    key = binding()
    source = direct(local_pair())
    with Directory() as directory, Station() as client:
        client.attempt = 1
        client.row(key, 1, source, "refused")
        client.step(4, "refused")
        client.exchange({"begin": {"basis": 1, "attempt": 1}}, "refused")
        client.exchange({"begin": {"basis": 0, "attempt": 2**63}}, "refused")
        client.begin(0, 1)
        client.exchange({"begin": {"basis": 0, "attempt": 2}}, "refused")
        for field in key:
            client.row(
                dict(key, **{field: 0 if field == "label" else zero}),
                1,
                source,
                "refused",
            )
        client.row(key, 5, source, "refused")
        client.row(key, 1, source)
        client.row(key, 1, source, "refused")
        client.step(4)
        client.begin(0, 2)
        client.row(key, 1, source)
        client.step(3)
        client.step(1, "refused")
        client.step(3, "refused")
        client.row(key, 1, source, "refused")
        client.step(4)
        client.begin(0, 3)
        client.step(4)
        assert not (directory.events / "contact").exists()
        client.exchange("withdraw")
    assert client.proc.returncode == 0
    print("PASS invalid grants, role and identity boundaries, dormant cancellation")


def retire():
    key = binding()
    source = direct(local_pair())
    with Directory() as directory:
        with Station() as old:
            select(old, key, source)
            old.begin(1, 2)
            old.row(key, 3, source)
        assert old.proc.returncode != 0
        assert (directory.events / "logout-1").exists()
        with Station() as restarted:
            assert restarted.worker != old.worker
            restarted.exchange({"observe": key}, "refused")
            select(restarted, key, source)
            restarted.proc.kill()
            restarted.proc.wait()
        with Station() as fresh:
            assert fresh.worker != restarted.worker
            fresh.exchange({"observe": key}, "refused")
            select(fresh, key, source)
            fresh.exchange("withdraw")
        assert fresh.proc.returncode == 0
    print(
        "PASS disconnect drain, fresh worker after SIGKILL, no implicit re-registration"
    )
    for fault in ("station", "worker", "sequence", "nil", "private", "unsupported"):
        with Station() as client:
            client.begin(0, 1)
            grant = {"station": client.station, "worker": client.worker, "sequence": 2}
            if fault in ("station", "worker"):
                grant[fault] = uid()
            if fault == "sequence":
                grant["sequence"] = 1
            if fault == "nil":
                grant["station"] = str(uuid.UUID(int=0))
            op = "withdraw" if fault != "unsupported" else "dial"
            msg = {"request": {"grant": grant, "op": op}}
            if fault == "private":
                msg["credential_b64"] = "YQ=="
            send(client.peer, msg)
            assert not client.peer.recv(1)
        assert client.proc.returncode != 0
    print("PASS stale grants, excess authority and unsupported operations refused")


if __name__ == "__main__":
    if sys.argv[3:] == ["--package-smoke"]:
        installed_smoke()
    else:
        assert not sys.argv[3:]
        run()
        replacement()
        refuse_invalid()
        retire()
        watchdog()
