"""Pair the standalone Product callback tests with a real supervised worker."""

import os
import pwd
import select
import socket
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path

from directory import Directory, guard
from qso import BYE, DIRECT_TONE, SDES, decoded_signal
from worker import local_pair


def run(binary, station):
    guard()
    with (
        Directory() as simulator,
        socket.socket(type=socket.SOCK_DGRAM) as audio,
        socket.socket(type=socket.SOCK_DGRAM) as control,
        socket.socket(type=socket.SOCK_DGRAM) as second,
    ):
        port = local_pair()
        control.bind(("127.0.0.2", 5199))
        audio.bind(("127.0.0.2", 5198))
        second.bind(("127.0.0.4", 5199))
        witness = threading.Event()
        stop = threading.Event()
        messages = []
        count = []
        request = simulator.events / "station-ready"

        def peer():
            next_call = None
            sent_bye = False
            while not stop.is_set():
                if not sent_bye and (simulator.events / "station-bye").exists():
                    control.sendto(BYE, ("127.0.0.1", port + 1))
                    sent_bye = True
                if len(count) == 2 and request.exists():
                    # Use a new turn after the previous Direct media stream has
                    # gone idle. Do not replay RTP inside its receive window.
                    now = time.monotonic()
                    if next_call is None:
                        next_call = now + 2.1
                    elif now >= next_call:
                        control.sendto(SDES, ("127.0.0.1", port + 1))
                        next_call = now + 0.15
                for sock in select.select([audio, control, second], [], [], 0.05)[0]:
                    packet, source = sock.recvfrom(2048)
                    if (
                        sock in (control, second)
                        and source == ("127.0.0.1", port + 1)
                        and b"K1ABC-R" in packet
                        and packet.startswith(b"\xc0\xc9")
                    ):
                        if sock is second:
                            witness.set()
                            sock.sendto(SDES.replace(b"N0CALL", b"N0TEST"), source)
                        else:
                            sock.sendto(SDES, source)
                    elif (
                        sock is audio
                        and b"literal *1#" in packet
                        and source == ("127.0.0.1", port)
                    ):
                        messages.append(True)
                        audio.sendto(packet.replace(b"K1ABC-R", b"N0CALL"), source)
                    elif (
                        sock is audio
                        and source == ("127.0.0.1", port)
                        and len(packet) == 144
                        and packet[0] == 0xC0
                        and packet[1] & 127 == 3
                    ):
                        assert decoded_signal(packet[12:])
                        count.append(True)
                        for seq in range(1, 4):
                            audio.sendto(
                                struct.pack("!BBHII", 0xC0, 3, seq, seq * 640, 0)
                                + DIRECT_TONE * 4,
                                source,
                            )

        listener = threading.Thread(target=peer)
        listener.start()
        env = dict(
            os.environ,
            RPTADV_TEST_ECHO_WORKER=str(binary.resolve()),
            RPTADV_TEST_AUDIO_PORT=str(port),
            RPTADV_TEST_USER=pwd.getpwuid(os.getuid()).pw_name,
            TMPDIR=min(
                os.path.relpath(simulator.events), str(simulator.events), key=len
            ),
        )
        try:
            result = subprocess.run(
                [
                    station,
                    "adopted_direct_peer_survives_only_its_selected_owner",
                    "--nocapture",
                ],
                check=True,
                env=env,
                timeout=40,
                text=True,
                stdout=subprocess.PIPE,
            )
            assert "1 passed; 0 failed" in result.stdout
        finally:
            stop.set()
            listener.join(1)
        assert witness.is_set()
        assert len(messages) == 3
        assert len(count) == 3 and (simulator.events / "logout-1").exists()
        print(
            "PASS Product callbacks, worker loss, fresh rejoin, stale rejection, concurrent QSO, source-bound admission, remote BYE cause, separate abrupt-loss counters and three bidirectional GSM and literal text witnesses"
        )


if __name__ == "__main__":
    run(Path(sys.argv[1]), Path(sys.argv[2]))
