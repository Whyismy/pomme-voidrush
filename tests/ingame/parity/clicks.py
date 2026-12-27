"""Writes the quick clicks for vanilla's recorder (README.md).

    clicks.py FOLDER

A button or key pressed and let go between two ticks, once or several times,
which `KeyMapping.click` counts though nothing is held by the time the tick
looks.
"""

import sys
from pathlib import Path

BEFORE = """> gamemode survival @p
> clear @p
> effect clear @p
> ride @p dismount
> gamemode creative @p
> gamemode survival @p
> kill @e[type=!player]
> fill 0 -60 0 20 -40 40 air
> fill 0 -61 0 20 -61 40 stone
> tp @p 5.5 -60 5.5 0 0
key slot1 down
~ 4
key slot1 up
> effect give @p instant_health 1 10
> effect give @p saturation 1 10
~ 25
> effect clear @p
look 0 0
~ 30
"""
COW = "> summon cow 5.5 -60 8 {NoAI:1b,Silent:1b,Health:200f}\nlook 0 15\n~ 20\n"
WALL = "> fill 3 -60 8 8 -57 8 dirt\nlook 0 10\n~ 10\n"


def tap(tick, button, times=1):
    return f"{tick} mouse {button} down\n{tick} mouse {button} up\n" * times


def key(tick, name, times=1):
    return f"{tick} key {name} down\n{tick} key {name} up\n" * times


SCENARIOS = {
    "click_place": (
        "> give @p dirt 16\nlook 0 60\n~ 10\n",
        tap(2, "right") + tap(12, "right", 2) + tap(22, "right", 3) + tap(23, "right") + "40 end\n",
    ),
    "click_cow": (
        "> give @p iron_sword\n" + COW,
        tap(2, "left") + tap(16, "left", 2) + tap(30, "left", 3) + tap(31, "left") + tap(40, "right", 2) + "50 end\n",
    ),
    "click_dig": (
        WALL,
        tap(2, "left") + tap(8, "left", 3) + tap(14, "left") + "14 mouse left down\n30 mouse left up\n" + tap(30, "left") + "40 end\n",
    ),
    "click_both": (
        "> give @p dirt 16\n" + WALL,
        tap(2, "left") + tap(2, "right") + tap(10, "right") + tap(10, "left", 2) + "20 mouse left down\n" + tap(24, "right", 2) + "30 mouse left up\n40 end\n",
    ),
    "click_eat": (
        "> give @p bread 8\n> effect give @p hunger 3 200\n~ 70\n",
        tap(2, "right") + tap(10, "right", 2) + "20 mouse right down\n" + tap(26, "left", 2) + "36 mouse right up\n50 end\n",
    ),
    "click_air": (
        "look 0 -60\n",
        tap(2, "left") + tap(4, "left") + tap(14, "left", 2) + tap(30, "right", 2) + "40 end\n",
    ),
    "click_walk": (
        "> give @p iron_sword\n" + COW,
        "2 key forward down\n4 key sprint down\n" + tap(8, "left", 2) + tap(9, "left") + "20 key sprint up\n" + tap(20, "left") + "24 key forward up\n30 end\n",
    ),
    "click_keys": (
        "> give @p dirt 16\n> give @p bread 8\n~ 10\n",
        key(2, "slot8") + key(2, "slot2") + key(6, "slot1") + key(6, "drop", 2) + key(10, "swap", 2) + key(14, "swap", 3)
        + key(18, "jump") + key(20, "sneak") + key(22, "forward") + "24 key forward down\n" + key(28, "forward") + "34 key forward up\n"
        + key(38, "slot2") + key(38, "drop") + key(38, "swap") + tap(38, "right") + "50 end\n",
    ),
}

if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    for name, (before, ticks) in SCENARIOS.items():
        (folder / f"{name}.txt").write_text(BEFORE + before + "--\n" + ticks, newline="\n")
