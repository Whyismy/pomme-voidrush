"""Compares a session replay.py played back with vanilla's own (README.md).

    compare.py SESSION OUT [SCENARIO...]

SESSION is the recorder's log, with its traces beside it, and OUT what
replay.py made of it. Shows the first tick a scenario's packets or player part
ways in, then the first in which anybody else did, on the way to a scenario as
well, and ends with 1 if there is any.
"""

import struct
import sys
from itertools import zip_longest
from pathlib import Path

# These answer the network, not the player.
SKIPPED = {
    "chat_ack",
    "chat_command",
    "chat_session_update",
    "chunk_batch_received",
    "custom_payload",
    "keep_alive",
    "pong",
}


def values(line):
    """Its words, numbers as such: Java writes them in another way.

    Some angles even end in another digit, so those are rounded to a float.
    """
    out, angles = [], 0
    for word in line.split():
        try:
            number = float(word)
        except ValueError:
            out.append(word)
            angles = {"look": 2, "yaw": 1}.get(word, 0)
            continue
        if angles > 0:
            number = struct.unpack("f", struct.pack("f", number))[0]
        out.append(number)
        angles -= 1
    return out


def trace(path, has_ids):
    """What was sent in each tick and where the player was after it."""
    ticks, sent = [], []
    for line in path.read_text(encoding="utf-8").splitlines():
        kind, rest = line.split(" ", 1)
        if kind == "S":
            ticks.append((sent, rest))
            sent = []
            continue
        name, _, body = rest.partition(" ")
        if name in SKIPPED or name == "client_tick_end":
            continue
        # Vanilla's packets begin with their id.
        sent.append(f"{name} {body[2:] if has_ids else body}")
    return ticks


def world(path):
    """Where everybody was after each tick, and the scenario it belongs to."""
    ticks, scenario, tick, begin = [], None, None, 0
    for line in path.open(encoding="utf-8"):
        kind, _, rest = line.rstrip("\n").partition(" ")
        if kind == "T":
            tick = {}
            ticks.append([scenario, len(ticks) - begin, tick])
        elif kind == "S" and tick is not None:
            tick["player"] = rest
        elif kind == "e" and tick is not None:
            who, _, where = rest.partition(" ")
            tick[who] = where
        elif kind == "B":
            # What came since the last one prepared this one.
            scenario = rest.split()[0]
            while begin < len(ticks):
                ticks[begin][:2] = scenario, begin - len(ticks)
                begin += 1
        elif kind == "E":
            scenario = None
            begin = len(ticks)
    return ticks


def show(tick, what, vanilla, pomme):
    print(f"  tick {tick} {what}\n    vanilla {vanilla}\n    pomme   {pomme}")


def compare_trace(name, vanilla, pomme):
    nothing = ([], "none")
    for tick, (v, p) in enumerate(zip_longest(vanilla, pomme, fillvalue=nothing)):
        if v[0] != p[0] or values(v[1]) != values(p[1]):
            print(name)
            for a, b in zip_longest(v[0], p[0], fillvalue="nothing"):
                if a != b:
                    show(tick, "sent", a, b)
            if values(v[1]) != values(p[1]):
                show(tick, "player", v[1], p[1])
            return False
    return True


def compare_world(vanilla, pomme, scenarios):
    # The loading screen's ticks aren't the same number.
    shared = min(len(vanilla), len(pomme))
    differ = set()
    for v, p in zip(vanilla[-shared:], pomme[-shared:]):
        scenario, tick, everybody = v
        if scenario in differ or scenarios and scenario not in scenarios:
            continue
        for who in {**everybody, **p[2]}:
            a, b = everybody.get(who, "gone"), p[2].get(who, "gone")
            if values(a) != values(b):
                differ.add(scenario)
                print(scenario, "in the world")
                show(tick, who, a, b)
                break
    return differ


def main():
    session, out, scenarios = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3:]
    names = scenarios or sorted(path.stem for path in session.parent.glob("*.txt"))
    differ = set()
    for name in names:
        mine = out / f"{name}.txt"
        ticks = trace(mine, False) if mine.exists() else []
        if not compare_trace(name, trace(session.with_name(f"{name}.txt"), True), ticks):
            differ.add(name)
    everywhere = compare_world(world(session), world(out / "world.log"), scenarios)
    print(f"{len(names)} scenarios: {len(differ)} differ, {len(everywhere)} in the world")
    sys.exit(bool(differ or everywhere))


if __name__ == "__main__":
    main()
