//! Placing a block from the hand as vanilla's client works it out:
//! `BlockPlaceContext`, `BlockItem.place` and its subclasses, and every
//! block's `getStateForPlacement`.

use azalea_block::BlockState;
use azalea_inventory::ItemStackData;
use azalea_inventory::components::BlockState as BlockStateProperties;
use azalea_registry::builtin::ItemKind;
use glam::DVec3;

use super::block_level::{Block, HORIZONTAL, Level, clockwise, counter_clockwise, is_horizontal};
use super::block_rules::{
    Growth, MAX_DISTANCE, chest_partner_direction, chests_join, growth, is_chest, is_double_plant,
    is_dripstone, is_fence_gate, is_multiface, is_stairs, tripwire_joins, wire_cross,
};
use super::block_use::{Clicker, component, item_id};
use super::entity_use::UseResult;
use super::interaction::BlockHitResult;
use crate::physics::aabb::Aabb;
use crate::physics::movement::{mth_cos, mth_sin};
use crate::position::BlockPos;
use crate::world::block::model::Direction;

/// `Block.UPDATE_ALL_IMMEDIATE`, what most blocks are set with.
const PLACE_FLAGS: u32 = 11;

/// `BlockPlaceContext`: where the held block would go.
#[derive(Clone, Copy)]
pub(super) struct PlaceContext<'a> {
    by: &'a Clicker<'a>,
    /// The block the held item places, if it is a `BlockItem`.
    held_block: Option<&'static str>,
    hand_empty: bool,
    /// `getClickedPos`: the clicked cell, or the one beside it.
    pub pos: BlockPos,
    face: Direction,
    hit: DVec3,
    inside: bool,
    /// `replacingClickedOnBlock`.
    replaces: bool,
}

impl<'a> PlaceContext<'a> {
    pub fn new(
        by: &'a Clicker<'a>,
        level: &Level,
        stack: Option<&ItemStackData>,
        hit: BlockHitResult,
    ) -> Self {
        let mut context = Self {
            by,
            held_block: stack.and_then(|stack| placed_block(level, stack.kind)),
            hand_empty: stack.is_none(),
            pos: hit.block_pos,
            face: hit.face,
            hit: hit.hit_point,
            inside: hit.inside,
            replaces: true,
        };
        if !context.can_replace(level, level.block(hit.block_pos)) {
            context.replaces = false;
            context.pos = hit.block_pos.relative(hit.face);
        }
        context
    }

    /// `BlockPlaceContext.at`: the cell itself, clicked on its `dir` side.
    fn at(self, pos: BlockPos, dir: Direction) -> Self {
        let [x, y, z] = dir.offset().map(f64::from);
        let centre = DVec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)) + 0.5;
        Self {
            pos,
            face: dir,
            hit: centre + DVec3::new(x, y, z) * 0.5,
            inside: false,
            replaces: true,
            ..self
        }
    }

    /// `BlockPlaceContext.canPlace`.
    pub fn can_place(&self, level: &Level) -> bool {
        self.replaces || self.can_replace(level, level.block(self.pos))
    }

    /// `BlockBehaviour.canBeReplaced(state, context)` and its overrides.
    fn can_replace(&self, level: &Level, block: Block) -> bool {
        let id = block.id();
        let same = self.held_block == Some(id);
        let more = |key: &str| !self.by.sneaking && same && block.int(key) < 4;
        match id {
            "scaffolding" => return same,
            "end_gateway" | "end_portal" | "pitcher_crop" => return false,
            "sea_pickle" if more("pickles") => return true,
            "turtle_egg" if more("eggs") => return true,
            "leaf_litter" if more("segment_amount") => return true,
            _ if more("candles") && block.has("candles") => return true,
            _ if more("flower_amount") && block.has("flower_amount") => return true,
            _ if is_multiface(id) => {
                return !same
                    || Direction::VALUES
                        .iter()
                        .any(|dir| block.get(dir.name()) == "false");
            }
            "snow" => {
                let layers = block.int("layers");
                return if same && layers < 8 {
                    !self.replaces || self.face == Direction::Up
                } else {
                    layers == 1
                };
            }
            "vine" => {
                let clicked = level.block(self.pos);
                if clicked.is("vine") {
                    let sides = HORIZONTAL.iter().filter(|dir| clicked.on(dir.name()));
                    return sides.count() + usize::from(clicked.on("up")) < 5;
                }
            }
            _ if id.ends_with("_slab") => {
                let kind = block.get("type");
                if kind == "double" || !same {
                    return false;
                }
                if !self.replaces {
                    return true;
                }
                let upper = self.hit.y - f64::from(self.pos.y) > 0.5;
                let side = is_horizontal(self.face);
                return if kind == "bottom" {
                    self.face == Direction::Up || (upper && side)
                } else {
                    self.face == Direction::Down || (!upper && side)
                };
            }
            _ => {}
        }
        block.data.replaceable() && (self.hand_empty || !same)
    }

    /// `getHorizontalDirection`.
    pub fn horizontal(&self) -> Direction {
        horizontal_direction(self.by.look.y_rot_deg())
    }

    /// `getNearestLookingDirections`: the way the player looks first, or the
    /// clicked block when it stays.
    fn looking(&self) -> [Direction; 6] {
        let mut dirs = self.ordered_by_nearest();
        if !self.replaces {
            let behind = self.face.opposite();
            let at = dirs.iter().position(|dir| *dir == behind).unwrap_or(0);
            dirs[..=at].rotate_right(1);
        }
        dirs
    }

    /// `getNearestLookingDirection`.
    fn nearest(&self) -> Direction {
        self.ordered_by_nearest()[0]
    }

    /// `Direction.orderedByNearest`.
    fn ordered_by_nearest(&self) -> [Direction; 6] {
        const DEG_TO_RAD: f32 = std::f32::consts::PI / 180.0;
        let pitch = self.by.view.x_rot_deg() * DEG_TO_RAD;
        let yaw = -self.by.view.y_rot_deg() * DEG_TO_RAD;
        let (sin_x, cos_x) = (mth_sin(pitch), mth_cos(pitch));
        let (sin_y, cos_y) = (mth_sin(yaw), mth_cos(yaw));
        let east = if sin_y > 0.0 {
            Direction::East
        } else {
            Direction::West
        };
        let up = if sin_x < 0.0 {
            Direction::Up
        } else {
            Direction::Down
        };
        let south = if cos_y > 0.0 {
            Direction::South
        } else {
            Direction::North
        };
        let (x, y, z) = (sin_y.abs(), sin_x.abs(), cos_y.abs());
        let (flat_x, flat_z) = (x * cos_x, z * cos_x);
        let [a, b, c] = if x > z {
            if y > flat_x {
                [up, east, south]
            } else if flat_z > y {
                [east, south, up]
            } else {
                [east, up, south]
            }
        } else if y > flat_z {
            [up, south, east]
        } else if flat_x > y {
            [south, east, up]
        } else {
            [south, up, east]
        };
        [a, b, c, c.opposite(), b.opposite(), a.opposite()]
    }

    /// `getClickLocation().y` over the bottom of the placed cell.
    fn upper_half(&self) -> bool {
        self.hit.y - f64::from(self.pos.y) > 0.5
    }

    /// The first state facing where the player looks that stays, `facing`
    /// set by `face`.
    fn first_surviving(
        &self,
        level: &Level,
        block: Block,
        face: impl Fn(Direction) -> Direction,
    ) -> Option<Block> {
        self.looking()
            .into_iter()
            .filter(|dir| is_horizontal(*dir))
            .map(|dir| block.with_dir("facing", face(dir)))
            .find(|state| level.can_survive(*state, self.pos))
    }

    /// `Block.getStateForPlacement` of the block `id`.
    #[allow(clippy::too_many_lines)]
    fn state_for(&self, level: &Level, id: &str) -> Option<Block> {
        let pos = self.pos;
        let default = level.default_of(id)?;
        let here = level.block(pos);
        // What most waterloggable blocks take from the cell; a light has no
        // `getStateForPlacement` to do so.
        let water = here.is_water_source() && id != "light";
        let block = default.with_on("waterlogged", water);
        let ahead = self.horizontal();
        let face = self.face;
        let signal = || level.has_neighbour_signal(pos);
        let ends = |suffix: &str| id.ends_with(suffix);
        Some(match id {
            "anvil" | "chipped_anvil" | "damaged_anvil" => {
                block.with_dir("facing", clockwise(ahead))
            }
            "calibrated_sculk_sensor" | "decorated_pot" => block.with_dir("facing", ahead),
            "campfire" | "soul_campfire" => block
                .with_dir("facing", ahead)
                .with_on("signal_fire", level.below(pos).is("hay_block"))
                .with_on("lit", !block.on("waterlogged")),
            "barrel"
            | "dispenser"
            | "dropper"
            | "command_block"
            | "chain_command_block"
            | "repeating_command_block"
            | "piston"
            | "sticky_piston" => block.with_dir("facing", self.nearest().opposite()),
            "observer" => block.with_dir("facing", self.nearest()),
            "crafter" => {
                let front = self.nearest().opposite();
                let top = match front {
                    Direction::Down => ahead.opposite(),
                    Direction::Up => ahead,
                    _ => Direction::Up,
                };
                block
                    .with("orientation", &format!("{}_{}", front.name(), top.name()))
                    .with_on("triggered", signal())
            }
            "jigsaw" => {
                let top = if is_horizontal(face) {
                    Direction::Up
                } else {
                    ahead.opposite()
                };
                block.with("orientation", &format!("{}_{}", face.name(), top.name()))
            }
            "end_rod" => {
                let behind = level.beside(pos, face.opposite());
                let facing = if behind.is(id) && behind.facing() == Some(face) {
                    face.opposite()
                } else {
                    face
                };
                block.with_dir("facing", facing)
            }
            "hopper" => {
                let facing = if is_horizontal(face) {
                    face.opposite()
                } else {
                    Direction::Down
                };
                block.with_dir("facing", facing)
            }
            "creaking_heart" => {
                let heart = block.with("axis", axis_name(face));
                let logs = [face, face.opposite()].into_iter().all(|dir| {
                    let log = level.beside(pos, dir);
                    level.in_tag(log, "pale_oak_logs") && log.get("axis") == heart.get("axis")
                });
                if logs {
                    let state = if self.by.creaking_active {
                        "awake"
                    } else {
                        "dormant"
                    };
                    heart.with("creaking_heart_state", state)
                } else {
                    heart
                }
            }
            "ladder" => {
                let behind = level.beside(pos, face.opposite());
                if !self.replaces && behind.is(id) && behind.facing() == Some(face) {
                    return None;
                }
                return self.first_surviving(level, block, Direction::opposite);
            }
            "tripwire_hook" => return self.first_surviving(level, block, Direction::opposite),
            "cocoa" => return self.first_surviving(level, block, |dir| dir),
            "redstone_wall_torch" => {
                let torch = level.default_of("wall_torch")?;
                let torch = self.first_surviving(level, torch, Direction::opposite)?;
                block.with("facing", torch.get("facing"))
            }
            "bell" => return self.bell(level, block),
            "bamboo" => return self.bamboo(level),
            "big_dripleaf" => {
                let below = level.below(pos);
                let facing = match below.id() {
                    "big_dripleaf" | "big_dripleaf_stem" => below.facing(),
                    _ => None,
                };
                block.with_dir("facing", facing.unwrap_or(ahead.opposite()))
            }
            "grass_block" | "podzol" | "mycelium" => {
                block.with_on("snowy", level.in_tag(level.above(pos), "snow"))
            }
            "farmland" | "dirt_path" if !level.can_survive(block, pos) => {
                level.default_of("dirt")?
            }
            "kelp" if !here.is_full_water() => return None,
            "seagrass" if !here.is_full_water() => return None,
            "mangrove_propagule" => block.with("age", "4"),
            "note_block" => level.with_instrument(block, pos),
            "redstone_lamp" => block.with_on("lit", signal()),
            "redstone_wire" => level.wire_connections(wire_cross(block), pos),
            "repeater" => {
                let block = block.with_dir("facing", ahead.opposite());
                // `DiodeBlock.isLocked`: a diode to either side.
                let locked = [clockwise(ahead), counter_clockwise(ahead)]
                    .into_iter()
                    .any(|dir| {
                        let side = pos.relative(dir);
                        matches!(level.block(side).id(), "repeater" | "comparator")
                            && level.direct_signal(side, dir) > 0
                    });
                block.with_on("locked", locked)
            }
            "snow" if here.is(id) => here.with_int("layers", (here.int("layers") + 1).min(8)),
            "sea_pickle" if here.is(id) => {
                here.with_int("pickles", (here.int("pickles") + 1).min(4))
            }
            "turtle_egg" if here.is(id) => here.with_int("eggs", (here.int("eggs") + 1).min(4)),
            "tripwire" => HORIZONTAL.into_iter().fold(block, |wire, dir| {
                wire.with_on(dir.name(), tripwire_joins(level.beside(pos, dir), dir))
            }),
            "vine" => {
                let already = here.is(id);
                let vine = if already { here } else { block };
                let side = self.looking().into_iter().find(|dir| {
                    *dir != Direction::Down
                        && !(already && vine.on(dir.name()))
                        && level.vine_holds(pos, *dir)
                });
                match side {
                    Some(dir) => vine.with_on(dir.name(), true),
                    None if already => vine,
                    None => return None,
                }
            }
            "pale_moss_carpet" => level.updated_moss_carpet(block, pos, true),
            "scaffolding" => {
                let distance = level.scaffolding_distance(pos);
                let bottom = distance > 0 && !level.below(pos).is(id);
                block
                    .with_int("distance", distance)
                    .with_on("bottom", bottom)
            }
            "chorus_plant" => Direction::VALUES.into_iter().fold(block, |plant, dir| {
                let side = level.beside(pos, dir).id();
                let joins = matches!(side, "chorus_plant" | "chorus_flower")
                    || (dir == Direction::Down && side == "end_stone");
                plant.with_on(dir.name(), joins)
            }),
            "brown_mushroom_block" | "red_mushroom_block" | "mushroom_stem" => {
                Direction::VALUES.into_iter().fold(block, |cap, dir| {
                    cap.with_on(dir.name(), !level.beside(pos, dir).is(id))
                })
            }
            _ if is_dripstone(id) => {
                // `getNearestLookingVerticalDirection`, turned round.
                let tip = if self.by.look.x_rot_deg() < 0.0 {
                    Direction::Down
                } else {
                    Direction::Up
                };
                let tip = [tip, tip.opposite()]
                    .into_iter()
                    .find(|tip| level.dripstone_fits(block, pos, *tip))?;
                let thickness = level.dripstone_thickness(block, pos, tip, !self.by.sneaking);
                block
                    .with_dir("vertical_direction", tip)
                    .with("thickness", thickness)
            }
            _ if is_multiface(id) => {
                let known = here.is(id);
                let lichen = if known { here } else { block };
                let dir = self.looking().into_iter().find(|dir| {
                    !(known && lichen.on(dir.name()))
                        && level.beside(pos, *dir).attaches(dir.opposite())
                })?;
                lichen.with_on(dir.name(), true)
            }
            _ if growth(id).is_some_and(|g| g.head == id) => {
                let Growth { head, body, dir } = growth(id)?;
                let next = level.beside(pos, dir);
                // A new head's age is random.
                if next.is(head) || next.is(body) {
                    level.default_of(body)?
                } else {
                    block
                }
            }
            _ if is_double_plant(id) => {
                if !self.has_room_above(level) {
                    return None;
                }
                block
                    .with_dir("facing", ahead.opposite())
                    .with_on("waterlogged", here.is_water())
            }
            _ if is_chest(id) => self.chest(level, block),
            _ if block.has("candles") && here.is(id) => {
                here.with_int("candles", (here.int("candles") + 1).min(4))
            }
            _ if block.has("flower_amount") || block.has("segment_amount") => {
                let key = if block.has("flower_amount") {
                    "flower_amount"
                } else {
                    "segment_amount"
                };
                if here.is(id) {
                    here.with_int(key, (here.int(key) + 1).min(4))
                } else {
                    block.with_dir("facing", ahead.opposite())
                }
            }
            _ if ends("_leaves") => {
                let distance = Direction::VALUES
                    .into_iter()
                    .map(|dir| {
                        let side = level.beside(pos, dir);
                        if level.in_tag(side, "logs") {
                            1
                        } else if side.id().ends_with("_leaves") {
                            side.int("distance") + 1
                        } else {
                            MAX_DISTANCE
                        }
                    })
                    .fold(MAX_DISTANCE, i32::min);
                block
                    .with_on("persistent", true)
                    .with_int("distance", distance)
            }
            _ if ends("_concrete_powder") => {
                if here.is_water() || level.touches_water(pos) {
                    level.default_of(id.trim_end_matches("_powder"))?
                } else {
                    block
                }
            }
            _ if ends("_wall_hanging_sign") => return self.wall_hanging_sign(level, block),
            _ if ends("_hanging_sign") => self.hanging_sign(level, block),
            _ if ends("wall_torch") || ends("_wall_banner") || ends("_wall_sign") => {
                return self.first_surviving(level, block, Direction::opposite);
            }
            _ if ends("_coral_wall_fan") => {
                let fan = block.with_on("waterlogged", here.is_full_water());
                return self.first_surviving(level, fan, Direction::opposite);
            }
            _ if ends("_coral") || ends("_coral_fan") || id == "conduit" => {
                block.with_on("waterlogged", here.is_full_water())
            }
            _ if ends("_wall_skull") || ends("_wall_head") => {
                let dir = self.looking().into_iter().find(|dir| {
                    is_horizontal(*dir) && !self.can_replace(level, level.beside(pos, *dir))
                })?;
                block
                    .with_dir("facing", dir.opposite())
                    .with_on("powered", signal())
            }
            _ if ends("_skull") || (ends("_head") && block.has("rotation")) => block
                .with_int("rotation", self.rotation(0.0))
                .with_on("powered", signal()),
            _ if ends("_banner") || ends("_sign") => {
                block.with_int("rotation", self.rotation(180.0))
            }
            _ if block.has("hanging") && block.has("waterlogged") && ends("lantern") => {
                let dir = self.looking().into_iter().find(|dir| {
                    !is_horizontal(*dir)
                        && level.can_survive(block.with_on("hanging", *dir == Direction::Up), pos)
                })?;
                block.with_on("hanging", dir == Direction::Up)
            }
            _ if block.has("face") && block.has("facing") => {
                return self.face_attached(level, block);
            }
            _ if ends("_door") => {
                if !self.has_room_above(level) {
                    return None;
                }
                let signal = signal() || level.has_neighbour_signal(pos.relative(Direction::Up));
                block
                    .with_dir("facing", ahead)
                    .with("hinge", self.door_hinge(level))
                    .with_on("powered", signal)
                    .with_on("open", signal)
            }
            _ if ends("_trapdoor") => {
                let (facing, top) = if self.replaces || !is_horizontal(face) {
                    (ahead.opposite(), face != Direction::Up)
                } else {
                    (face, self.upper_half())
                };
                let signal = signal();
                block
                    .with_dir("facing", facing)
                    .with("half", if top { "top" } else { "bottom" })
                    .with_on("open", signal)
                    .with_on("powered", signal)
            }
            _ if is_fence_gate(block) => {
                let signal = signal();
                let wall = [clockwise(ahead), counter_clockwise(ahead)]
                    .into_iter()
                    .any(|dir| level.in_tag(level.beside(pos, dir), "walls"));
                block
                    .with_dir("facing", ahead)
                    .with_on("open", signal)
                    .with_on("powered", signal)
                    .with_on("in_wall", wall)
            }
            _ if ends("_fence") => HORIZONTAL.into_iter().fold(block, |fence, dir| {
                fence.with_on(
                    dir.name(),
                    level.fence_connects(fence, level.beside(pos, dir), dir),
                )
            }),
            _ if ends("glass_pane") || ends("_bars") => {
                HORIZONTAL.into_iter().fold(block, |pane, dir| {
                    pane.with_on(dir.name(), level.pane_connects(level.beside(pos, dir), dir))
                })
            }
            _ if ends("_wall") => {
                let sides = HORIZONTAL.map(|dir| level.wall_connects(level.beside(pos, dir), dir));
                level.wall_with_sides(block, level.above(pos), sides)
            }
            _ if is_stairs(block) => {
                let stairs = block.with_dir("facing", ahead).with(
                    "half",
                    if self.on_upper_half() {
                        "top"
                    } else {
                        "bottom"
                    },
                );
                stairs.with("shape", level.stairs_shape(stairs, pos))
            }
            _ if ends("_slab") => {
                if here.is(id) {
                    here.with("type", "double").with_on("waterlogged", false)
                } else {
                    block.with(
                        "type",
                        if self.on_upper_half() {
                            "top"
                        } else {
                            "bottom"
                        },
                    )
                }
            }
            _ if id == "rail" || ends("_rail") => {
                let shape = if ahead.axis() == 0 {
                    "east_west"
                } else {
                    "north_south"
                };
                block.with("shape", shape)
            }
            _ if ends("_bed") => {
                if !self.can_replace(level, level.beside(pos, ahead)) {
                    return None;
                }
                block.with_dir("facing", ahead)
            }
            _ if ends("shulker_box")
                || ends("amethyst_cluster")
                || ends("_amethyst_bud")
                || ends("lightning_rod") =>
            {
                block.with_dir("facing", face)
            }
            _ if ends("_shelf") => block
                .with_dir("facing", ahead.opposite())
                .with_on("powered", signal()),
            // Logs, pillars, chains and the rest that lie along an axis.
            _ if block.has("axis") => block.with("axis", axis_name(face)),
            // Furnaces, pumpkins, looms and the rest that face the player.
            _ => block.with_dir("facing", ahead.opposite()),
        })
    }

    /// Stairs' and slabs' choice of half.
    fn on_upper_half(&self) -> bool {
        self.face == Direction::Down || (self.face != Direction::Up && self.upper_half())
    }

    /// Whether a door's or tall plant's upper half has a cell to go in.
    fn has_room_above(&self, level: &Level) -> bool {
        self.pos.y < level.max_y() && self.can_replace(level, level.above(self.pos))
    }

    /// `RotationSegment.convertToSegment` of the player's yaw.
    fn rotation(&self, turn: f32) -> i32 {
        rotation_segment(self.by.look.y_rot_deg() + turn)
    }

    fn bamboo(&self, level: &Level) -> Option<Block> {
        let below = level.below(self.pos);
        let here = level.block(self.pos);
        let bamboo = level.default_of("bamboo")?;
        if here.data.fluid().amount > 0 || !level.can_survive(bamboo, self.pos) {
            return None;
        }
        Some(match below.id() {
            "bamboo_sapling" => bamboo.with("age", "0"),
            "bamboo" => bamboo.with("age", if below.int("age") > 0 { "1" } else { "0" }),
            _ => {
                let above = level.above(self.pos);
                if above.is("bamboo") {
                    bamboo.with("age", above.get("age"))
                } else {
                    level.default_of("bamboo_sapling")?
                }
            }
        })
    }

    fn bell(&self, level: &Level, bell: Block) -> Option<Block> {
        let pos = self.pos;
        let survives = |bell: &Block| level.can_survive(*bell, pos);
        if !is_horizontal(self.face) {
            let attachment = if self.face == Direction::Down {
                "ceiling"
            } else {
                "floor"
            };
            return Some(bell)
                .map(|b| b.with("attachment", attachment))
                .map(|b| b.with_dir("facing", self.horizontal()))
                .filter(survives);
        }
        let between = [self.face, self.face.opposite()]
            .into_iter()
            .all(|dir| level.beside(pos, dir).is_sturdy(dir.opposite()));
        let wall = bell.with_dir("facing", self.face.opposite()).with(
            "attachment",
            if between {
                "double_wall"
            } else {
                "single_wall"
            },
        );
        if survives(&wall) {
            return Some(wall);
        }
        let floor = level.below(pos).is_sturdy(Direction::Up);
        Some(wall.with("attachment", if floor { "floor" } else { "ceiling" })).filter(survives)
    }

    /// `ChestBlock.getStateForPlacement` and `CopperChestBlock`'s.
    fn chest(&self, level: &Level, chest: Block) -> Block {
        // `candidatePartnerFacing`.
        let partner = |dir: Direction| {
            let other = level.beside(self.pos, dir);
            (chests_join(chest, other) && other.get("type") == "single")
                .then(|| other.facing())
                .flatten()
        };
        let mut facing = self.horizontal().opposite();
        let mut half = "single";
        if is_horizontal(self.face)
            && self.by.sneaking
            && let Some(other) = partner(self.face.opposite())
            && other.axis() != self.face.axis()
        {
            facing = other;
            half = if counter_clockwise(facing) == self.face.opposite() {
                "right"
            } else {
                "left"
            };
        }
        if half == "single" && !self.by.sneaking {
            half = if partner(clockwise(facing)) == Some(facing) {
                "left"
            } else if partner(counter_clockwise(facing)) == Some(facing) {
                "right"
            } else {
                "single"
            };
        }
        let chest = chest.with_dir("facing", facing).with("type", half);
        if half == "single" || !chest.id().ends_with("copper_chest") {
            return chest;
        }
        // `getLeastOxidizedChestOfConnectedBlocks`.
        let dir = chest_partner_direction(chest);
        let other = level.beside(self.pos, dir);
        if !other.id().ends_with("copper_chest") {
            return chest;
        }
        let waxed = |chest: Block| chest.id().starts_with("waxed_");
        let bare = |chest: Block| chest.id().trim_start_matches("waxed_");
        let (mut mine, mut theirs) = (chest.id(), other.id());
        if waxed(chest) != waxed(other) {
            (mine, theirs) = (bare(chest), bare(other));
        }
        let least = if copper_age(mine) <= copper_age(theirs) {
            mine
        } else {
            theirs
        };
        level
            .default_of(least)
            .map_or(chest, |least| least.with_properties_of(chest))
    }

    /// `CeilingHangingSignBlock.getStateForPlacement`.
    fn hanging_sign(&self, level: &Level, sign: Block) -> Block {
        let above = level.above(self.pos);
        let yaw = self.by.look.y_rot_deg();
        let dir = self.horizontal();
        let mut attached = !above.is_collision_face_full(Direction::Down) || self.by.sneaking;
        if level.in_tag(above, "all_hanging_signs") && !self.by.sneaking {
            let hangs_along = if above.has("facing") {
                above.facing().map(Direction::axis)
            } else {
                // `RotationSegment.convertToDirection`: south, west, north,
                // east at every fourth.
                match above.int("rotation") {
                    0 | 8 => Some(2),
                    4 | 12 => Some(0),
                    _ => None,
                }
            };
            if hangs_along == Some(dir.axis()) {
                attached = false;
            }
        }
        let rotation = if attached {
            rotation_segment(yaw + 180.0)
        } else {
            match dir.opposite() {
                Direction::South => 0,
                Direction::West => 4,
                Direction::North => 8,
                _ => 12,
            }
        };
        sign.with_on("attached", attached)
            .with_int("rotation", rotation)
    }

    /// `WallHangingSignBlock.getStateForPlacement`.
    fn wall_hanging_sign(&self, level: &Level, sign: Block) -> Option<Block> {
        self.looking()
            .into_iter()
            .filter(|dir| is_horizontal(*dir) && dir.axis() != self.face.axis())
            .map(|dir| sign.with_dir("facing", dir.opposite()))
            .find(|sign| self.wall_hanging_sign_fits(level, *sign))
    }

    /// `WallHangingSignBlock.canPlace`: something at either end to hang by.
    fn wall_hanging_sign_fits(&self, level: &Level, sign: Block) -> bool {
        let Some(facing) = sign.facing() else {
            return false;
        };
        [clockwise(facing), counter_clockwise(facing)]
            .into_iter()
            .any(|dir| {
                let side = level.beside(self.pos, dir);
                if level.in_tag(side, "wall_hanging_signs") {
                    side.facing().is_some_and(|f| f.axis() == facing.axis())
                } else {
                    side.is_sturdy(dir.opposite())
                }
            })
    }

    /// `FaceAttachedHorizontalDirectionalBlock.getStateForPlacement`.
    fn face_attached(&self, level: &Level, block: Block) -> Option<Block> {
        self.looking()
            .into_iter()
            .map(|dir| match dir {
                Direction::Up => block
                    .with("face", "ceiling")
                    .with_dir("facing", self.horizontal()),
                Direction::Down => block
                    .with("face", "floor")
                    .with_dir("facing", self.horizontal()),
                dir => block
                    .with("face", "wall")
                    .with_dir("facing", dir.opposite()),
            })
            .find(|state| level.can_survive(*state, self.pos))
    }

    /// `DoorBlock.getHinge`.
    fn door_hinge(&self, level: &Level) -> &'static str {
        let ahead = self.horizontal();
        let above = self.pos.relative(Direction::Up);
        // How many full blocks a side has, and whether a door stands there.
        let side = |dir: Direction| {
            let lower = level.beside(self.pos, dir);
            let full = i32::from(lower.is_collision_full())
                + i32::from(level.beside(above, dir).is_collision_full());
            let door = lower.id().ends_with("_door") && lower.get("half") == "lower";
            (full, door)
        };
        let (left, left_door) = side(counter_clockwise(ahead));
        let (right, right_door) = side(clockwise(ahead));
        let balance = right - left;
        if (left_door && !right_door) || balance > 0 {
            return "right";
        }
        if (right_door && !left_door) || balance < 0 {
            return "left";
        }
        let x = self.hit.x - f64::from(self.pos.x);
        let z = self.hit.z - f64::from(self.pos.z);
        let [step_x, _, step_z] = ahead.offset();
        let right = (step_x < 0 && z < 0.5)
            || (step_x > 0 && z > 0.5)
            || (step_z < 0 && x > 0.5)
            || (step_z > 0 && x < 0.5);
        if right { "right" } else { "left" }
    }

    /// `Level.isUnobstructed` for the placed block.
    fn is_unobstructed(&self, block: Block) -> bool {
        // `CollisionContext.isPlacement`: these two are never in the way.
        if matches!(block.id(), "scaffolding" | "powder_snow") {
            return true;
        }
        let BlockPos { x, y, z } = self.pos;
        let offset = block.data.collision_shape_position(x, y, z);
        block
            .collision()
            .iter()
            .map(|b| Aabb::from_local(*b, offset))
            .all(|part| !self.by.is_occupied(&part))
    }

    /// `ScaffoldingBlockItem.updatePlacementContext`: on past the
    /// scaffolding already there.
    fn past_scaffolding(self, level: &Level) -> Option<Self> {
        if !level.block(self.pos).is("scaffolding") {
            let distance = level.scaffolding_distance(self.pos);
            return (distance != MAX_DISTANCE).then_some(self);
        }
        let dir = if self.by.sneaking {
            if self.inside {
                self.face.opposite()
            } else {
                self.face
            }
        } else if self.face == Direction::Up {
            self.horizontal()
        } else {
            Direction::Up
        };
        let mut pos = self.pos.relative(dir);
        let mut out = 0;
        while out < MAX_DISTANCE {
            let block = level.block(pos);
            if !block.is("scaffolding") {
                return self.can_replace(level, block).then(|| self.at(pos, dir));
            }
            pos = pos.relative(dir);
            out += i32::from(is_horizontal(dir));
        }
        None
    }

    /// `BlockItem.getPlacementState` and its overrides.
    fn placement_state(&self, level: &Level, id: &str) -> Option<Block> {
        // `StandingAndWallBlockItem`.
        if let Some(wall) = wall_block(level, id) {
            let hangs = id.ends_with("_hanging_sign");
            let attached = if hangs {
                Direction::Up
            } else {
                Direction::Down
            };
            let on_wall = self.state_for(level, &wall);
            return self
                .looking()
                .into_iter()
                .filter(|dir| *dir != attached.opposite())
                .filter_map(|dir| {
                    if dir == attached {
                        self.state_for(level, id)
                    } else {
                        on_wall
                    }
                })
                .find(|state| {
                    (!state.is(&wall) || !hangs || self.wall_hanging_sign_fits(level, *state))
                        && level.can_survive(*state, self.pos)
                })
                .filter(|state| self.is_unobstructed(*state));
        }
        let state = self.state_for(level, id)?;
        let survives = id == "scaffolding" || level.can_survive(state, self.pos);
        (survives && self.is_unobstructed(state)).then_some(state)
    }
}

/// `BlockItem.place`: `Fail` where the block has no place, else its blocks
/// set in `level`.
pub(super) fn place(
    by: &Clicker,
    level: &mut Level,
    stack: &ItemStackData,
    hit: BlockHitResult,
) -> UseResult {
    let Some(id) = placed_block(level, stack.kind) else {
        return UseResult::Pass;
    };
    let context = PlaceContext::new(by, level, Some(stack), hit);
    if !context.can_place(level) {
        return UseResult::Fail;
    }
    let context = if id == "scaffolding" {
        context.past_scaffolding(level)
    } else {
        Some(context)
    };
    // `GameMasterBlockItem.getPlacementState`.
    if super::block_use::is_game_master_block(id) && !by.is_game_master() {
        return UseResult::Fail;
    }
    let placed = context.and_then(|c| Some((c.pos, c.placement_state(level, id)?)));
    let Some((pos, state)) = placed else {
        return UseResult::Fail;
    };
    let above = pos.relative(Direction::Up);
    let flags = if id.ends_with("_bed") {
        26
    } else {
        PLACE_FLAGS
    };
    // `DoubleHighBlockItem.placeBlock` clears the cell above first.
    if is_double_plant(id) || id.ends_with("_door") {
        let clear = if level.block(above).is_water() {
            level.default_of("water")
        } else {
            None
        };
        level.set_block(above, clear.unwrap_or(level.air()), 27);
    }
    if !level.set_block(pos, state, flags) {
        return UseResult::Fail;
    }
    let placed = level.block(pos);
    if placed.same_block(state) {
        let state = apply_block_state(placed, stack);
        level.set_block(pos, state, 2);
        placed_by(level, pos, state, stack);
    }
    UseResult::Success { swing: true }
}

/// `BlockItem.updateBlockStateFromTag`.
fn apply_block_state(block: Block, stack: &ItemStackData) -> Block {
    component::<BlockStateProperties>(stack).map_or(block, |set| {
        set.properties
            .iter()
            .fold(block, |block, (key, value)| block.with(key, value))
    })
}

/// `Block.setPlacedBy`, for the blocks whose client does something.
fn placed_by(level: &mut Level, pos: BlockPos, state: Block, stack: &ItemStackData) {
    let id = state.id();
    let above = pos.relative(Direction::Up);
    if id.ends_with("_door") {
        level.set_block(above, state.with("half", "upper"), 3);
    } else if is_double_plant(id) && id != "small_dripleaf" {
        if let Some(plant) = level.default_of(id) {
            let water = level.block(above).is_water();
            let upper = plant.with("half", "upper").with_on("waterlogged", water);
            level.set_block(above, upper, 3);
        }
    } else if id == "tripwire_hook" {
        connect_tripwire(level, pos, state);
    } else if id == "jukebox" && holds_record(stack) {
        level.set_block(pos, state.with_on("has_record", true), 2);
    }
}

/// `JukeboxBlock.setPlacedBy`: a jukebox picked with its disc.
fn holds_record(stack: &ItemStackData) -> bool {
    use azalea_inventory::components::BlockEntityData;
    component::<BlockEntityData>(stack).is_some_and(|data| data.data.contains("RecordItem"))
}

/// `TripWireHookBlock.calculateState` for a hook just placed: it joins the
/// first hook facing it across a run of tripwire.
fn connect_tripwire(level: &mut Level, pos: BlockPos, hook: Block) {
    /// `WIRE_DIST_MAX`.
    const REACH: usize = 42;
    let Some(facing) = hook.facing() else {
        return;
    };
    let mut cells = vec![pos];
    let mut wires: Vec<Option<Block>> = vec![None];
    let mut attached = true;
    let mut powered = false;
    let mut other = None;
    for i in 1..REACH {
        let at = cells[i - 1].relative(facing);
        let block = level.block(at);
        if block.is("tripwire_hook") {
            if block.facing() == Some(facing.opposite()) {
                other = Some((i, at));
            }
            break;
        }
        let wire = block.is("tripwire").then_some(block);
        match wire {
            Some(wire) => powered |= !wire.on("disarmed") && wire.on("powered"),
            None => attached = false,
        }
        cells.push(at);
        wires.push(wire);
    }
    let length = other.map_or(0, |(i, _)| i);
    attached &= length > 1;
    powered &= attached;
    let Some(new) = level.default_of("tripwire_hook") else {
        return;
    };
    let new = new
        .with_on("attached", attached)
        .with_on("powered", powered);
    if let Some((_, at)) = other {
        level.set_block(at, new.with_dir("facing", facing.opposite()), 3);
    }
    level.set_block(pos, new.with_dir("facing", facing), 3);
    if hook.on("attached") != attached {
        for (at, wire) in cells.into_iter().zip(wires).take(length).skip(1) {
            if let Some(wire) = wire
                && matches!(level.block(at).id(), "tripwire" | "tripwire_hook")
            {
                level.set_block(at, wire.with_on("attached", attached), 3);
            }
        }
    }
}

/// The block an item places (`BlockItem.getBlock`), where the version has
/// it.
pub(super) fn placed_block(level: &Level, item: ItemKind) -> Option<&'static str> {
    let name = item_id(item);
    let id = match name.as_str() {
        "air" | "wheat" => return None,
        "redstone" => "redstone_wire",
        "string" => "tripwire",
        "wheat_seeds" => "wheat",
        "beetroot_seeds" => "beetroots",
        "pumpkin_seeds" => "pumpkin_stem",
        "melon_seeds" => "melon_stem",
        "torchflower_seeds" => "torchflower_crop",
        "pitcher_pod" => "pitcher_crop",
        "cocoa_beans" => "cocoa",
        "carrot" => "carrots",
        "potato" => "potatoes",
        "sweet_berries" => "sweet_berry_bush",
        "glow_berries" => "cave_vines",
        "powder_snow_bucket" => "powder_snow",
        id => id,
    };
    // Renamed in 1.21.9 and 1.20.3.
    let old = match id {
        "iron_chain" => "chain",
        "short_grass" => "grass",
        id => id,
    };
    let block = level.default_of(id).or_else(|| level.default_of(old))?;
    Some(block.id())
}

/// The block a `StandingAndWallBlockItem` hangs on a wall.
fn wall_block(level: &Level, id: &str) -> Option<String> {
    let wall = if let Some(wood) = id.strip_suffix("_hanging_sign") {
        format!("{wood}_wall_hanging_sign")
    } else if id == "torch" {
        "wall_torch".to_owned()
    } else {
        let (kind, last) = id.rsplit_once('_')?;
        match last {
            "torch" | "sign" | "banner" | "skull" | "head" => format!("{kind}_wall_{last}"),
            "fan" => format!("{kind}_wall_fan"),
            _ => return None,
        }
    };
    level.default_of(&wall).is_some().then_some(wall)
}

/// `Direction.fromYRot`.
pub(super) fn horizontal_direction(yaw: f32) -> Direction {
    const BY_QUARTER: [Direction; 4] = [
        Direction::South,
        Direction::West,
        Direction::North,
        Direction::East,
    ];
    let quarter = (f64::from(yaw) / 90.0 + 0.5).floor() as i64;
    BY_QUARTER[(quarter & 3) as usize]
}

/// `RotationSegment.convertToSegment`, in sixteenths of a turn.
fn rotation_segment(degrees: f32) -> i32 {
    // `Math.round` goes up from the half.
    (f64::from(degrees * 16.0 / 360.0) + 0.5).floor() as i32 & 15
}

fn axis_name(dir: Direction) -> &'static str {
    ["x", "y", "z"][dir.axis()]
}

/// `WeatheringCopper.WeatherState`, by name.
fn copper_age(id: &str) -> u8 {
    let id = id.trim_start_matches("waxed_");
    ["exposed_", "weathered_", "oxidized_"]
        .iter()
        .position(|age| id.starts_with(age))
        .map_or(0, |at| at as u8 + 1)
}

/// The blocks a click set, for the entry points' results.
pub(super) type Changes = Vec<(BlockPos, BlockState)>;
