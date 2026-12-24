//! How blocks answer to what is round them: vanilla's `canSurvive` and
//! `updateShape`, block by block. Tags are asked by their 1.21.11 name and
//! by the one that replaced it in 26.1.

use super::block_level::{
    Block, FaceRect, HORIZONTAL, Level, clockwise, counter_clockwise, face_attached_direction,
    face_covers, is_horizontal,
};
use crate::position::BlockPos;
use crate::world::block::FluidKind;
use crate::world::block::model::Direction;

/// The faces a `MultifaceBlock` (or a vine) can cover, as property names.
pub(super) const FACES: [&str; 6] = ["down", "up", "north", "south", "west", "east"];

/// `LeavesBlock.DECAY_DISTANCE` and `ScaffoldingBlock.STABILITY_MAX_DISTANCE`.
pub(super) const MAX_DISTANCE: i32 = 7;

pub(super) fn is_door(block: Block) -> bool {
    block.id().ends_with("_door")
}

pub(super) fn is_fence_gate(block: Block) -> bool {
    block.id().ends_with("_fence_gate")
}

/// `IronBarsBlock`: bars and panes.
fn is_pane(block: Block) -> bool {
    block.id().ends_with("glass_pane") || block.id().ends_with("_bars")
}

pub(super) fn is_multiface(id: &str) -> bool {
    matches!(id, "glow_lichen" | "sculk_vein" | "resin_clump")
}

/// `ChestBlock` and its kinds; an ender chest never joins another.
pub(super) fn is_chest(id: &str) -> bool {
    matches!(id, "chest" | "trapped_chest") || id.ends_with("copper_chest")
}

/// Blocks that hang on the one behind them and need its face whole.
fn is_wall_attached(id: &str) -> bool {
    matches!(id, "ladder" | "tripwire_hook" | "amethyst_cluster")
        || id.ends_with("_amethyst_bud")
        || id.ends_with("wall_torch")
        || id.ends_with("_coral_wall_fan")
}

/// `FaceAttachedHorizontalDirectionalBlock`, but for the grindstone, which
/// stays anywhere.
fn is_face_attached(id: &str) -> bool {
    id == "lever" || id.ends_with("_button")
}

pub(super) fn is_carpet(id: &str) -> bool {
    id.ends_with("_carpet") && id != "pale_moss_carpet"
}

pub(super) fn is_dripstone(id: &str) -> bool {
    matches!(id, "pointed_dripstone" | "sulfur_spike")
}

pub(super) fn is_double_plant(id: &str) -> bool {
    matches!(
        id,
        "sunflower"
            | "lilac"
            | "rose_bush"
            | "peony"
            | "tall_grass"
            | "large_fern"
            | "pitcher_plant"
            | "small_dripleaf"
            | "tall_seagrass"
    )
}

/// A `GrowingPlantBlock`'s head, body and the way it grows.
pub(super) struct Growth {
    pub head: &'static str,
    pub body: &'static str,
    pub dir: Direction,
}

pub(super) fn growth(id: &str) -> Option<Growth> {
    let (head, body, dir) = match id {
        "kelp" | "kelp_plant" => ("kelp", "kelp_plant", Direction::Up),
        "twisting_vines" | "twisting_vines_plant" => {
            ("twisting_vines", "twisting_vines_plant", Direction::Up)
        }
        "weeping_vines" | "weeping_vines_plant" => {
            ("weeping_vines", "weeping_vines_plant", Direction::Down)
        }
        "cave_vines" | "cave_vines_plant" => ("cave_vines", "cave_vines_plant", Direction::Down),
        _ => return None,
    };
    Some(Growth { head, body, dir })
}

/// The wood that burns (`FireBlock.bootStrap`).
const BURNING_WOODS: [&str; 13] = [
    "oak",
    "spruce",
    "birch",
    "jungle",
    "acacia",
    "cherry",
    "dark_oak",
    "pale_oak",
    "mangrove",
    "bamboo",
    "bamboo_mosaic",
    "poplar",
    "azalea",
];

impl Level<'_> {
    fn in_any_tag(&self, block: Block, tags: &[&str]) -> bool {
        tags.iter().any(|tag| self.in_tag(block, tag))
    }

    /// `Block.canSupportCenter` of the block at `pos`.
    pub fn supports_center(&self, pos: BlockPos, face: Direction) -> bool {
        let block = self.block(pos);
        (face != Direction::Down || !self.in_tag(block, "unstable_bottom_center"))
            && block.supports_center(face)
    }

    /// `FireBlock.canBurn`: the blocks `bootStrap` lists.
    pub fn can_burn(&self, block: Block) -> bool {
        let id = block.id();
        if block.on("waterlogged") {
            return false;
        }
        let wood = [
            "_planks",
            "_slab",
            "_fence",
            "_fence_gate",
            "_stairs",
            "_shelf",
            "_mosaic",
        ]
        .iter()
        .any(|suffix| {
            id.strip_suffix(suffix)
                .is_some_and(|wood| BURNING_WOODS.contains(&wood))
        });
        wood || self.in_tag(block, "logs_that_burn")
            || id.ends_with("_leaves")
            || id.ends_with("_wool")
            || (is_carpet(id) && id != "moss_carpet")
            || block.has("flower_amount")
            || matches!(
                id,
                "bamboo_block"
                    | "stripped_bamboo_block"
                    | "mangrove_roots"
                    | "bookshelf"
                    | "tnt"
                    | "short_grass"
                    | "grass"
                    | "fern"
                    | "dead_bush"
                    | "short_dry_grass"
                    | "tall_dry_grass"
                    | "sunflower"
                    | "lilac"
                    | "rose_bush"
                    | "peony"
                    | "tall_grass"
                    | "large_fern"
                    | "dandelion"
                    | "golden_dandelion"
                    | "poppy"
                    | "open_eyeblossom"
                    | "closed_eyeblossom"
                    | "blue_orchid"
                    | "allium"
                    | "azure_bluet"
                    | "red_tulip"
                    | "orange_tulip"
                    | "white_tulip"
                    | "pink_tulip"
                    | "oxeye_daisy"
                    | "cornflower"
                    | "lily_of_the_valley"
                    | "torchflower"
                    | "pitcher_plant"
                    | "wither_rose"
                    | "leaf_litter"
                    | "cactus_flower"
                    | "vine"
                    | "coal_block"
                    | "hay_block"
                    | "target"
                    | "pale_moss_block"
                    | "pale_moss_carpet"
                    | "pale_hanging_moss"
                    | "dried_kelp_block"
                    | "bamboo"
                    | "scaffolding"
                    | "lectern"
                    | "composter"
                    | "sweet_berry_bush"
                    | "beehive"
                    | "bee_nest"
                    | "cave_vines"
                    | "cave_vines_plant"
                    | "spore_blossom"
                    | "azalea"
                    | "flowering_azalea"
                    | "big_dripleaf"
                    | "big_dripleaf_stem"
                    | "small_dripleaf"
                    | "hanging_roots"
                    | "glow_lichen"
                    | "firefly_bush"
                    | "bush"
            )
    }

    /// `VegetationBlock.mayPlaceOn` and its overrides; `None` for a block
    /// that isn't a `VegetationBlock`.
    fn may_plant(&self, plant: Block, pos: BlockPos) -> Option<bool> {
        let ground = self.below(pos);
        let soil =
            self.in_any_tag(ground, &["dirt", "supports_vegetation"]) || ground.is("farmland");
        let id = plant.id();
        Some(match id {
            "azalea" | "flowering_azalea" | "mangrove_propagule" => soil || ground.is("clay"),
            "wheat"
            | "carrots"
            | "potatoes"
            | "beetroots"
            | "torchflower_crop"
            | "pumpkin_stem"
            | "melon_stem"
            | "attached_pumpkin_stem"
            | "attached_melon_stem"
            | "pitcher_crop" => self.in_tag(ground, "supports_crops") || ground.is("farmland"),
            "nether_wart" => ground.is("soul_sand"),
            "warped_fungus" | "crimson_fungus" => {
                soil || self.in_tag(ground, "nylium")
                    || matches!(ground.id(), "mycelium" | "soul_soil")
            }
            "warped_roots" | "crimson_roots" | "nether_sprouts" => {
                soil || self.in_tag(ground, "nylium") || ground.is("soul_soil")
            }
            "wither_rose" => {
                soil || matches!(ground.id(), "netherrack" | "soul_sand" | "soul_soil")
            }
            "dead_bush" | "short_dry_grass" | "tall_dry_grass" => self.in_any_tag(
                ground,
                &[
                    "dry_vegetation_may_place_on",
                    "supports_dry_vegetation",
                    "dead_bush_may_place_on",
                ],
            ),
            "cactus_flower" => {
                matches!(ground.id(), "cactus" | "farmland")
                    || ground.supports_center(Direction::Up)
            }
            "sea_pickle" => {
                let top = Direction::Up;
                ground.is_sturdy(top) || ground.collision().iter().any(|b| b[4] >= 1.0)
            }
            "seagrass" | "tall_seagrass" => {
                ground.is_sturdy(Direction::Up) && !ground.is("magma_block")
            }
            "leaf_litter" => ground.is_sturdy(Direction::Up),
            "lily_pad" => {
                (ground.is_water_source() || matches!(ground.id(), "ice" | "frosted_ice"))
                    && self.block(pos).data.fluid().kind == FluidKind::Empty
            }
            "small_dripleaf" => {
                self.in_any_tag(
                    ground,
                    &["small_dripleaf_placeable", "supports_small_dripleaf"],
                ) || (soil && self.block(pos).is_water_source())
            }
            "brown_mushroom" | "red_mushroom" => {
                self.in_any_tag(
                    ground,
                    &[
                        "mushroom_grow_block",
                        "overrides_mushroom_light_requirement",
                    ],
                ) || (self.raw_brightness(pos) < 13
                    && ground.data.light_props().can_occlude
                    && (ground.is_collision_full() || matches!(ground.id(), "mud" | "soul_sand")))
            }
            "short_grass" | "grass" | "fern" | "bush" | "firefly_bush" | "sweet_berry_bush"
            | "dandelion" | "golden_dandelion" | "torchflower" | "poppy" | "blue_orchid"
            | "allium" | "azure_bluet" | "red_tulip" | "orange_tulip" | "white_tulip"
            | "pink_tulip" | "oxeye_daisy" | "cornflower" | "lily_of_the_valley"
            | "open_eyeblossom" | "closed_eyeblossom" | "pink_petals" | "wildflowers"
            | "red_shrub" => soil,
            _ if id.ends_with("_sapling")
                && id != "bamboo_sapling"
                && !id.starts_with("potted") =>
            {
                soil
            }
            _ if is_double_plant(id) => soil,
            _ => return None,
        })
    }

    /// `BlockState.canSurvive`.
    pub fn can_survive(&self, block: Block, pos: BlockPos) -> bool {
        let below = self.below(pos);
        let facing = block.facing().unwrap_or(Direction::North);
        let behind = || self.beside(pos, facing.opposite());
        let id = block.id();
        let light = |least: u8| self.raw_brightness(pos) >= least;
        match id {
            "mangrove_propagule" if block.on("hanging") => self.above(pos).is("mangrove_leaves"),
            "wheat" | "carrots" | "potatoes" | "beetroots" | "torchflower_crop" => {
                light(8) && self.may_plant(block, pos) == Some(true)
            }
            _ if (is_double_plant(id) || id == "pitcher_crop") && block.get("half") == "upper" => {
                below.same_block(block) && below.get("half") == "lower"
            }
            "pitcher_crop" => light(8) && self.may_plant(block, pos) == Some(true),
            "tall_seagrass" => {
                self.block(pos).is_full_water() && self.may_plant(block, pos) == Some(true)
            }
            "bamboo" | "bamboo_sapling" => {
                self.in_any_tag(below, &["bamboo_plantable_on", "supports_bamboo"])
            }
            "big_dripleaf" | "big_dripleaf_stem" => {
                let above = self.above(pos);
                (below.is("big_dripleaf_stem")
                    || (id == "big_dripleaf" && below.is("big_dripleaf"))
                    || self.in_any_tag(below, &["big_dripleaf_placeable", "supports_big_dripleaf"]))
                    && (id == "big_dripleaf"
                        || matches!(above.id(), "big_dripleaf" | "big_dripleaf_stem"))
            }
            "bell" => match bell_direction(block).opposite() {
                Direction::Up => self.supports_center(pos.relative(Direction::Up), Direction::Down),
                dir => self.beside(pos, dir).is_sturdy(dir.opposite()),
            },
            "cactus" => {
                HORIZONTAL.into_iter().all(|dir| {
                    let side = self.beside(pos, dir);
                    !side.is_solid() && side.data.fluid().kind != FluidKind::Lava
                }) && (below.is("cactus") || self.in_any_tag(below, &["sand", "supports_cactus"]))
                    && !matches!(self.above(pos).id(), "water" | "lava")
            }
            "chorus_flower" => {
                below.is("chorus_plant")
                    || below.is("end_stone")
                    || (below.is_air() && {
                        let sides = HORIZONTAL.map(|dir| self.beside(pos, dir));
                        sides.iter().all(|s| s.is_air() || s.is("chorus_plant"))
                            && sides.iter().filter(|s| s.is("chorus_plant")).count() == 1
                    })
            }
            "chorus_plant" => self.chorus_plant_survives(pos),
            "cocoa" => {
                self.in_any_tag(self.beside(pos, facing), &["jungle_logs", "supports_cocoa"])
            }
            "dirt_path" | "farmland" => {
                let above = self.above(pos);
                !above.is_solid()
                    || is_fence_gate(above)
                    || (id == "farmland" && above.is("moving_piston"))
            }
            "fire" => {
                below.is_sturdy(Direction::Up)
                    || Direction::VALUES
                        .into_iter()
                        .any(|dir| self.can_burn(self.beside(pos, dir)))
            }
            "soul_fire" => self.in_tag(below, "soul_fire_base_blocks"),
            "frogspawn" => {
                below.is_water_source() && self.block(pos).data.fluid().kind == FluidKind::Empty
            }
            "pale_hanging_moss" => {
                let above = self.above(pos);
                above.same_block(block) || above.attaches(Direction::Down)
            }
            "hanging_roots" => self.above(pos).is_sturdy(Direction::Down),
            "pale_moss_carpet" if block.on("bottom") => !below.is_air(),
            "pale_moss_carpet" => below.same_block(block) && below.on("bottom"),
            "redstone_wire" => wire_survives_on(below),
            "repeater" | "comparator" => below.supports_rigid(),
            "scaffolding" => self.scaffolding_distance(pos) < MAX_DISTANCE,
            "snow" => {
                !self.in_any_tag(
                    below,
                    &["snow_layer_cannot_survive_on", "cannot_support_snow_layer"],
                ) && (self.in_any_tag(
                    below,
                    &["snow_layer_can_survive_on", "support_override_snow_layer"],
                ) || below.is_collision_face_full(Direction::Up)
                    || (below.is("snow") && below.int("layers") == 8))
            }
            "spore_blossom" => {
                self.supports_center(pos.relative(Direction::Up), Direction::Down)
                    && !self.block(pos).is_water()
            }
            "sugar_cane" => {
                below.is("sugar_cane")
                    || (self.in_any_tag(below, &["dirt", "sand", "supports_sugar_cane"])
                        && HORIZONTAL.into_iter().any(|dir| {
                            let side = self.beside(pos.relative(Direction::Down), dir);
                            side.is_water() || side.is("frosted_ice")
                        }))
            }
            "vine" => has_face(self.updated_vine(block, pos)),
            "cake" => below.is_solid(),
            _ if id.ends_with("_wall_hanging_sign") => true,
            _ if is_wall_attached(id) => behind().is_sturdy(facing),
            _ if id.ends_with("_wall_sign") || id.ends_with("_wall_banner") => behind().is_solid(),
            _ if id.ends_with("_hanging_sign") => self.above(pos).supports_center(Direction::Down),
            _ if id.ends_with("_banner")
                || id.ends_with("_sign")
                || id.ends_with("candle_cake") =>
            {
                below.is_solid()
            }
            _ if id.ends_with("_pressure_plate") => {
                below.supports_rigid() || below.supports_center(Direction::Up)
            }
            _ if id == "rail" || id.ends_with("_rail") => below.supports_rigid(),
            _ if id.ends_with("torch") || id == "candle" || id.ends_with("_candle") => {
                below.supports_center(Direction::Up)
            }
            _ if id.ends_with("lantern") && block.has("hanging") => {
                if block.on("hanging") {
                    self.supports_center(pos.relative(Direction::Up), Direction::Down)
                } else {
                    below.supports_center(Direction::Up)
                }
            }
            _ if is_carpet(id) => !below.is_air(),
            _ if is_door(block) => {
                if block.get("half") == "lower" {
                    below.is_sturdy(Direction::Up)
                } else {
                    below.same_block(block)
                }
            }
            _ if is_face_attached(id) => {
                let dir = face_attached_direction(block);
                self.beside(pos, dir.opposite()).is_sturdy(dir)
            }
            _ if is_multiface(id) => {
                has_face(block)
                    && Direction::VALUES
                        .into_iter()
                        .filter(|dir| block.on(dir.name()))
                        .all(|dir| self.beside(pos, dir).attaches(dir.opposite()))
            }
            _ if is_dripstone(id) => {
                let tip = block.dir("vertical_direction").unwrap_or(Direction::Up);
                self.dripstone_fits(block, pos, tip)
            }
            _ if is_coral_plant(id) => below.is_sturdy(Direction::Up),
            _ => {
                if let Some(Growth { head, body, dir }) = growth(id) {
                    let root = self.beside(pos, dir.opposite());
                    return !(head == "kelp" && root.is("magma_block"))
                        && (root.is(head) || root.is(body) || root.is_sturdy(dir));
                }
                self.may_plant(block, pos).unwrap_or(true)
            }
        }
    }

    fn chorus_plant_survives(&self, pos: BlockPos) -> bool {
        let below = self.below(pos);
        let boxed_in = !self.above(pos).is_air() && !below.is_air();
        for dir in HORIZONTAL {
            let side = pos.relative(dir);
            if self.block(side).is("chorus_plant") {
                if boxed_in {
                    return false;
                }
                if matches!(self.below(side).id(), "chorus_plant" | "end_stone") {
                    return true;
                }
            }
        }
        matches!(below.id(), "chorus_plant" | "end_stone")
    }

    /// `ScaffoldingBlock.getDistance`.
    pub fn scaffolding_distance(&self, pos: BlockPos) -> i32 {
        let below = self.below(pos);
        let mut distance = MAX_DISTANCE;
        if below.is("scaffolding") {
            distance = below.int("distance");
        } else if below.is_sturdy(Direction::Up) {
            return 0;
        }
        for dir in HORIZONTAL {
            let side = self.beside(pos, dir);
            if side.is("scaffolding") {
                distance = distance.min(side.int("distance") + 1);
                if distance == 1 {
                    break;
                }
            }
        }
        distance
    }

    /// `PointedDripstoneBlock.isValidPointedDripstonePlacement`.
    pub fn dripstone_fits(&self, block: Block, pos: BlockPos, tip: Direction) -> bool {
        let root = self.beside(pos, tip.opposite());
        root.is_sturdy(tip) || points(block, root, tip)
    }

    /// `PointedDripstoneBlock.calculateDripstoneThickness`.
    pub fn dripstone_thickness(
        &self,
        block: Block,
        pos: BlockPos,
        tip: Direction,
        merge: bool,
    ) -> &'static str {
        let ahead = self.beside(pos, tip);
        if points(block, ahead, tip.opposite()) {
            if merge || ahead.get("thickness") == "tip_merge" {
                "tip_merge"
            } else {
                "tip"
            }
        } else if !points(block, ahead, tip) {
            "tip"
        } else if matches!(ahead.get("thickness"), "tip" | "tip_merge") {
            "frustum"
        } else if points(block, self.beside(pos, tip.opposite()), tip) {
            "middle"
        } else {
            "base"
        }
    }

    /// `VineBlock.canSupportAtFace`.
    pub fn vine_holds(&self, pos: BlockPos, dir: Direction) -> bool {
        if dir == Direction::Down {
            return false;
        }
        if self.beside(pos, dir).attaches(dir.opposite()) {
            return true;
        }
        let above = self.above(pos);
        is_horizontal(dir) && above.is("vine") && above.on(dir.name())
    }

    /// `VineBlock.getUpdatedState`, which asks the block above for its top.
    fn updated_vine(&self, block: Block, pos: BlockPos) -> Block {
        let mut vine = block;
        if vine.on("up") {
            vine = vine.with_on("up", self.above(pos).attaches(Direction::Up));
        }
        for dir in HORIZONTAL {
            if vine.on(dir.name()) {
                vine = vine.with_on(dir.name(), self.vine_holds(pos, dir));
            }
        }
        vine
    }

    /// `MossyCarpetBlock.getUpdatedState`.
    pub fn updated_moss_carpet(&self, block: Block, pos: BlockPos, grow: bool) -> Block {
        let base = block.on("bottom");
        let (above, below) = (self.above(pos), self.below(pos));
        let mut carpet = block;
        for dir in HORIZONTAL {
            let side = dir.name();
            let mut height = if !self.beside(pos, dir).attaches(dir.opposite()) {
                "none"
            } else if grow || base {
                "low"
            } else {
                carpet.get(side)
            };
            if height == "low" {
                if above.same_block(block) && above.get(side) != "none" && !above.on("bottom") {
                    height = "tall";
                }
                if !base && below.same_block(block) && below.get(side) == "none" {
                    height = "none";
                }
            }
            carpet = carpet.with(side, height);
        }
        carpet
    }

    /// `NoteBlock.setInstrument`.
    pub fn with_instrument(&self, block: Block, pos: BlockPos) -> Block {
        let above = self.instrument(self.above(pos));
        if is_head_instrument(above) {
            return block.with("instrument", above);
        }
        let below = self.instrument(self.below(pos));
        let below = if is_head_instrument(below) {
            "harp"
        } else {
            below
        };
        block.with("instrument", below)
    }

    /// `BlockState.instrument`: what a note block over (or a head on) this
    /// block plays. By name and tool, which the table has no say on.
    fn instrument(&self, block: Block) -> &'static str {
        let id = block.id();
        let ends = |suffixes: &[&str]| suffixes.iter().any(|s| id.ends_with(s));
        match id {
            "clay" => "flute",
            "gold_block" => "bell",
            "packed_ice" => "chime",
            "soul_sand" => "cow_bell",
            "iron_block" => "iron_xylophone",
            "bone_block" => "xylophone",
            "emerald_block" => "bit",
            "hay_block" => "banjo",
            "glowstone" => "pling",
            "pumpkin" => "didgeridoo",
            "skeleton_skull" => "skeleton",
            "wither_skeleton_skull" => "wither_skeleton",
            "zombie_head" => "zombie",
            "creeper_head" => "creeper",
            "dragon_head" => "dragon",
            "piglin_head" => "piglin",
            "player_head" => "custom_head",
            "sand" | "red_sand" | "gravel" | "suspicious_sand" | "suspicious_gravel"
            | "heavy_core" => "snare",
            "sea_lantern" | "beacon" | "conduit" => "hat",
            "bedrock"
            | "creaking_heart"
            | "end_portal_frame"
            | "reinforced_deepslate"
            | "resin_block"
            | "trial_spawner"
            | "vault" => "basedrum",
            "melon" | "bamboo" | "ladder" | "vine" | "chorus_flower" | "chorus_plant"
            | "carved_pumpkin" | "jack_o_lantern" | "cocoa" | "big_dripleaf"
            | "big_dripleaf_stem" | "glow_lichen" => "harp",
            _ if ends(&["_wool"]) => "guitar",
            _ if ends(&["_concrete_powder"]) => "snare",
            _ if ends(&["glass", "glass_pane"]) => "hat",
            _ if ends(&["_button"]) => "harp",
            _ if self.in_tag(block, "mineable/axe") => "bass",
            _ if ends(&["_ore"]) || id.starts_with("raw_") => "basedrum",
            "ancient_debris"
            | "amethyst_block"
            | "budding_amethyst"
            | "anvil"
            | "chipped_anvil"
            | "damaged_anvil"
            | "bell"
            | "blue_ice"
            | "ice"
            | "brewing_stand"
            | "crafter"
            | "diamond_block"
            | "grindstone"
            | "heavy_weighted_pressure_plate"
            | "light_weighted_pressure_plate"
            | "hopper"
            | "iron_door"
            | "iron_trapdoor"
            | "lapis_block"
            | "lodestone"
            | "netherite_block"
            | "packed_mud"
            | "piston"
            | "sticky_piston"
            | "piston_head"
            | "redstone_block"
            | "rail" => "harp",
            _ if id.contains("copper")
                || id.starts_with("infested_")
                || ends(&[
                    "shulker_box",
                    "_bars",
                    "chain",
                    "lantern",
                    "lightning_rod",
                    "_cluster",
                    "_bud",
                    "cauldron",
                    "_rail",
                ]) =>
            {
                "harp"
            }
            _ if self.in_tag(block, "mineable/pickaxe") => "basedrum",
            _ => "harp",
        }
    }

    /// `ConcretePowderBlock.touchesLiquid`.
    pub fn touches_water(&self, pos: BlockPos) -> bool {
        Direction::VALUES.into_iter().any(|dir| {
            let side = self.beside(pos, dir);
            (dir != Direction::Down || self.block(pos).is_water())
                && side.is_water()
                && !side.is_sturdy(dir.opposite())
        })
    }

    /// `FenceBlock.connectsTo` the block on the `dir` side.
    pub fn fence_connects(&self, fence: Block, side: Block, dir: Direction) -> bool {
        let wooden = |block| self.in_tag(block, "wooden_fences");
        (self.in_tag(side, "fences") && wooden(side) == wooden(fence))
            || gate_connects(side, dir)
            || (side.is_sturdy(dir.opposite()) && !self.is_connection_exception(side))
    }

    /// `IronBarsBlock.attachsTo`.
    pub fn pane_connects(&self, side: Block, dir: Direction) -> bool {
        is_pane(side)
            || self.in_tag(side, "walls")
            || (side.is_sturdy(dir.opposite()) && !self.is_connection_exception(side))
    }

    /// `WallBlock.connectsTo`.
    pub fn wall_connects(&self, side: Block, dir: Direction) -> bool {
        self.pane_connects(side, dir) || gate_connects(side, dir)
    }

    /// `Block.isExceptionForConnection`.
    fn is_connection_exception(&self, block: Block) -> bool {
        block.id().ends_with("_leaves")
            || matches!(
                block.id(),
                "barrier" | "carved_pumpkin" | "jack_o_lantern" | "melon" | "pumpkin"
            )
            || self.in_tag(block, "shulker_boxes")
    }

    /// `WallBlock.updateShape`: the sides' heights and the post, from which
    /// of `HORIZONTAL` it connects to.
    pub fn wall_with_sides(&self, wall: Block, above: Block, sides: [bool; 4]) -> Block {
        /// `TEST_SHAPES_WALL`, by `HORIZONTAL`, and `TEST_SHAPE_POST`.
        const SIDES: [FaceRect; 4] = [
            [7.0, 0.0, 9.0, 9.0],
            [7.0, 7.0, 16.0, 9.0],
            [7.0, 7.0, 9.0, 16.0],
            [0.0, 7.0, 9.0, 9.0],
        ];
        const POST: FaceRect = [7.0, 7.0, 9.0, 9.0];
        let covered = |rect: FaceRect| {
            face_covers(
                above.collision(),
                Direction::Down,
                &[rect.map(|v| v / 16.0)],
            )
        };
        let heights: [&str; 4] = std::array::from_fn(|i| match (sides[i], covered(SIDES[i])) {
            (false, _) => "none",
            (true, true) => "tall",
            (true, false) => "low",
        });
        let wall = HORIZONTAL
            .iter()
            .zip(heights)
            .fold(wall, |wall, (dir, height)| wall.with(dir.name(), height));
        // `shouldRaisePost`.
        let [north, east, south, west] = sides;
        let under_post = above.id().ends_with("_wall") && above.on("up");
        let post = if under_post || north != south || east != west || !(north || east) {
            true
        } else if (heights[0] == "tall" && heights[2] == "tall")
            || (heights[1] == "tall" && heights[3] == "tall")
        {
            false
        } else {
            self.in_tag(above, "wall_post_override") || covered(POST)
        };
        wall.with_on("up", post)
    }

    /// `StairBlock.getStairsShape`.
    pub fn stairs_shape(&self, stairs: Block, pos: BlockPos) -> &'static str {
        let Some(facing) = stairs.facing() else {
            return "straight";
        };
        let turned = |other: Block| -> Option<Direction> {
            (is_stairs(other) && other.get("half") == stairs.get("half"))
                .then(|| other.facing())
                .flatten()
                .filter(|dir| dir.axis() != facing.axis())
        };
        // `canTakeShape`.
        let free = |dir: Direction| {
            let side = self.beside(pos, dir);
            !is_stairs(side)
                || side.get("facing") != stairs.get("facing")
                || side.get("half") != stairs.get("half")
        };
        if let Some(dir) = turned(self.beside(pos, facing))
            && free(dir.opposite())
        {
            return if dir == counter_clockwise(facing) {
                "outer_left"
            } else {
                "outer_right"
            };
        }
        if let Some(dir) = turned(self.beside(pos, facing.opposite()))
            && free(dir)
        {
            return if dir == counter_clockwise(facing) {
                "inner_left"
            } else {
                "inner_right"
            };
        }
        "straight"
    }

    /// `BaseFireBlock.getState`: soul fire or fire, reaching for what burns.
    pub fn fire_at(&self, pos: BlockPos) -> Option<Block> {
        let below = self.below(pos);
        if self.in_tag(below, "soul_fire_base_blocks") {
            return self.default_of("soul_fire");
        }
        let fire = self.default_of("fire")?;
        if self.can_burn(below) || below.is_sturdy(Direction::Up) {
            return Some(fire);
        }
        Some(Direction::VALUES.into_iter().fold(fire, |fire, dir| {
            fire.with_on(dir.name(), self.can_burn(self.beside(pos, dir)))
        }))
    }

    /// `RedStoneWireBlock.getConnectionState`.
    pub fn wire_connections(&self, wire: Block, pos: BlockPos) -> Block {
        let was_dot = is_dot(wire);
        let mut new = HORIZONTAL
            .iter()
            .fold(wire, |wire, dir| wire.with(dir.name(), "none"));
        // `getMissingConnections`.
        let open_above = !self.above(pos).is_conductor();
        for dir in HORIZONTAL {
            new = new.with(dir.name(), self.wire_side(pos, dir, open_above));
        }
        if was_dot && is_dot(new) {
            return new;
        }
        let [north, east, south, west] = HORIZONTAL.map(|dir| wire_connected(new, dir));
        let mut straighten = |side: &str, connected: bool, across: bool| {
            if !connected && !across {
                new = new.with(side, "side");
            }
        };
        straighten("west", west, north || south);
        straighten("east", east, north || south);
        straighten("north", north, east || west);
        straighten("south", south, east || west);
        new
    }

    /// `RedStoneWireBlock.getConnectingSide`.
    fn wire_side(&self, pos: BlockPos, dir: Direction, open_above: bool) -> &'static str {
        let side_pos = pos.relative(dir);
        let side = self.block(side_pos);
        if open_above
            && (side.id().ends_with("_trapdoor") || wire_survives_on(side))
            && wire_joins(self.above(side_pos), None)
        {
            return if side.is_sturdy(dir.opposite()) {
                "up"
            } else {
                "side"
            };
        }
        let joins = wire_joins(side, Some(dir))
            || (!side.is_conductor() && wire_joins(self.below(side_pos), None));
        if joins { "side" } else { "none" }
    }

    /// `BlockState.updateShape` on the client: `block` after its neighbour
    /// on the `dir` side became `neighbour`. A block left without support
    /// comes back as it was, since only the server breaks it.
    pub fn updated_shape(
        &self,
        block: Block,
        pos: BlockPos,
        dir: Direction,
        neighbour_pos: BlockPos,
        neighbour: Block,
    ) -> Block {
        let id = block.id();
        let survives = || self.can_survive(block, pos);
        match id {
            "bamboo_sapling" if dir == Direction::Up && neighbour.is("bamboo") && survives() => {
                neighbour_default(self, "bamboo", block)
            }
            "bamboo"
                if dir == Direction::Up
                    && neighbour.is("bamboo")
                    && neighbour.int("age") > block.int("age") =>
            {
                block.with("age", "1")
            }
            "bell" => self.updated_bell(block, pos, dir, neighbour),
            "big_dripleaf" if dir == Direction::Up && neighbour.is("big_dripleaf") => self
                .default_of("big_dripleaf_stem")
                .map_or(block, |stem| stem.with_properties_of(block)),
            "campfire" | "soul_campfire" if dir == Direction::Down => {
                block.with_on("signal_fire", neighbour.is("hay_block"))
            }
            "chorus_plant" if survives() => block.with_on(
                dir.name(),
                matches!(neighbour.id(), "chorus_plant" | "chorus_flower")
                    || (dir == Direction::Down && neighbour.is("end_stone")),
            ),
            "fire" if survives() => match self.fire_at(pos) {
                Some(fire) if fire.is("fire") => fire.with("age", block.get("age")),
                fire => fire.unwrap_or(block),
            },
            "pale_hanging_moss" => block.with_on("tip", !self.below(pos).same_block(block)),
            "pale_moss_carpet" if survives() => {
                let carpet = self.updated_moss_carpet(block, pos, false);
                let shown = carpet.on("bottom")
                    || HORIZONTAL
                        .iter()
                        .any(|dir| carpet.get(dir.name()) != "none");
                if shown { carpet } else { block }
            }
            "note_block" if !is_horizontal(dir) => self.with_instrument(block, pos),
            "redstone_wire" => self.updated_wire(block, pos, dir),
            "grass_block" | "podzol" | "mycelium" if dir == Direction::Up => {
                block.with_on("snowy", self.in_tag(neighbour, "snow"))
            }
            "tripwire" if is_horizontal(dir) => {
                block.with_on(dir.name(), tripwire_joins(neighbour, dir))
            }
            "vine" if dir != Direction::Down => {
                let vine = self.updated_vine(block, pos);
                if has_face(vine) { vine } else { block }
            }
            "brown_mushroom_block" | "red_mushroom_block" | "mushroom_stem"
                if neighbour.same_block(block) =>
            {
                block.with_on(dir.name(), false)
            }
            "attached_pumpkin_stem" | "attached_melon_stem" if block.facing() == Some(dir) => {
                let fruit = id.trim_start_matches("attached_").trim_end_matches("_stem");
                match self.default_of(id.trim_start_matches("attached_")) {
                    Some(stem) if !neighbour.is(fruit) => stem.with("age", "7"),
                    _ => block,
                }
            }
            _ if id.ends_with("_bed") => {
                let other_half = block.facing().map(|facing| match block.get("part") {
                    "foot" => facing,
                    _ => facing.opposite(),
                });
                if other_half == Some(dir)
                    && neighbour.same_block(block)
                    && neighbour.get("part") != block.get("part")
                {
                    block.with("occupied", neighbour.get("occupied"))
                } else {
                    block
                }
            }
            _ if is_chest(id) => updated_chest(block, dir, neighbour),
            _ if id.ends_with("_concrete_powder") => {
                if self.touches_water(pos) {
                    neighbour_default(self, id.trim_end_matches("_powder"), block)
                } else {
                    block
                }
            }
            _ if is_door(block) => {
                let lower = block.get("half") == "lower";
                let other_half = if lower {
                    Direction::Up
                } else {
                    Direction::Down
                };
                if dir == other_half
                    && is_door(neighbour)
                    && neighbour.get("half") != block.get("half")
                {
                    neighbour.with("half", block.get("half"))
                } else {
                    block
                }
            }
            _ if is_dripstone(id) => {
                let Some(tip) = block.dir("vertical_direction") else {
                    return block;
                };
                if is_horizontal(dir) || (dir == tip.opposite() && !survives()) {
                    return block;
                }
                let merge = block.get("thickness") == "tip_merge";
                block.with(
                    "thickness",
                    self.dripstone_thickness(block, pos, tip, merge),
                )
            }
            _ if is_multiface(id) => {
                if !block.on(dir.name()) || neighbour.attaches(dir.opposite()) {
                    return block;
                }
                let bare = block.with_on(dir.name(), false);
                if has_face(bare) { bare } else { block }
            }
            _ if id.ends_with("_fence") && is_horizontal(dir) => {
                block.with_on(dir.name(), self.fence_connects(block, neighbour, dir))
            }
            _ if is_fence_gate(block) => {
                if block
                    .facing()
                    .is_none_or(|f| clockwise(f).axis() != dir.axis())
                {
                    return block;
                }
                let wall = self.in_tag(neighbour, "walls")
                    || self.in_tag(self.beside(pos, dir.opposite()), "walls");
                block.with_on("in_wall", wall)
            }
            _ if is_pane(block) && is_horizontal(dir) => {
                block.with_on(dir.name(), self.pane_connects(neighbour, dir))
            }
            _ if id.ends_with("_wall") && dir != Direction::Down => {
                let sides = HORIZONTAL.map(|side| {
                    if side == dir {
                        self.wall_connects(neighbour, dir)
                    } else {
                        block.get(side.name()) != "none"
                    }
                });
                let above = if dir == Direction::Up {
                    neighbour
                } else {
                    self.above(pos)
                };
                self.wall_with_sides(block, above, sides)
            }
            _ if is_stairs(block) && is_horizontal(dir) => {
                block.with("shape", self.stairs_shape(block, pos))
            }
            _ => match growth(id) {
                Some(growth) => self.updated_growth(block, pos, dir, neighbour, growth),
                None => {
                    debug_assert_eq!(neighbour_pos, pos.relative(dir));
                    block
                }
            },
        }
    }

    /// `GrowingPlantHeadBlock.updateShape` and `GrowingPlantBodyBlock`'s.
    fn updated_growth(
        &self,
        block: Block,
        pos: BlockPos,
        dir: Direction,
        neighbour: Block,
        growth: Growth,
    ) -> Block {
        let part = |block: Block| block.is(growth.head) || block.is(growth.body);
        // Cave vines keep their berries.
        let turned = |id: &str| {
            self.default_of(id)
                .map_or(block, |new| new.with("berries", block.get("berries")))
        };
        if block.is(growth.body) {
            return if dir == growth.dir && !part(neighbour) {
                // Of a random age.
                turned(growth.head)
            } else {
                block
            };
        }
        let covered = (dir == growth.dir.opposite()
            && self.can_survive(block, pos)
            && part(self.beside(pos, growth.dir)))
            || (dir == growth.dir && part(neighbour));
        if covered { turned(growth.body) } else { block }
    }

    /// `BellBlock.updateShape`.
    fn updated_bell(&self, bell: Block, pos: BlockPos, dir: Direction, side: Block) -> Block {
        let attachment = bell.get("attachment");
        let support = bell_direction(bell).opposite();
        if support == dir && attachment != "double_wall" && !self.can_survive(bell, pos) {
            return bell;
        }
        let Some(facing) = bell.facing().filter(|f| f.axis() == dir.axis()) else {
            return bell;
        };
        if attachment == "double_wall" && !side.is_sturdy(dir) {
            return bell
                .with("attachment", "single_wall")
                .with_dir("facing", dir.opposite());
        }
        if attachment == "single_wall" && support.opposite() == dir && side.is_sturdy(facing) {
            return bell.with("attachment", "double_wall");
        }
        bell
    }

    /// `RedStoneWireBlock.updateShape`.
    fn updated_wire(&self, wire: Block, pos: BlockPos, dir: Direction) -> Block {
        match dir {
            Direction::Down => wire,
            Direction::Up => self.wire_connections(wire, pos),
            _ => {
                let open_above = !self.above(pos).is_conductor();
                let side = self.wire_side(pos, dir, open_above);
                if (side != "none") == wire_connected(wire, dir) && !is_cross(wire) {
                    return wire.with(dir.name(), side);
                }
                let cross = wire_cross(wire).with(dir.name(), side);
                self.wire_connections(cross, pos)
            }
        }
    }
}

/// `block`'s replacement by default state, or itself in a version without.
fn neighbour_default(level: &Level, id: &str, block: Block) -> Block {
    level.default_of(id).unwrap_or(block)
}

fn is_coral_plant(id: &str) -> bool {
    id.ends_with("_coral") || id.ends_with("_coral_fan")
}

pub(super) fn is_stairs(block: Block) -> bool {
    block.id().ends_with("_stairs")
}

pub(super) fn has_face(block: Block) -> bool {
    FACES.iter().any(|face| block.on(face))
}

/// `isPointedDripstoneWithDirection`.
fn points(dripstone: Block, block: Block, tip: Direction) -> bool {
    block.same_block(dripstone) && block.dir("vertical_direction") == Some(tip)
}

/// `BellBlock.getConnectedDirection`: away from what the bell hangs on.
fn bell_direction(bell: Block) -> Direction {
    match bell.get("attachment") {
        "floor" => Direction::Up,
        "ceiling" => Direction::Down,
        _ => bell.facing().unwrap_or(Direction::North).opposite(),
    }
}

/// `!NoteBlockInstrument.worksAboveNoteBlock` is every block's sound; the
/// heads' play from above.
fn is_head_instrument(instrument: &str) -> bool {
    matches!(
        instrument,
        "skeleton" | "wither_skeleton" | "zombie" | "creeper" | "dragon" | "piglin" | "custom_head"
    )
}

/// `FenceGateBlock.connectsToDirection`.
fn gate_connects(gate: Block, dir: Direction) -> bool {
    is_fence_gate(gate)
        && gate
            .facing()
            .is_some_and(|facing| facing.axis() == clockwise(dir).axis())
}

/// `ChestBlock.getConnectedDirection`: where the chest's other half is.
pub(super) fn chest_partner_direction(chest: Block) -> Direction {
    let facing = chest.facing().unwrap_or(Direction::North);
    if chest.get("type") == "left" {
        clockwise(facing)
    } else {
        counter_clockwise(facing)
    }
}

/// `chestCanConnectTo`: its own kind, or any copper chest for a copper one.
pub(super) fn chests_join(chest: Block, other: Block) -> bool {
    chest.same_block(other)
        || (chest.id().ends_with("copper_chest") && other.id().ends_with("copper_chest"))
}

/// `ChestBlock.updateShape` and `CopperChestBlock`'s.
fn updated_chest(chest: Block, dir: Direction, neighbour: Block) -> Block {
    let single = |chest: Block| chest.get("type") == "single";
    let mut new = chest;
    if chests_join(chest, neighbour) && is_horizontal(dir) {
        if single(chest)
            && !single(neighbour)
            && chest.facing() == neighbour.facing()
            && chest_partner_direction(neighbour) == dir.opposite()
        {
            let half = if neighbour.get("type") == "left" {
                "right"
            } else {
                "left"
            };
            new = chest.with("type", half);
        }
    } else if chest_partner_direction(chest) == dir {
        new = chest.with("type", "single");
    }
    // The halves of a copper chest are always of one age.
    if chest.id().ends_with("copper_chest")
        && chests_join(chest, neighbour)
        && !single(new)
        && chest_partner_direction(new) == dir
    {
        return neighbour.with_properties_of(new);
    }
    new
}

/// `TripWireBlock.shouldConnectTo`.
pub(super) fn tripwire_joins(side: Block, dir: Direction) -> bool {
    side.is("tripwire") || (side.is("tripwire_hook") && side.facing() == Some(dir.opposite()))
}

/// `RedStoneWireBlock.canSurviveOn`.
fn wire_survives_on(ground: Block) -> bool {
    ground.is_sturdy(Direction::Up) || ground.is("hopper")
}

/// `RedStoneWireBlock.shouldConnectTo`; no direction for a wire above or
/// below.
fn wire_joins(block: Block, dir: Option<Direction>) -> bool {
    let id = block.id();
    match id {
        "redstone_wire" => true,
        "repeater" => dir.is_some_and(|dir| {
            block
                .facing()
                .is_some_and(|facing| facing.axis() == dir.axis())
        }),
        "observer" => dir.is_some() && block.facing() == dir,
        "test_block" => dir.is_some() && block.get("mode") == "start",
        _ => dir.is_some() && is_signal_source(id),
    }
}

/// `isSignalSource`, which a test block is only in its start mode.
pub(super) fn is_signal_source(id: &str) -> bool {
    matches!(
        id,
        "redstone_block"
            | "redstone_torch"
            | "redstone_wall_torch"
            | "comparator"
            | "lever"
            | "daylight_detector"
            | "detector_rail"
            | "target"
            | "trapped_chest"
            | "tripwire_hook"
            | "jukebox"
            | "lectern"
            | "sculk_sensor"
            | "calibrated_sculk_sensor"
            | "test_block"
    ) || id.ends_with("_button")
        || id.ends_with("_pressure_plate")
        || id.ends_with("lightning_rod")
}

pub(super) fn wire_connected(wire: Block, dir: Direction) -> bool {
    wire.get(dir.name()) != "none"
}

pub(super) fn is_dot(wire: Block) -> bool {
    HORIZONTAL.iter().all(|dir| !wire_connected(wire, *dir))
}

pub(super) fn is_cross(wire: Block) -> bool {
    HORIZONTAL.iter().all(|dir| wire_connected(wire, *dir))
}

/// `RedStoneWireBlock.crossState` at the wire's power.
pub(super) fn wire_cross(wire: Block) -> Block {
    HORIZONTAL
        .iter()
        .fold(wire, |wire, dir| wire.with(dir.name(), "side"))
}
