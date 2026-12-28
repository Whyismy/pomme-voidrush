# Vanilla as the judge

A server takes a client's word for a lot, and an anticheat for nothing: a
packet it can't read is a kick, and one vanilla wouldn't have sent a reason to
ban. So the client isn't checked against what somebody read out of vanilla's
code but against that code itself. The programs here run the classes of the
real game, on their own, without a window or a server:

- `PacketCheck` has them read every packet the client sends, and compares the
  item stacks in those to the ones the client was sent before;
- `MenuOracle` clicks at random in every kind of menu, `ScreenOracle` does so
  with the mouse and the keys on the menus' screens, and `CreativeOracle` on
  the creative inventory's;
- `SuggestOracle` types commands at random, for how far the game understands
  them, what of them it would sign, what it asks the server and what it offers;
- `ChatOracle` chats with a key it made up, for the signatures and what is said
  of the messages seen.

What the last five write down is played back by the client's tests, which have
to do exactly as vanilla did (`net/menu_corpus.rs`, `net/commands/corpus.rs`,
`net/chat_security/corpus.rs`). Those come with a sample of it. How the player
moves, digs, fights and rides is compared in the running game instead: see
`tests/ingame/parity`.

## Running it

It takes Python, a JDK of at least the version the game wants (`JAVA_HOME`, or
on the path) and the game itself, from the folder of Mojang's launcher
(`MINECRAFT_DIR` says where, if it isn't in its usual place). The launcher must
have started that version once. 1.21.11's own jar has no names in it, so for
that one `ORACLE_CLASS_PATH` has to give a client with Mojang's names, such as
Fabric's Loom makes, and its libraries.

```sh
just vanilla-oracle 26.3 packets
```

ends with how many packets vanilla couldn't read or reads otherwise than they
were meant, and writes a line about each packet to
`target/vanilla-oracle/26.3/report.txt`: `BAD`, or `ok` with what it reads.
Two sticks that name what they can be placed on by its components are always
`BAD`: vanilla can't tell that two such conditions are the same.

```sh
just vanilla-oracle 26.3 menus 30000 7
POMME_PROTOCOL=777 POMME_MENU_CLICKS=<repo>/target/vanilla-oracle/26.3/menus.txt \
    cargo test -p pomme-client --lib every_click_does_what_vanillas_does
```

records 30,000 menus made from the random seed 7 and plays them. `screens` and
`creative` go to the same test, and `commands` to
`every_command_reads_as_vanillas_does`, by `POMME_COMMANDS`, and `chat` to
`every_chat_is_signed_as_vanilla_signs_it`, by `POMME_CHATS`.

`just vanilla-oracle samples` and `just vanilla-oracle hashes` make what the
tests come with anew, once every version they have was recorded: `menus`,
`screens`, `creative`, `commands` and `chat` for the first, `packets` for the
second.

## Another version

`PROTOCOLS` in `oracle.py` lists the versions there are, and `SAMPLED` those
the tests have samples of. The programs find what a version calls by another
name by reflection; where it does something new, they have to learn it.
