"""Writes the odder rides for vanilla's recorder (README.md).

    odd.py FOLDER

FOLDER gets a scenario for every mount of each of these:

seat_*     what isn't meant to be ridden and yet is, as servers make chairs
           and cars of it: stands, slimes, displays, interactions
open_*     somebody opens what their mount carries on the way, and is thrown
           off with it open
cross_*    a ride through the nether and back
size_*     mounts that grow and shrink, and so do their riders
geyser_*   over two geysers, one of them on and off (from 26.2 on)
"""

import sys
from pathlib import Path

from wild import RESET, SADDLE

MOUNT = "@e[tag=v,limit=1]"
# What the chair stands on, which the server moves.
BASE = "@e[tag=r,limit=1]"
STILL = "Silent:1b,Invulnerable:1b"
TAME = f'Tags:["v"],{STILL},Tame:1b'
MOB = f'Tags:["v"],{STILL}'
CHAIR = 'Tags:["r","v"]'
HARNESS = 'equipment:{body:{id:"minecraft:white_harness",count:1}}'
ITEM = 'item:{id:"minecraft:stone",count:1}'

# The mounts, each with its tags.
RIDES = {
    "horse": f"{{{TAME},{SADDLE}}}",
    "donkey": f"{{{TAME},ChestedHorse:1b,{SADDLE}}}",
    "llama": f"{{{TAME},ChestedHorse:1b,NoAI:1b}}",
    "camel": f"{{{MOB},{SADDLE}}}",
    "nautilus": f"{{{TAME},{SADDLE}}}",
    "pig": f"{{{MOB},NoAI:1b,{SADDLE}}}",
    "strider": f"{{{MOB},NoAI:1b,{SADDLE}}}",
    "happy_ghast": f"{{{MOB},{HARNESS}}}",
    "oak_boat": '{Tags:["v"]}',
    "oak_chest_boat": '{Tags:["v"]}',
    "bamboo_raft": '{Tags:["v"]}',
    "minecart": '{Tags:["v"]}',
}
CHAIRS = {
    "stand": f"armor_stand AT {{{CHAIR}}}",
    "small_stand": f"armor_stand AT {{{CHAIR},Small:1b,Invisible:1b}}",
    "marker": f"armor_stand AT {{{CHAIR},Marker:1b,NoGravity:1b}}",
    "cow": f"cow AT {{{CHAIR},NoAI:1b,{STILL}}}",
    "walking_cow": f"cow AT {{{CHAIR},{STILL}}}",
    "chicken": f"chicken AT {{{CHAIR},NoAI:1b,{STILL}}}",
    "slime": f"slime AT {{{CHAIR},Size:2,NoAI:1b,{STILL}}}",
    "spider": f"spider AT {{{CHAIR},NoAI:1b,{STILL}}}",
    "item_display": f"item_display AT {{{CHAIR},{ITEM},teleport_duration:3}}",
    "text_display": f'text_display AT {{{CHAIR},text:"seat"}}',
    "interaction": f"interaction AT {{{CHAIR},width:1f,height:1.5f}}",
    "chest_cart": f"chest_minecart AT {{{CHAIR}}}",
    # A car: a display on a cow, and the player on the display.
    "rig": f'cow AT {{Tags:["r"],NoAI:1b,{STILL},Passengers:[{{'
    f'id:"minecraft:item_display",Tags:["v"],{ITEM}}}]}}',
}
FAMILIES = {
    "open": "horse donkey llama camel nautilus pig oak_chest_boat oak_boat minecart",
    "cross": "horse pig camel happy_ghast oak_boat minecart",
    "size": "horse donkey llama pig camel strider happy_ghast nautilus oak_boat"
    " bamboo_raft minecart",
    "geyser": "walk horse pig camel happy_ghast nautilus oak_boat minecart",
}

NETHER = "execute in minecraft:the_nether run"
BUILD = {
    "open": "",
    "cross": f"""\
> {NETHER} forceload add 0 0 31 47
~ 160
> {NETHER} fill 0 100 0 20 115 40 air
> {NETHER} fill 0 98 0 20 99 40 stone
> {NETHER} kill @e[type=!player,x=0,y=90,z=0,dx=20,dy=40,dz=40]
""",
    "size": """\
> fill 0 -60 12 20 -60 13 stone_slab
> fill 0 -60 22 20 -60 23 stone
""",
    # Lava keeps a geyser going, magma has it come and go.
    "geyser": """\
> fill 4 -63 8 7 -63 10 lava
> fill 4 -62 8 7 -62 10 potent_sulfur
> fill 4 -61 8 7 -61 10 water
> fill 4 -64 16 7 -64 19 magma_block
> fill 4 -63 16 7 -63 19 potent_sulfur
> fill 4 -62 16 7 -61 19 water
> setblock 5 -52 17 stone
~ 10
""",
}
# A plugin drives its car a step every tick.
STEP = f"cmd execute as {BASE} at @s run tp @s ~0.2 ~ ~0.1 ~9 ~"
DRIVE = "".join(f"{tick} {STEP}\n" for tick in range(20, 31))
SCRIPTS = {
    "open": f"""\
2 key forward down
4 turn 20 5
12 key inventory down
13 key inventory up
20 key left down
26 key inventory down
27 key inventory up
36 key left up
38 turn -30 0
44 key inventory down
45 key inventory up
52 cmd execute as {MOUNT} at @s run tp @s ~1 ~ ~
60 key inventory down
61 key inventory up
64 key jump down
70 key inventory down
71 key inventory up
76 key jump up
80 cmd ride @p dismount
92 key inventory down
93 key inventory up
104 end
""",
    "cross": f"""\
2 key forward down
6 turn 15 5
20 cmd {NETHER} tp {MOUNT} 5.5 100 5.5
50 turn 20 0
60 key left down
66 key left up
90 cmd tp {MOUNT} 5.5 -60 5.5
120 turn -40 0
130 key jump down
136 key jump up
150 cmd {NETHER} tp @p 8.5 100 8.5
190 cmd tp @p 5.5 -60 3.5
215 cmd ride @p mount {MOUNT}
225 key forward up
235 end
""",
    "size": f"""\
2 key forward down
10 cmd attribute {MOUNT} scale base set 0.5
24 turn 20 5
30 cmd attribute {MOUNT} scale base set 1.7
44 cmd attribute @p scale base set 0.4
50 key jump down
62 key jump up
66 key left down
72 key left up
80 cmd attribute {MOUNT} scale base set 3.5
90 cmd attribute @p scale base set 2.2
110 turn 150 -10
130 cmd attribute {MOUNT} scale base set 1
140 cmd ride @p dismount
150 cmd ride @p mount {MOUNT}
160 cmd attribute @p scale base set 1
175 key sneak down
178 key sneak up
190 end
""",
    "geyser": """\
2 key forward down
30 key forward up
34 cmd tp MOVED 5.5 -60 9.5
40 turn 25 10
56 key jump down
64 key jump up
70 cmd tp MOVED 5.2 -55 17.5
90 key forward down
100 turn -40 -10
110 key forward up
116 cmd tp MOVED 6.5 -60 18.5
150 cmd ride @p dismount
156 cmd tp @p 5.5 -57 9.5
176 key jump down
180 key jump up
190 cmd tp @p 6.5 -60 17.5
230 key forward down
250 end
""",
    "seat": f"""\
2 key forward down
4 turn 20 5
6 key left down
8 key jump down
10 key jump up
12 cmd execute as {BASE} at @s run tp @s ~1 ~ ~
16 cmd execute as {BASE} at @s run tp @s ~ ~1 ~0.5 45 10
{DRIVE}\
34 cmd data merge entity {BASE} {{Motion:[0.1d,0.3d,0.0d]}}
40 cmd effect give {BASE} levitation 1 2
40 turn 50 -12
46 cmd attribute {BASE} scale base set 1.5
52 key forward up
53 mouse right down
56 turn -60 30
58 mouse right up
60 cmd execute as {BASE} at @s run tp @s 14.5 -58 25.5
66 cmd execute as {BASE} at @s run tp @s ~ ~ ~ 200 0
68 key left up
70 cmd ride @p dismount
76 cmd ride @p mount {MOUNT}
80 turn 90 0
84 key sneak down
86 key sneak up
92 cmd ride @p mount {MOUNT}
98 cmd kill {BASE}
106 cmd kill {MOUNT}
114 end
""",
}
STICKS = {"pig": "carrot_on_a_stick", "strider": "warped_fungus_on_a_stick"}


def scenario(family, mount, summon):
    boards = [f"> summon {summon}", "~ 5", f"> ride @p mount {MOUNT}"]
    hand = STICKS.get(mount, "bread")
    script = SCRIPTS[family].replace("MOVED", MOUNT if summon else "@p")
    lines = [
        *RESET,
        *BUILD.get(family, "").splitlines(),
        f"> item replace entity @p hotbar.0 with {hand}",
        *(boards if summon else []),
        "~ 10",
        "look 0 0",
        "--",
        *script.splitlines(),
    ]
    return "\n".join(lines) + "\n"


def main():
    folder = Path(sys.argv[1])

    def write(name, text):
        (folder / f"{name}.txt").write_text(text, encoding="utf-8", newline="\n")

    for name, chair in CHAIRS.items():
        summon = chair.replace("AT", "5.5 -60 5.5")
        write(f"seat_{name}", scenario("seat", name, summon))
    for family, mounts in FAMILIES.items():
        # The first geyser is at the seventh block.
        z = 4.5 if family == "geyser" else 5.5
        for mount in mounts.split():
            tags = RIDES.get(mount)
            summon = f"{mount} 5.5 -60 {z} {tags}" if tags else ""
            write(f"{family}_{mount}", scenario(family, mount, summon))


if __name__ == "__main__":
    main()
