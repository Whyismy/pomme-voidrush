# Packet parity with vanilla

Servers judge a client by what it sends: which packets, in which order, on
which tick, with which numbers. Anticheats flag anything vanilla can't
produce, so these scenarios hold pomme to sending exactly what vanilla sends.

Each scenario is a short script of key presses, mouse turns and server
commands. The same script is played twice against a vanilla server on
localhost: once by the real client, once by pomme, on 1.21.11, 26.2 and 26.3.
Every packet that
leaves the client is written down with the tick it left on, and the two
recordings are compared bit for bit.

The comparison leaves out only what can't line up between two runs:

- keep-alives, pongs, chat and chunk-batch replies, which answer the server's
  timing rather than the player;
- the position a still player resends every twentieth tick, whose phase is set
  at login;
- the number block changes count from, which carries on from earlier scenarios.

## Playing pomme's side

```sh
POMME_PARITY_DIR=<dir> just ingame-test --version 1.21.11 parity/packets
```

`<dir>/scenarios/*.txt` holds the scripts, and the recordings go to
`<dir>/out/pomme`. `packets.toml` lists the scenarios to play.

Vanilla's recorder runs its server in step with the client. The one pomme joins
runs freely, so what a command does (a teleport, an effect, a block change)
reaches the client a tick sooner or later, and the recordings part ways with
nothing wrong. `POMME_PARITY_LEAD` makes up for it:

- `hold` stops the client at a command until the server has answered it, which
  is right for teleports, effects and attributes;
- `1` sends commands a tick early and unset sends them as they come, which is
  right for what the server goes on doing by itself, like a mob's death.

A scenario passes if it matches in any of them. Run it on a machine with cores
to spare.

## The one deliberate difference

Pomme tells the server its own name in the `minecraft:brand` payload. It
doesn't pass itself off as vanilla. A server that only lets vanilla in is
entitled to turn it away.
