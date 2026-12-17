"""Original managed_direct_echo.py synthetic directory for a direct account."""

import os
import socket
import tempfile
import threading
from pathlib import Path


def guard():
    # Independently guard standalone invocation of this peer before opening fixed ports.
    parent = os.environ["RPTADV_TEST_PARENT_NETNS"]
    if (
        not parent.startswith("net:[")
        or not parent.endswith("]")
        or os.readlink("/proc/self/ns/net") == parent
    ):
        raise RuntimeError("private network namespace required")
    interfaces = Path("/proc/net/dev").read_text().splitlines()[2:]
    if [line.split(":", 1)[0].strip() for line in interfaces] != ["lo"]:
        raise RuntimeError("loopback-only network namespace required")


def field(connection):
    data = bytearray()
    while len(data) <= 4096:
        part = connection.recv(1)
        if part == b"\r":
            return bytes(data)
        if not part:
            break
        data.extend(part)
    raise ValueError("incomplete directory field")


def handle_directory(listener, events, boot):
    stream, _ = listener.accept()
    with stream:
        (events / "contact").touch()
        stream.settimeout(2)
        first = field(stream)
        if first in (b"F0", b"Fmanaged"):
            assert (events / f"login-{boot}").exists(), "snapshot before registration"
            stream.sendall(
                b"@@@\n2:managed\nN0CALL\nFixture\n123456\n127.0.0.2\nN0TEST\nSecond\n654321\n127.0.0.4\n+++\n"
            )
            if first == b"Fmanaged":
                (events / f"fresh-{boot}").touch()
            return False
        if first != b"lK1ABC-R\xac\xacfixture-writeonly":
            raise ValueError("unexpected directory identity or credential")
        status = field(stream)
        field(stream)  # station description
        logout = status == b"OFF-V3.40"
        if not logout:
            assert status.startswith(b"ONLINE"), "unexpected registration status"
            field(stream)  # email
        stream.sendall(b"OK")
        (events / f"{'logout' if logout else 'login'}-{boot}").touch()
        return logout


class Directory:
    def __enter__(self):
        guard()
        self.temp = tempfile.TemporaryDirectory()
        self.events = Path(self.temp.name)
        self.socket = socket.socket()
        self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.socket.bind(("127.0.0.3", 5200))
        self.socket.listen()
        self.socket.settimeout(0.1)
        self.stopped = threading.Event()
        self.error = None
        self.thread = threading.Thread(target=self.run)
        self.thread.start()
        return self

    def run(self):
        boot = 1
        while not self.stopped.is_set():
            try:
                if handle_directory(self.socket, self.events, boot):
                    boot += 1
            except TimeoutError:
                continue
            except (ValueError, OSError, AssertionError) as error:
                self.error = error
                break

    def __exit__(self, *_):
        self.stopped.set()
        self.thread.join(4)
        self.socket.close()
        self.temp.cleanup()
        assert not self.thread.is_alive()
        if self.error:
            raise self.error
