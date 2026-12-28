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

- keep-alives, pongs, chunk-batch replies and the count of chat messages seen,
  which answer the server's timing rather than the player;
- the position a still player resends every twentieth tick, whose phase is set
  at login;
- the number block changes count from, which carries on from earlier scenarios.

## Playing pomme's side

```sh
POMME_PARITY_DIR=<dir> just ingame-test --version 1.21.11 parity/packets
```

`<dir>/scenarios/*.txt` holds the scripts, and the recordings go to
`<dir>/out/pomme`. `packets.toml` lists the scenarios to play, `mounts.toml`
those on something to ride, in the order the recorder plays them (by name):
each starts from the world the one before it left.

A script's `key` and `mouse` hold down and let go of what the player has bound,
`chat`, `command` and `inventory` among them; `turn` is the mouse. In a chat
or a screen, `type` writes a text (`_` for a space) and `press` presses a key
such as `tab` or `escape`. `resize` gives the window a new size.

Vanilla's recorder runs its server in step with the client. The one pomme joins
runs freely, so what a command does (a teleport, an effect, a block change)
reaches the client a tick sooner or later, and the recordings part ways with
nothing wrong. `POMME_PARITY_LEAD` makes up for it:

- `hold` stops the client at a command until the server has answered it, which
  is right for teleports, effects and attributes;
- `1` sends commands a tick early and unset sends them as they come, which is
  right for what the server goes on doing by itself, like a mob's death;
- `step` stops the client at every key as well and lets it catch up with the
  server afterwards, which is right for what the server's own clock decides:
  a horse that rears, a camel that sits down.

A scenario passes if it matches in any of them. Run it on a machine with cores
to spare.

## Playing vanilla's session back

Two servers never answer alike, so the recordings above still differ where the
server had a say. The recorder can write down its whole session as well: every
packet the client handled, every tick and every key, in the order they came.
`replay.py` is a server that says all of it again to pomme, whatever pomme
answers, and pomme handles the same packets between the same two ticks:

```sh
python tests/ingame/parity/replay.py <session.log> 26.3 <out>
```

Nothing is left to timing or to the server's dice then, so any difference is a
bug. `<out>` has the recording of each scenario, and in `world.log` where every
mob and vehicle was after each tick, which the session has too. A line of the
session is one of

- `L`, `C` and `G` with a packet the client got during login, configuration or
  play, in hex;
- `T`, a tick of the client's, `A` and what the script did in it, `B` and `E`
  with a scenario's name before and after it, `J` when a level has come in, as
  the tick after it finds, and `Z` at the end;
- `F`, a frame drawn while the player sat in a boat: the mouse turns them in
  each, if by nothing, and keeps them within the boat's reach;
- `S` and `e`, where the player and everybody else were after that tick, and
  `#`, a command of the server's: for whoever compares.

`compare.py <session.log> <out>` does: it shows where a scenario's packets, or
the way of anybody in it, first part from vanilla's.

Scripts written by hand only ask about the rules one thought of. `wild.py
<folder> 3` writes three random rides for each mount: rough ground with
pistons, slime and water in it, every key at any time, and a server that
teleports the mount, slows it or takes the player off it. Recorded in one
session and played back they find what was forgotten. From the fourth ride of a
mount on they are rougher, with mobs that walk by themselves, blows and mounts
that die, and from the sixth on the player clicks about with things in hand.

`odd.py <folder>` writes the rides nobody thinks of: a mount's inventory opened
on the way, a portal, seats on everything that has one, mounts of every size
and geysers.

`clicks.py <folder>` writes buttons and keys pressed and let go between two
ticks, once or several times: every press counts (`KeyMapping.click`).

`worlds.py <folder>` writes the ones that leave the world they began in: to the
nether and back on foot, and a server that configures the client anew, as a
proxy does when it moves a player to another server.

## The one deliberate difference

Pomme tells the server its own name in the `minecraft:brand` payload. It
doesn't pass itself off as vanilla. A server that only lets vanilla in is
entitled to turn it away.
