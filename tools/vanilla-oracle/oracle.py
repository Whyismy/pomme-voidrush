"""Has the real game's own code check the client's, for one version of it.

oracle.py VERSION packets                 vanilla reads all the client sends
oracle.py VERSION RECORDING [CASES SEED]  vanilla is played, for the client's
                                          tests to do the same; a RECORDING is
                                          menus, screens, creative, commands
                                          or chat
oracle.py samples                         cuts what those tests come with from
                                          the recordings
oracle.py hashes                          and what the hashes of components are
                                          tested with from the packets' stacks

README.md says more. Everything it makes is in target/vanilla-oracle/VERSION.
"""

import collections
import gzip
import json
import os
import pathlib
import re
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = ROOT / "target" / "vanilla-oracle"
PROTOCOLS = {"1.21.11": 774, "26.1": 775, "26.2": 776, "26.3": 777}
# Those the client's tests have samples of.
SAMPLED = ["1.21.11", "26.2", "26.3"]
RECORDERS = {
    "menus": "MenuOracle",
    "screens": "ScreenOracle",
    "creative": "CreativeOracle",
    "commands": "SuggestOracle",
    "chat": "ChatOracle",
}


def java(tool):
    home = os.environ.get("JAVA_HOME")
    return str(pathlib.Path(home) / "bin" / tool) if home else tool


def minecraft():
    """The folder of Mojang's launcher, which the game is taken from."""
    if named := os.environ.get("MINECRAFT_DIR"):
        return pathlib.Path(named)
    if sys.platform == "win32":
        return pathlib.Path(os.environ["APPDATA"]) / ".minecraft"
    if sys.platform == "darwin":
        return pathlib.Path.home() / "Library/Application Support/minecraft"
    return pathlib.Path.home() / ".minecraft"


def is_wanted(library):
    """Whether this system's game has it."""
    system = {"win32": "windows", "darwin": "osx"}.get(sys.platform, "linux")
    wanted = "rules" not in library
    for rule in library.get("rules", []):
        named = rule.get("os", {})
        if named.get("name", system) == system and named.get("arch") != "x86":
            wanted = rule["action"] == "allow"
    return wanted


def class_path(version):
    """The client and its libraries. Up to 1.21.11 only a client that was given
    Mojang's names will do, which the launcher has none of."""
    if named := os.environ.get("ORACLE_CLASS_PATH"):
        return named
    game = minecraft()
    folder = game / "versions" / version
    described = json.loads((folder / f"{version}.json").read_text("utf-8"))
    jar = folder / f"{version}.jar"
    libraries = [
        game / "libraries" / library["downloads"]["artifact"]["path"]
        for library in described["libraries"]
        if is_wanted(library) and "artifact" in library.get("downloads", {})
    ]
    if missing := [path for path in [jar, *libraries] if not path.exists()]:
        sys.exit(f"no {missing[0]}: start {version} once in Mojang's launcher")
    return os.pathsep.join(path.as_posix() for path in [jar, *libraries])


def run_java(tool, paths, *arguments):
    """With the class path in a file, as it is too long for a command line."""
    options = ["-cp", f'"{paths}"']
    if tool == "java":
        options += [
            "-Xmx3G",
            "-Djava.awt.headless=true",
            "--sun-misc-unsafe-memory-access=allow",
            "--enable-native-access=ALL-UNNAMED",
        ]
    listed = pathlib.Path("java.args")
    listed.write_text("\n".join(options), "utf-8")
    subprocess.run([java(tool), f"@{listed}", *map(str, arguments)], check=True)


def build(version):
    """Compiles the recorders for `version`; gives the class path to run them."""
    folder = OUT / version
    for name in ["generator", "stand-ins", "classes"]:
        (folder / name).mkdir(parents=True, exist_ok=True)
    os.chdir(folder)
    paths = class_path(version)
    run_java("javac", paths, "-nowarn", "-d", "generator", HERE / "GenStubs.java")
    with_generator = os.pathsep.join([paths, "generator"])
    run_java("java", with_generator, "GenStubs", "stand-ins", "client")
    sources = [HERE / f"{name}.java" for name in [*RECORDERS.values(), "PacketCheck"]]
    sources += pathlib.Path("stand-ins").glob("*.java")
    quiet = ["-nowarn", "-XDignore.symbol.file"]
    run_java("javac", paths, *quiet, "-d", "classes", *sources)
    return os.pathsep.join([paths, "classes"])


def record(version, kind, cases="4000", seed="1"):
    paths = build(version)
    run_java("java", paths, RECORDERS[kind], f"{kind}.txt", cases, seed)
    print(OUT / version / f"{kind}.txt")


def packets(version):
    paths = build(version)
    run_java("java", paths, "PacketCheck", "stacks", HERE / "stacks.txt", "sent.txt")
    run_java("java", paths, "PacketCheck", "forms", "sent.txt", "forms.txt")
    ours = {
        "POMME_PROTOCOL": str(PROTOCOLS[version]),
        "POMME_IN": str(OUT / version / "sent.txt"),
        "POMME_OUT": str(OUT / version / "received.txt"),
    }
    test = ["cargo", "test", "-q", "-p", "pomme-client", "--lib"]
    test += ["write_outbound_corpus", "--", "--ignored"]
    subprocess.run(test, cwd=ROOT, env=os.environ | ours, check=True)
    files = ["sent.txt", "received.txt", "report.txt"]
    run_java("java", paths, "PacketCheck", "check", *files)
    print(OUT / version / "report.txt")


class Wire:
    """Reads what the server sent."""

    def __init__(self, frame):
        self.bytes, self.at = frame, 0

    def take(self, count):
        self.at += count
        return self.bytes[self.at - count : self.at]

    def number(self, count):
        return int.from_bytes(self.take(count), "big")

    def varint(self):
        value = shift = 0
        while True:
            byte = self.number(1)
            value |= (byte & 127) << shift
            shift += 7
            if byte < 128:
                return value

    def text(self):
        return self.take(self.varint()).decode()

    def skip_nbt(self, kind=None):
        kind = self.number(1) if kind is None else kind
        if kind <= 6:
            self.take([0, 1, 2, 4, 8, 4, 8][kind])
        elif kind == 8:
            self.take(self.number(2))
        elif kind == 9:
            inner = self.number(1)
            for _ in range(self.number(4)):
                self.skip_nbt(inner)
        elif kind == 10:
            while inner := self.number(1):
                self.take(self.number(2))
                self.skip_nbt(inner)
        else:
            self.take(self.number(4) * {7: 1, 11: 4, 12: 8}[kind])

    def registry(self):
        """The packet's id, the registry of a `registry_data` and its entries."""
        packet, registry, entries = self.varint(), self.text(), []
        for _ in range(self.varint()):
            entries.append(self.text())
            if self.number(1):
                self.skip_nbt()
        return packet, registry, entries


def varint(value):
    out = b""
    while value > 127:
        out += bytes([value & 127 | 128])
        value >>= 7
    return out + bytes([value])


def names_only(line):
    """A `configuration` line whose entries have no more than their names."""
    phase, name, frame = line.split(" ")
    if name == "update_tags":
        return line
    text = lambda value: varint(len(value.encode())) + value.encode()
    packet, registry, entries = Wire(bytes.fromhex(frame)).registry()
    out = varint(packet) + text(registry) + varint(len(entries))
    out += b"".join(text(entry) + b"\0" for entry in entries)
    return f"{phase} {name} {out.hex()}"


def split(version, kind, word):
    """The head of a recording, and what each `word` in it begins."""
    recording = (OUT / version / f"{kind}.txt").read_text("utf-8")
    head, *parts = recording.rstrip("\n").split(f"\n{word} ")
    return head.split("\n"), parts


def write_sample(folder, version, head, word, parts):
    text = "\n".join(head) + "".join(f"\n{word} {part}" for part in parts) + "\n"
    path = ROOT / "pomme-client/src/net" / folder / f"{version}.txt.gz"
    path.write_bytes(gzip.compress(text.encode(), 9, mtime=0))
    print(path, path.stat().st_size)


def cut_menus(version):
    """Some of every kind of menu, by the clicks in them, and of the creative
    inventory."""
    unused = "worldgen/biome chat_type dimension_type dialog test_environment"
    unused += " test_instance timeline world_clock"
    unused = {f"minecraft:{name}" for name in unused.split()}
    head, clicked = split(version, "menus", "menu")
    kept = []
    for menus in [clicked, split(version, "screens", "menu")[1]]:
        seen = collections.Counter()
        for menu in menus:
            name, clicks = menu.split(" ", 1)[0], menu.count("\nclick ")
            if clicks and seen[name] < 40:
                seen[name] += clicks
                kept.append(menu)
    kept += split(version, "creative", "menu")[1][:60]
    head = [line for line in head if line.split(" ")[1] not in unused]
    write_sample("menu-clicks", version, head, "menu", kept)


def cut_commands(version):
    head, parts = split(version, "commands", "knows")
    head = [
        names_only(line) if line.startswith("configuration ") else line
        for line in head
    ]
    write_sample("typed-commands", version, head, "knows", parts[:40])


def cut_chat(version):
    head, parts = split(version, "chat", "login")
    write_sample("signed-chat", version, head, "login", parts[:12])


def samples():
    for version in SAMPLED:
        cut_menus(version)
        cut_commands(version)
    for version in PROTOCOLS:
        cut_chat(version)


def registry_names(version):
    """The names in each registry, the game's own and those the server sent."""
    data = ROOT / f"pomme-protocol/src/data/registries-{version}.json"
    names = {
        registry: [f"minecraft:{name}" for name in entries]
        for registry, entries in json.loads(data.read_text("utf-8"))["registries"].items()
    }
    for line in (OUT / version / "sent.txt").read_text("utf-8").splitlines():
        phase, _, frame = line.split(" ", 2)
        if phase == "configuration":
            _, registry, entries = Wire(bytes.fromhex(frame)).registry()
            names[registry.removeprefix("minecraft:")] = entries
    return names


def forms(version):
    """Each component of the stacks that were sent: its name, its bytes, its hash
    and the form it is saved in. Vanilla keeps a stack's components in another
    order every time it runs, so they are sorted."""
    lines = (OUT / version / "forms.txt").read_text("utf-8").rstrip("\n").split("\n")
    return sorted(
        [name, value.strip("-"), int(hashed), saved]
        for name, value, hashed, saved in (line.split("\t") for line in lines)
    )


def without_repeats(components, later):
    """What says no more is left out: more than a few of the same kind, and what
    a later version has byte for byte the same."""
    seen, kept = collections.Counter(), []
    for component in components:
        name = component[0]
        seen[name] += 1
        most = 3 if name in ["item_name", "item_model"] else 40
        if seen[name] <= most and tuple(component[:3]) not in later:
            kept.append(component)
    later.update(tuple(component[:3]) for component in components)
    return kept


def hashes():
    """Cuts `component-hashes.json`; forms.json beside it has them all, for
    `POMME_FORMS`."""
    all_names = {version: registry_names(version) for version in SAMPLED}
    all_forms = {version: forms(version) for version in SAMPLED}

    def described(names, components):
        return {
            str(PROTOCOLS[version]): {
                "names": names(version),
                "components": components[version],
            }
            for version in SAMPLED
        }

    numbered = lambda names: {str(id): name for id, name in enumerate(names)}
    whole = OUT / "forms.json"
    every = lambda version: {
        registry: numbered(names) for registry, names in all_names[version].items()
    }
    whole.write_text(json.dumps({"versions": described(every, all_forms)}), "utf-8")

    # The test says which names it needs.
    env = os.environ | {"POMME_FORMS": str(whole), "POMME_ASKED": "1"}
    test = ["cargo", "test", "-q", "-p", "pomme-protocol", "components_hash"]
    test += ["--", "--nocapture"]
    said = subprocess.run(test, cwd=ROOT, env=env, check=True, stdout=subprocess.PIPE)
    asked = set(re.findall(r"asked\t(\S+)\t(\d+)", said.stdout.decode()))
    needed = lambda version: {
        registry: ids
        for registry, names in sorted(all_names[version].items())
        if (ids := {i: name for i, name in numbered(names).items() if (registry, i) in asked})
    }
    later = set()
    kept = {
        version: without_repeats(all_forms[version], later)
        for version in reversed(SAMPLED)
    }
    dump = lambda value: json.dumps(value, ensure_ascii=False)
    versions = []
    for protocol, version in described(needed, kept).items():
        names = ",\n".join(f"  {dump(k)}: {dump(v)}" for k, v in version["names"].items())
        components = ",\n".join(f"  {dump(c)}" for c in version["components"])
        versions.append(f'"{protocol}": {{"names": {{\n{names}\n}}, "components": [\n{components}\n]}}')
    text = '{"versions": {\n' + ",\n".join(versions) + "\n}}\n"
    path = ROOT / "pomme-protocol/src/data/component-hashes.json"
    path.write_text(text, "utf-8", newline="\n")
    print(path, path.stat().st_size)


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["samples"]:
            samples()
        case ["hashes"]:
            hashes()
        case [version, "packets"]:
            packets(version)
        case [version, kind, *options] if kind in RECORDERS and len(options) < 3:
            record(version, kind, *options)
        case _:
            sys.exit(__doc__)
