"""Writes the scenarios that leave the world they began in, for vanilla's
recorder (README.md).

    worlds.py FOLDER

world_*    on foot to the nether and back: walking, digging, eating, flying,
           with a menu open, dying there
reconf_*   the server configures the client anew, as a proxy does when it
           moves a player to another server. The game needs
           -DMC_DEBUG_ENABLED=true -DMC_DEBUG_DEV_COMMANDS=true for the
           command that does it.
"""

import hashlib
import sys
import uuid
from pathlib import Path

# The offline id of the recorder's player.
digest = bytearray(hashlib.md5(b"OfflinePlayer:Player0").digest())
digest[6] = digest[6] & 0x0F | 0x30
digest[8] = digest[8] & 0x3F | 0x80
ID = str(uuid.UUID(bytes=bytes(digest)))
N = "execute in minecraft:the_nether run"
PRE = f"""> gamemode survival @p
> clear @p
> effect clear @p
> ride @p dismount
> gamemode creative @p
> gamemode survival @p
> kill @e[type=!player]
> fill 0 -60 0 20 -40 20 air
> fill 0 -60 21 20 -40 40 air
> fill 0 -63 0 20 -61 40 stone
> tp @p 5.5 -60 5.5 0 0
key slot1 down
~ 4
key slot1 up
> effect give @p instant_health 1 10
> effect give @p saturation 1 10
~ 5
> effect clear @p
~ 20
"""
NETHER = f"""> {N} forceload add 0 0 31 47
~ 160
> {N} fill 0 100 0 20 115 40 air
> {N} fill 0 98 0 20 99 40 stone
> {N} kill @e[type=!player,x=0,y=90,z=0,dx=20,dy=40,dz=40]
~ 5
"""
TO = f"cmd {N} tp @p 5.5 100 5.5"
BACK = "cmd tp @p 5.5 -60 5.5"
WORLDS = {
"world_walk": (NETHER, f"""2 key forward down
8 turn 15 5
20 {TO}
50 turn 20 0
60 key left down
66 key left up
90 {BACK}
120 key forward up
125 key jump down
140 {TO}
165 key jump up
170 end"""),
"world_sprint": (NETHER, f"""2 key sprint down
4 key forward down
20 {TO}
30 key sprint up
45 turn 40 -10
70 {BACK}
100 key sprint down
110 {TO}
140 key forward up
141 key sprint up
160 end"""),
"world_sneak": (NETHER, f"""2 key sneak down
4 key forward down
20 {TO}
60 key sneak up
70 {BACK}
80 key sneak down
110 key forward up
120 key sneak up
130 end"""),
"world_mine": (f"""> item replace entity @p weapon.mainhand with stone_pickaxe
> setblock 5 -59 8 obsidian
{NETHER}> {N} setblock 5 101 8 obsidian
~ 5
""", f"""4 mouse left down
30 {TO}
70 {BACK}
100 mouse left up
110 key slot2 down
112 key slot2 up
114 mouse right down
116 mouse right up
130 end"""),
"world_place": (f"""> item replace entity @p weapon.mainhand with stone 64
> item replace entity @p hotbar.1 with bread 5
{NETHER}look 0 40
~ 3
""", f"""4 mouse right down
6 mouse right up
12 mouse right down
14 mouse right up
20 {TO}
50 mouse right down
52 mouse right up
58 key slot2 down
60 key slot2 up
64 mouse right down
80 {BACK}
120 mouse right up
130 key slot1 down
131 key slot1 up
134 mouse right down
136 mouse right up
150 end"""),
"world_menu": (NETHER, f"""2 key forward down
10 key inventory down
11 key inventory up
20 {TO}
50 key inventory down
51 key inventory up
60 key inventory down
61 key inventory up
70 key inventory down
71 key inventory up
80 {BACK}
120 key forward up
125 end"""),
"world_fly": (f"""{NETHER}> gamemode creative @p
~ 5
""", f"""2 key jump down
3 key jump up
5 key jump down
6 key jump up
8 key jump down
16 key jump up
18 key forward down
18 key sprint down
40 {TO}
80 key forward up
81 key sprint up
90 {BACK}
130 end"""),
"world_die": (NETHER, f"""2 key forward down
3 key sprint down
20 {TO}
50 cmd kill @p
90 cmd gamerule immediate_respawn false
100 key forward up
101 key sprint up
105 end"""),
"world_effects": (f"""> effect give @p speed 60 2 true
> effect give @p jump_boost 60 1 true
{NETHER}""", f"""2 key forward down
20 {TO}
40 key jump down
70 {BACK}
100 key jump up
110 key forward up
115 end"""),
"world_scale": (f"""> attribute @p scale base set 0.5
> attribute @p movement_speed base set 0.15
{NETHER}""", f"""2 key forward down
20 {TO}
60 {BACK}
100 key forward up
105 cmd attribute @p scale base reset
106 cmd attribute @p movement_speed base reset
120 end"""),
}
CONF = "cmd debugconfig config Player0"
UN = f"cmd debugconfig unconfig {ID}"
ANEW = {
"reconf_walk": ("", f"""2 key forward down
4 key sprint down
20 {CONF}
30 {UN}
60 turn 30 10
80 key forward up
81 key sprint up
100 end"""),
"reconf_sneak": ("", f"""2 key sneak down
4 key slot3 down
5 key slot3 up
12 key forward down
20 {CONF}
30 {UN}
70 key sneak up
80 key forward up
100 end"""),
"reconf_mine": ("> item replace entity @p weapon.mainhand with stone_pickaxe\n> setblock 5 -59 8 obsidian\n~ 5\n", f"""4 mouse left down
30 {CONF}
40 {UN}
80 mouse left up
90 mouse right down
92 mouse right up
110 end"""),
"reconf_menu": ("> item replace entity @p weapon.mainhand with stone 64\n~ 3\n", f"""4 key inventory down
5 key inventory up
20 {CONF}
30 {UN}
60 key inventory down
61 key inventory up
70 key inventory down
71 key inventory up
80 key drop down
81 key drop up
95 end"""),
"reconf_fly": ("> gamemode creative @p\n~ 5\n", f"""2 key jump down
3 key jump up
5 key jump down
6 key jump up
8 key jump down
16 key jump up
20 {CONF}
30 {UN}
60 key forward down
90 key forward up
100 end"""),
}
for name, (before, script) in (WORLDS | ANEW).items():
    if name == "world_die":
        before += "> gamerule immediate_respawn true\n~ 3\n"
    # `world_place` looks down at what it builds on.
    look = "" if name == "world_place" else "look 0 0\n~ 3\n"
    text = f"{PRE}{before}{look}--\n{script}\n"
    Path(sys.argv[1], name + ".txt").write_text(text, newline="\n")
