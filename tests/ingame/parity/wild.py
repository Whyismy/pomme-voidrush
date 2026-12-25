"""Writes rides nobody thought up for vanilla's recorder (README.md).

    wild.py FOLDER [SEEDS [FIRST]]

FOLDER gets a scenario wild_KIND_SEED.txt for every kind of mount and each of
SEEDS seeds from FIRST on: rough ground to ride over, keys, turns of the mouse,
and what a server may do to a mount meanwhile, all by chance. Played back with
replay.py they come upon the rules the hand-written scenarios forgot.
"""

import random
import sys
from pathlib import Path

TICKS = 240
SADDLE = 'equipment:{saddle:{id:"minecraft:saddle"}}'
SPEED = (
    'attributes:[{id:"minecraft:movement_speed",base:%s},'
    '{id:"minecraft:jump_strength",base:%s}]'
)
# What each mount needs, by its group.
BOAT, HORSE, CAMEL, PIG, STRIDER, GHAST, NAUTILUS, CART, STACK, CREW, LLAMA = (
    ["", "h", "c", "p", "s", "g", "n", "m", "b", "w", "l"]
)
KINDS = {
    "oak_boat": BOAT,
    "bamboo_raft": BOAT,
    "oak_chest_boat": BOAT,
    "horse": HORSE,
    "donkey": HORSE,
    "skeleton_horse": HORSE,
    "zombie_horse": HORSE,
    "camel": CAMEL,
    "camel_husk": CAMEL,
    "pig": PIG,
    "strider": STRIDER,
    "happy_ghast": GHAST,
    "nautilus": NAUTILUS,
    "zombie_nautilus": NAUTILUS,
    "minecart": CART,
    "horse_in_boat": STACK,
    "boat_with_pig": CREW,
    "llama": LLAMA,
}

RESET = """\
> gamemode survival @p
> clear @p
> effect clear @p
> ride @p dismount
> kill @e[type=!player]
> fill 0 -60 0 20 -40 20 air
> fill 0 -60 21 20 -40 40 air
> fill 0 -63 0 20 -61 40 stone
> tp @p 5.5 -60 5.5 0 0
~ 4
> effect give @p instant_health 1 10
> effect give @p saturation 1 10
~ 5
> effect clear @p
> kill @e[type=!player]
~ 20""".splitlines()

FLOORS = """
ice packed_ice blue_ice slime_block honey_block soul_sand mud dirt_path
soul_soil grass_block magma_block
""".split()
LOW = """
stone_slab white_carpet snow[layers=1] snow[layers=2] snow[layers=4]
snow[layers=7] red_bed[part=foot,facing=south] cake oak_trapdoor
oak_trapdoor[half=top] oak_stairs[facing=south] oak_stairs[facing=east]
oak_stairs[facing=west,half=top] sweet_berry_bush[age=3]
sweet_berry_bush[age=1] cobweb powder_snow daylight_detector short_grass
repeater light_weighted_pressure_plate heavy_core stone honey_block
slime_block soul_sand azalea sniffer_egg end_portal_frame enchanting_table
""".split()
HIGH = """
oak_fence stone_brick_wall oak_fence_gate glass_pane iron_bars cactus
oak_leaves[persistent=true] scaffolding ladder[facing=north] cauldron hopper
chest anvil lectern composter bell grindstone brewing_stand lightning_rod
end_rod conduit dragon_egg pointed_dripstone chorus_flower moss_block
oak_door[half=lower] big_dripleaf
""".split()
CEILINGS = """
stone oak_trapdoor stone_slab[type=top] slime_block oak_leaves[persistent=true]
""".split()
REEFS = """
stone ice oak_leaves[persistent=true,waterlogged=true]
stone_slab[waterlogged=true] slime_block honey_block air
""".split()
SHORES = "stone netherrack soul_sand magma_block warped_nylium".split()

HANDS = """
iron_spear iron_spear iron_sword iron_pickaxe iron_shovel stone dispenser
observer oak_stairs ladder torch oak_boat minecart water_bucket bucket bow
shield cooked_beef lead saddle snowball ender_pearl flint_and_steel
""".split()

EFFECTS = [
    ("speed", 2),
    ("slowness", 1),
    ("jump_boost", 3),
    ("slow_falling", 0),
    ("levitation", 1),
    ("weaving", 0),
    ("dolphins_grace", 0),
]
ATTRIBUTES = [
    ("step_height", ["0", "0.5", "1.2", "2"]),
    ("gravity", ["0.04", "0.08", "0.12"]),
    ("movement_speed", ["0.1", "0.25", "0.3"]),
    ("scale", ["0.6", "1", "1.4"]),
    ("water_movement_efficiency", ["0", "0.5", "1"]),
    ("movement_efficiency", ["0", "1"]),
]


def fill(x, y, z, x2, y2, z2, block):
    return f"> fill {x} {y} {z} {x2} {y2} {z2} {block}"


def ground(r, group):
    """The place: glass walls round it, and things to run into."""
    lines = [
        fill(0, -60, 0, 20, -52, 0, "glass"),
        fill(0, -60, 40, 20, -52, 40, "glass"),
        fill(0, -60, 0, 0, -52, 40, "glass"),
        fill(20, -60, 0, 20, -52, 40, "glass"),
    ]

    def area(width, depth, start):
        x, z = r.randint(1, 19 - width), r.randint(start, 39 - depth)
        return x, z, x + width, z + depth

    if group == NAUTILUS:
        lines.append(fill(1, -60, 1, 19, -56, 39, "water"))
        for _ in range(8):
            x, z, x2, z2 = area(r.randint(0, 3), r.randint(0, 3), 9)
            y = r.randint(-60, -57)
            y2 = y + r.randint(0, 2)
            lines.append(fill(x, y, z, x2, y2, z2, r.choice(REEFS)))
        for _ in range(3):
            x, z, x2, z2 = area(1, 1, 9)
            block = r.choice(["soul_sand", "magma_block"])
            lines.append(fill(x, -61, z, x2, -61, z2, block))
        return lines
    if group == STRIDER:
        lines.append(fill(1, -61, 9, 19, -61, 39, "lava"))
        for _ in range(8):
            x, z, x2, z2 = area(r.randint(1, 4), r.randint(1, 4), 10)
            y2 = r.choice([-61, -61, -60])
            lines.append(fill(x, -61, z, x2, y2, z2, r.choice(SHORES)))
        return lines
    if group == CART:
        lines += [
            fill(5, -60, 1, 5, -60, 39, "rail[shape=north_south]"),
            fill(5, -60, 12, 5, -60, 16, "powered_rail[shape=north_south]"),
            fill(4, -61, 12, 4, -61, 16, "redstone_block"),
            fill(5, -60, 27, 5, -60, 39, "air"),
            "> setblock 5 -60 26 rail[shape=north_west]",
            fill(1, -60, 26, 4, -60, 26, "rail[shape=east_west]"),
        ]

    wet = 0.75 if group in (BOAT, STACK, CREW) else 0.3
    for _ in range(r.randint(7, 12)):
        x, z, x2, z2 = area(r.randint(1, 6), r.randint(1, 6), 8)
        if r.random() >= wet:
            lines.append(fill(x, -61, z, x2, -61, z2, r.choice(FLOORS)))
            continue
        deep = r.choice([-61, -62, -63])
        lines.append(fill(x, deep, z, x2, -61, z2, "water"))
        what = r.random()
        if what < 0.35:
            block = r.choice(["soul_sand", "magma_block"])
            lines.append(fill(x, deep - 1, z, x2, deep - 1, z2, block))
        elif what < 0.5:
            y = -61 if deep < -61 else -60
            lines.append(f"> setblock {x} {y} {z} lily_pad")
        elif what < 0.8:
            lines.append(fill(x, -61, z + 1, x2, -61, z2, "air"))
    for _ in range(r.randint(8, 14)):
        size = r.choice([0, 0, 1, 1, 2, 4]), r.choice([0, 0, 1, 1, 2])
        x, z, x2, z2 = area(*size, 8)
        lines.append(fill(x, -60, z, x2, -60, z2, r.choice(LOW)))
    for _ in range(r.randint(3, 7)):
        size = r.choice([0, 0, 0, 1, 3]), r.choice([0, 0, 0, 1])
        x, z, x2, z2 = area(*size, 8)
        lines.append(fill(x, -60, z, x2, -60, z2, r.choice(HIGH)))
    for _ in range(r.randint(1, 3)):
        x, z, x2, z2 = area(r.randint(1, 4), r.randint(1, 4), 8)
        y = r.choice([-59, -58, -57])
        lines.append(fill(x, y, z, x2, -57, z2, r.choice(CEILINGS)))
    return lines


def mount(r, group, name):
    """The commands that put the player on it, and what it is."""
    pace = SPEED % (
        r.choice([0.1125, 0.2, 0.2, 0.3375]),
        r.choice([0.4, 0.7, 1.0]),
    )
    who = {"horse_in_boat": "horse", "boat_with_pig": "oak_boat"}.get(name, name)
    tame = "Tame:1b,NoAI:1b,Silent:1b,Invulnerable:1b"
    data = {
        HORSE: f"{tame},{SADDLE},{pace}",
        STACK: f"{tame},{SADDLE},{pace}",
        CAMEL: f"{tame},{SADDLE}",
        LLAMA: tame,
        PIG: f"NoAI:1b,Silent:1b,Invulnerable:1b,{SADDLE}",
        STRIDER: f"Silent:1b,Invulnerable:1b,{SADDLE}",
        GHAST: 'NoAI:1b,Silent:1b,equipment:{body:{id:"minecraft:blue_harness"}}',
        NAUTILUS: "Owner:[I;0,0,0,0],NoAI:1b,Silent:1b,Invulnerable:1b," + SADDLE,
    }.get(group, "Silent:1b")
    y = -58 if group in (GHAST, NAUTILUS) else -60
    lines = [
        f"> summon {who} 5.5 {y} 5.5 {{{data}}}",
        f"> ride @p mount @e[type={who},limit=1]",
    ]
    if group == STACK:
        lines[1:1] = [
            "> summon oak_boat 5.5 -60 5.5 {Silent:1b}",
            "> ride @e[type=horse,limit=1] mount @e[type=oak_boat,limit=1]",
        ]
    elif group == CREW:
        lines += [
            "> summon pig 5.5 -60 7.5 {NoAI:1b,Silent:1b}",
            "> ride @e[type=pig,limit=1] mount @e[type=oak_boat,limit=1]",
        ]
    elif group == PIG:
        lines.insert(0, "> give @p carrot_on_a_stick")
    elif group == STRIDER:
        lines[:0] = [
            "> effect give @p fire_resistance 1000",
            "> give @p warped_fungus_on_a_stick",
        ]
    return lines, who


def keys(r):
    """Every key on its own clock."""
    script = []
    for name, wait, held in (
        ("forward", (0, 14), (10, 70)),
        ("left", (10, 70), (2, 25)),
        ("right", (10, 70), (2, 25)),
        ("back", (30, 120), (2, 20)),
        ("jump", (5, 45), (1, 26)),
        ("sprint", (30, 120), (5, 60)),
    ):
        t = 2 + r.randint(*wait)
        while t < TICKS - 5:
            n = r.randint(*held)
            script.append((t, f"key {name} down"))
            script.append((min(t + n, TICKS - 1), f"key {name} up"))
            t += n + 1 + r.randint(*wait)
    return script


def mouse(r, group):
    script = []
    t = 1
    while t < TICKS - 5:
        if r.random() < 0.25:
            y, x = r.randint(-1800, 1800) / 10, r.randint(-600, 600) / 10
            script.append((t, f"look {y} {x}"))
            t += r.randint(5, 30)
            continue
        n = r.randint(3, 18)
        y, x = r.uniform(-12, 12), r.uniform(-3, 3)
        for i in range(n):
            if t + i < TICKS - 1:
                turn = y * r.uniform(0.5, 1.5), x * r.uniform(0.5, 1.5)
                script.append((t + i, "turn %.2f %.2f" % turn))
        t += n + r.randint(2, 30)
    if group not in (PIG, STRIDER):
        return script
    # The stick speeds it up, and in the other hand's place it obeys nobody.
    t = r.randint(10, 50)
    while t < TICKS - 10:
        if r.random() < 0.75:
            script.append((t, "mouse right down"))
            script.append((t + r.randint(1, 4), "mouse right up"))
        else:
            n = r.randint(3, 15)
            script += [
                (t, "key slot2 down"),
                (t + 1, "key slot2 up"),
                (t + n, "key slot1 down"),
                (t + n + 1, "key slot1 up"),
            ]
        t += r.randint(20, 70)
    return script


def server(r, group, who):
    """What the server does to the mount and round it."""
    it = f"@e[type={who},limit=1]"
    alive = group not in (BOAT, CART, CREW)
    alone = group not in (STACK, CREW)
    script = []
    t = r.randint(15, 50)
    while t < TICKS - 15:
        what = r.random()
        if alive and what < 0.45:
            effect, most = r.choice(EFFECTS)
            power = f"{r.randint(1, 4)} {r.randint(0, most)}"
            script.append((t, f"cmd effect give {it} {effect} {power}"))
        elif alive and what < 0.6:
            attribute, values = r.choice(ATTRIBUTES)
            base = f"base set {r.choice(values)}"
            script.append((t, f"cmd attribute {it} {attribute} {base}"))
        elif what < 0.7:
            to = (
                f"~{r.choice(['', '0.7', '-1'])} ~{r.choice(['', '1', '3'])}"
                f" ~{r.choice(['', '-1.3', '2'])}{r.choice(['', ' ~40 0', ' ~-90 ~'])}"
            )
            script.append((t, f"cmd execute as {it} at @s run tp @s {to}"))
        elif what < 0.8:
            other = r.choice(["cow", "oak_boat", "armor_stand", "minecart"])
            at = f"{r.randint(3, 17)}.5 -58 {r.randint(9, 37)}.5"
            data = "{Silent:1b%s}" % r.choice(["", ",NoAI:1b"])
            script.append((t, f"cmd summon {other} {at} {data}"))
        elif what < 0.9:
            x, z = r.randint(2, 18), r.randint(9, 38)
            block = r.choice(["air", "stone", "water", "slime_block", "oak_fence"])
            box = fill(x, -60, z, x + 1, -60, z + 1, block)
            script.append((t, f"cmd {box[2:]}"))
        elif what < 0.95 and alone:
            n = r.randint(4, 20)
            script += [
                (t, "key sneak down"),
                (t + r.randint(1, 3), "key sneak up"),
                (t + n, f"cmd ride @p mount {it}"),
            ]
        elif alone:
            script.append((t, "cmd ride @p dismount"))
            script.append((t + r.randint(3, 12), f"cmd ride @p mount {it}"))
        t += r.randint(12, 55)
    return script


def pistons(r):
    """Two fields of pistons, and when the redstone under or behind them comes
    and goes."""
    lines, script = [], []
    for z in (r.randint(8, 11), r.randint(14, 34)):
        # The first one lies where the ride begins.
        x = r.randint(3, 5) if z < 12 else r.randint(2, 14)
        up = r.random() < 0.6
        head = r.choice(["piston", "sticky_piston"])
        top = r.choice(["slime_block", "honey_block", None])
        if up:
            lines.append(fill(x, -61, z, x + 2, -61, z + 2, f"{head}[facing=up]"))
            if top and head == "sticky_piston":
                lines.append(fill(x, -60, z, x + 2, -60, z + 2, top))
            power = f"fill {x} -62 {z} {x + 2} -62 {z + 2}"
        else:
            lines.append(fill(x, -60, z, x + 2, -60, z, f"{head}[facing=south]"))
            if top:
                lines.append(fill(x, -60, z + 1, x + 2, -60, z + 1, top))
            power = f"fill {x} -60 {z - 1} {x + 2} -60 {z - 1}"
        t = r.randint(5, 25)
        while t < TICKS - 10:
            n = r.randint(3, 14)
            script.append((t, f"cmd {power} redstone_block"))
            script.append((t + n, f"cmd {power} {'stone' if up else 'air'}"))
            t += n + r.randint(3, 20 if z < 12 else 40)
    return lines, script


def trouble(r, group, who, summon):
    """Pushes, turns and blows, and a mount that is lost for another one."""
    it = f"@e[type={who},limit=1]"
    again = [line.replace(">", "cmd", 1) for line in summon if "give" not in line]
    script = []
    t = r.randint(20, 60)
    while t < TICKS - 20:
        what = r.random()
        if what < 0.35:
            x, z = r.choice([-0.8, -0.3, 0.0, 0.3]), r.choice([-0.5, 0.0, 0.2, 0.9])
            motion = f"[{x}d,{r.choice([0.0, 0.2, 0.5, 1.0])}d,{z}d]"
            script.append((t, f"cmd data merge entity {it} {{Motion:{motion}}}"))
        elif what < 0.5:
            to = r.choice(["~35 ~-10", "~-120 ~", "10 20", "~ 0"])
            script.append((t, f"cmd rotate @p {to}"))
        elif what < 0.6:
            script.append((t, f"cmd rotate {it} {r.choice(['~50 ~', '-90 10'])}"))
        elif what < 0.8:
            at = f"~{r.randint(-2, 2)} ~{r.randint(0, 2)} ~{r.randint(-2, 2)}"
            script.append((t, f"cmd execute at @p run summon tnt {at} {{fuse:1}}"))
        elif what < 0.9:
            script.append((t, f"cmd kill {it}"))
            t += r.randint(3, 40)
            script += [(t, line) for line in again]
        else:
            script.append((t, "cmd execute at @p run tp @p ~0.3 ~1 ~"))
            t += r.randint(2, 10)
            script.append((t, f"cmd ride @p mount {it}"))
        t += r.randint(12, 50)
    return script


def clicks(r, group):
    """Things in the player's hands and things to click on with them."""
    # The stick stays in the first slot.
    first = 1 if group in (PIG, STRIDER) else 0
    lines = [
        f"> item replace entity @p hotbar.{slot} with {r.choice(HANDS)}"
        for slot in range(first, 7)
    ]
    y = -61 if group == STRIDER else -60
    for _ in range(r.randint(4, 8)):
        who = r.choice(["cow", "cow", "sheep", "armor_stand", "oak_boat", "horse"])
        at = f"{r.randint(3, 8)}.{r.randint(1, 9)} {y} {r.randint(7, 24)}.5"
        lines.append(f"> summon {who} {at} {{NoAI:1b,Silent:1b,Invulnerable:1b}}")
    script = []
    t = r.randint(3, 15)
    while t < TICKS - 10:
        if r.random() < 0.4:
            slot = r.randint(first + 1, 8)
            script.append((t, f"key slot{slot} down"))
            script.append((t + 1, f"key slot{slot} up"))
            t += r.randint(1, 3)
        button = r.choice(["left", "right"])
        n = r.choice([1, 1, 2, 5, 12, 30])
        script.append((t, f"mouse {button} down"))
        script.append((min(t + n, TICKS - 1), f"mouse {button} up"))
        t += n + r.randint(1, 12)
    return lines, script


def ride(name, seed):
    r = random.Random(f"{name} {seed}")
    group = KINDS[name]
    summon, who = mount(r, group, name)
    place = ground(r, group)
    script = keys(r) + mouse(r, group) + server(r, group, who)
    if seed > 1:
        # Some have a mind of their own.
        if r.random() < 0.5:
            summon = [line.replace("NoAI:1b,", "") for line in summon]
        if group not in (NAUTILUS, STRIDER) and r.random() < 0.7:
            more, going_off = pistons(r)
            place += more
            script += going_off
    if seed > 3:
        script += trouble(r, group, who, summon)
    if seed > 5:
        more, clicked = clicks(r, group)
        place += more
        script += clicked
    script = sorted((e for e in script if e[0] < TICKS), key=lambda e: e[0])
    return [
        *RESET,
        *place,
        "~ 20",
        "> effect give @p resistance 1000 4",
        *summon,
        "~ 10",
        "look 0 0",
        "--",
        *(f"{t} {what}" for t, what in script),
        f"{TICKS} end",
    ]


def main():
    folder = Path(sys.argv[1])
    seeds, first = (int(arg) for arg in (*sys.argv[2:4], "1", "1")[:2])
    for seed in range(first, first + seeds):
        for name in KINDS:
            text = "\n".join(ride(name, seed)) + "\n"
            path = folder / f"wild_{name}_{seed}.txt"
            path.write_text(text, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
