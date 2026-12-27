"""Plays a session back to pomme that vanilla's recorder wrote down (README.md).

    replay.py SESSION VERSION OUT [CLIENT [CLIENT FLAGS]]

SESSION is the recorder's log, VERSION the one it was recorded on. Every
scenario's trace goes to OUT, which is made, and with them world.log: where
everyone was after each tick, as the recorder's log has it too. CLIENT is a
test-harness build, target/debug/pomme-client by default.

This is the server: it says what the recorder heard, whatever the client
answers. A line of the log that is no packet (the end of a tick, a key, a
scenario's start) is written to OUT/script.txt, and a ping whose id is the
line's number stands for it among the packets, so that the client handles
exactly the same between two ticks as vanilla did.
"""

import json
import os
import socket
import struct
import subprocess
import sys
import threading
from pathlib import Path

DATA = Path(__file__).parents[3] / "pomme-protocol/src/data"
FIRST_LINE = 0x5000_0000
# What the recorder says for whoever compares: its server's commands, and where
# the player and everyone else were after a tick.
NOTES = ("#", "S", "e")
# The recorder's player: the session is full of its name and id.
PLAYER = "Player0"


def varint(value):
    out = bytearray()
    while value > 0x7F:
        out.append(value & 0x7F | 0x80)
        value >>= 7
    out.append(value)
    return bytes(out)


def framed(body):
    return varint(len(body)) + body


class Client:
    """One connection of the client's."""

    def __init__(self, connection):
        self.socket = connection
        self.file = connection.makefile("rb")

    def varint(self):
        value = shift = 0
        while True:
            byte = self.file.read(1)
            if not byte:
                raise EOFError
            value |= (byte[0] & 0x7F) << shift
            if byte[0] < 0x80:
                return value
            shift += 7

    def frame(self):
        return self.file.read(self.varint())

    def send(self, body):
        self.socket.sendall(framed(body))


class Session:
    def __init__(self, log, version, out):
        names = json.loads((DATA / f"protocol-{version}.json").read_text())
        self.version, self.protocol = version, names["protocol"]

        def number(phase, side, name):
            return names[phase][f"{side}bound"].index(name)

        self.compression = number("login", "client", "login_compression")
        self.login_done = number("login", "server", "login_acknowledged")
        self.configured = number("configuration", "client", "finish_configuration")
        self.configured_too = number("configuration", "server", "finish_configuration")
        self.start_over = number("game", "client", "start_configuration")
        self.starts_over = number("game", "server", "configuration_acknowledged")
        ping = varint(number("game", "client", "ping"))
        self.login = []
        # What comes after it, each frame with its phase.
        self.frames = []
        script = []
        # What happened while it was configured comes once the game goes on.
        held = []
        for line in Path(log).read_text().splitlines():
            kind, _, rest = line.partition(" ")
            if kind == "L":
                self.login.append(bytes.fromhex(rest))
            elif kind in ("C", "G"):
                self.frames.append((kind, bytes.fromhex(rest)))
            elif kind not in NOTES:
                held.append(("G", ping + struct.pack(">i", FIRST_LINE + len(script))))
                script.append(line)
            if self.frames and self.frames[-1][0] == "G" and self.frames[-1][1][0] != self.start_over:
                self.frames += held
                held.clear()
        (out / "script.txt").write_text("\n".join(script) + "\n")

    def serve(self, client):
        handshake = client.frame()
        if handshake[-1] == 1:
            self.status(client)
            return
        heard = {self.login_done: threading.Event()}
        client.frame()  # hello
        for frame in self.login:
            # The recorder kept them as they were before compression.
            if frame[0] != self.compression:
                client.send(frame)
        threading.Thread(target=self.listen, args=(client, heard), daemon=True).start()
        heard[self.login_done].wait()
        del heard[self.login_done]
        ends = {("C", self.configured): self.configured_too, ("G", self.start_over): self.starts_over}
        chunk = bytearray()
        for phase, frame in self.frames:
            chunk += framed(frame)
            answer = ends.get((phase, frame[0]))
            if answer is not None:
                # The client changes phase and says so.
                heard[answer] = threading.Event()
            if answer is not None or len(chunk) > 1 << 16:
                client.socket.sendall(chunk)
                chunk.clear()
            if answer is not None:
                heard[answer].wait()
                del heard[answer]
        client.socket.sendall(chunk)

    def status(self, client):
        client.frame()
        version = {"name": self.version, "protocol": self.protocol}
        text = json.dumps({"version": version, "description": ""}).encode()
        client.send(b"\0" + varint(len(text)) + text)
        client.send(client.frame())  # the same ping back

    def listen(self, client, heard):
        """Hears everything the client says, but heeds only the ends of
        phases."""
        try:
            while True:
                event = heard.get(client.frame()[0])
                if event:
                    event.set()
        except (EOFError, OSError):
            pass

    def accept(self, server):
        while True:
            connection, _ = server.accept()
            connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            threading.Thread(target=self.quietly, args=(connection,), daemon=True).start()

    def quietly(self, connection):
        try:
            self.serve(Client(connection))
        except (EOFError, OSError, IndexError):
            pass


def main(log, version, out, client="target/debug/pomme-client", *flags):
    out = Path(out).absolute()
    out.mkdir(parents=True, exist_ok=True)
    session = Session(log, version, out)
    server = socket.create_server(("127.0.0.1", 0))
    threading.Thread(target=session.accept, args=(server,), daemon=True).start()
    # The harness wants a script; the session ends the client.
    waits = out / "waits.toml"
    waits.write_text("[[step]]\nwait_ms = 86400000\n")
    command = [client, *flags, "--version", version, "--username", PLAYER]
    command += ["--quick-access-multiplayer", f"127.0.0.1:{server.getsockname()[1]}"]
    command += ["--game-dir", str(out / "game"), "--harness-script", str(waits), "--harness-out", str(out)]
    env = dict(os.environ, POMME_REPLAY=str(out), POMME_BACKGROUND="1")
    with open(out / "client.log", "w") as log:
        code = subprocess.run(command, env=env, stdout=log, stderr=log).returncode
    print("played back" if code == 0 else f"FAILED ({code}), see {out / 'client.log'}")
    return code


if __name__ == "__main__":
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    sys.exit(main(*sys.argv[1:]))
