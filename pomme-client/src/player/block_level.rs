//! The client's level as one right click changes it: vanilla `ClientLevel`
//! with its `setBlock`, neighbour shape updates and redstone signals, over
//! the chunk store. Nothing is written to the chunks; the changes are read
//! off at the end.

use azalea_block::BlockState;

use super::block_rules::is_signal_source;
use crate::physics::block_shape::{CollisionContext, LocalBox, collision_shape, outline_shape};
use crate::position::BlockPos;
use crate::world::block::model::Direction;
use crate::world::block::{BlockStateData, BlockStateTable, BlockTags, FluidKind};
use crate::world::chunk::ChunkStore;

/// `Direction.Plane.HORIZONTAL`.
pub(super) const HORIZONTAL: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// `BlockBehaviour.UPDATE_SHAPE_ORDER`.
const UPDATE_SHAPE_ORDER: [Direction; 6] = [
    Direction::West,
    Direction::East,
    Direction::North,
    Direction::South,
    Direction::Down,
    Direction::Up,
];

const FULL_CUBE: &[LocalBox] = &[[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]];

pub(super) fn is_horizontal(dir: Direction) -> bool {
    dir.axis() != 1
}

/// `Direction.getClockWise`, for horizontal directions.
pub(super) fn clockwise(dir: Direction) -> Direction {
    match dir {
        Direction::North => Direction::East,
        Direction::East => Direction::South,
        Direction::South => Direction::West,
        Direction::West => Direction::North,
        other => other,
    }
}

/// `Direction.getCounterClockWise`, for horizontal directions.
pub(super) fn counter_clockwise(dir: Direction) -> Direction {
    clockwise(dir).opposite()
}

pub(super) fn bool_name(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

/// A block state with its table entry.
#[derive(Clone, Copy)]
pub(super) struct Block {
    pub state: BlockState,
    pub data: &'static BlockStateData,
    table: BlockStateTable,
}

impl PartialEq for Block {
    fn eq(&self, other: &Self) -> bool {
        self.state == other.state
    }
}

impl Block {
    pub fn new(table: BlockStateTable, state: BlockState) -> Self {
        Self {
            state,
            data: table.block_state_data(state),
            table,
        }
    }

    pub fn id(self) -> &'static str {
        self.data.id()
    }

    pub fn is(self, id: &str) -> bool {
        self.id() == id
    }

    pub fn same_block(self, other: Self) -> bool {
        self.id() == other.id()
    }

    pub fn is_air(self) -> bool {
        self.data.is_air()
    }

    /// A property's value, empty where the block lacks it.
    pub fn get(self, key: &str) -> &'static str {
        self.data.properties().get(key).unwrap_or("")
    }

    pub fn has(self, key: &str) -> bool {
        self.data.properties().get(key).is_some()
    }

    pub fn on(self, key: &str) -> bool {
        self.get(key) == "true"
    }

    pub fn int(self, key: &str) -> i32 {
        self.get(key).parse().unwrap_or(0)
    }

    pub fn dir(self, key: &str) -> Option<Direction> {
        Direction::from_str(self.get(key))
    }

    pub fn facing(self) -> Option<Direction> {
        self.dir("facing")
    }

    /// `trySetValue`: the state itself where the block has no such value.
    pub fn with(self, key: &str, value: &str) -> Self {
        self.table
            .with_property(self.state, key, value)
            .map_or(self, |state| Self::new(self.table, state))
    }

    pub fn with_on(self, key: &str, value: bool) -> Self {
        self.with(key, bool_name(value))
    }

    pub fn with_int(self, key: &str, value: i32) -> Self {
        self.with(key, &value.to_string())
    }

    pub fn with_dir(self, key: &str, value: Direction) -> Self {
        self.with(key, value.name())
    }

    /// `Block.withPropertiesOf`: this block with what it shares of `other`'s
    /// properties.
    pub fn with_properties_of(self, other: Self) -> Self {
        other
            .data
            .properties()
            .entries()
            .fold(self, |block, (key, value)| block.with(key, value))
    }

    /// `FluidTags.WATER`, source or flowing.
    pub fn is_water(self) -> bool {
        self.data.fluid().kind == FluidKind::Water
    }

    /// `getType() == Fluids.WATER`: a water source.
    pub fn is_water_source(self) -> bool {
        self.is_water() && self.full_fluid() && !self.data.fluid().falling
    }

    /// Water eight deep, which falling water is as well.
    pub fn is_full_water(self) -> bool {
        self.is_water() && self.full_fluid()
    }

    fn full_fluid(self) -> bool {
        self.data.fluid().amount == 8
    }

    /// `getCollisionShape` under an empty context.
    pub fn collision(self) -> &'static [LocalBox] {
        collision_shape(self.data, 0, &CollisionContext::EMPTY).unwrap_or(FULL_CUBE)
    }

    pub fn is_collision_full(self) -> bool {
        self.collision() == FULL_CUBE
    }

    /// `isSolid`.
    pub fn is_solid(self) -> bool {
        self.data.legacy_solid()
    }

    /// `isRedstoneConductor`: a full block, but for the ones that say no.
    pub fn is_conductor(self) -> bool {
        let id = self.id();
        match id {
            "mud" | "soul_sand" => true,
            "beacon" | "chorus_flower" | "frosted_ice" | "glass" | "glowstone" | "ice"
            | "observer" | "piston" | "sticky_piston" | "redstone_block" | "sea_lantern"
            | "tinted_glass" | "tnt" => false,
            _ if id.ends_with("stained_glass")
                || id.ends_with("_leaves")
                || id.ends_with("copper_bulb")
                || id.ends_with("copper_grate") =>
            {
                false
            }
            _ => self.is_collision_full(),
        }
    }

    /// `getBlockSupportShape`: the collision shape, but for a few.
    fn support_shape(self) -> std::borrow::Cow<'static, [LocalBox]> {
        let id = self.id();
        match id {
            "mud" | "soul_sand" => FULL_CUBE.into(),
            "snow" => outline_shape(self.data).into(),
            // `SHAPE_BLOCK_SUPPORT`.
            "chorus_flower" => vec![[
                1.0 / 16.0,
                0.0,
                1.0 / 16.0,
                15.0 / 16.0,
                15.0 / 16.0,
                15.0 / 16.0,
            ]]
            .into(),
            _ if id.ends_with("_leaves") => Vec::new().into(),
            _ if id.ends_with("_hanging_sign") => outline_shape(self.data).into(),
            // A closed box; an open one isn't known here.
            _ if id.ends_with("shulker_box") => FULL_CUBE.into(),
            _ if id.ends_with("_fence_gate") => {
                if self.on("open") {
                    return Vec::new().into();
                }
                // `SHAPE_SUPPORT`.
                let (low, high) = (6.0 / 16.0, 10.0 / 16.0);
                let shape = if self.facing().is_some_and(|f| f.axis() == 0) {
                    [low, 5.0 / 16.0, 0.0, high, 1.5, 1.0]
                } else {
                    [0.0, 5.0 / 16.0, low, 1.0, 1.5, high]
                };
                vec![shape].into()
            }
            _ => self.collision().into(),
        }
    }

    /// `isFaceSturdy` with `SupportType.FULL`.
    pub fn is_sturdy(self, face: Direction) -> bool {
        self.data
            .is_full_face_sturdy(face)
            .unwrap_or_else(|| face_covers(&self.support_shape(), face, &[FULL_FACE]))
    }

    /// `isFaceSturdy` with `SupportType.CENTER`, for the top and bottom.
    pub fn supports_center(self, face: Direction) -> bool {
        const CENTER: FaceRect = [7.0 / 16.0, 7.0 / 16.0, 9.0 / 16.0, 9.0 / 16.0];
        face_covers(&self.support_shape(), face, &[CENTER])
    }

    /// `Block.canSupportRigidBlock`: the outer ring of the top.
    pub fn supports_rigid(self) -> bool {
        const LOW: f64 = 2.0 / 16.0;
        const HIGH: f64 = 14.0 / 16.0;
        const RING: [FaceRect; 4] = [
            [0.0, 0.0, 1.0, LOW],
            [0.0, HIGH, 1.0, 1.0],
            [0.0, 0.0, LOW, 1.0],
            [HIGH, 0.0, 1.0, 1.0],
        ];
        face_covers(&self.support_shape(), Direction::Up, &RING)
    }

    /// `Block.isFaceFull` of the collision shape.
    pub fn is_collision_face_full(self, face: Direction) -> bool {
        face_covers(self.collision(), face, &[FULL_FACE])
    }

    /// `MultifaceBlock.canAttachTo`, asked of the block behind `face`.
    pub fn attaches(self, face: Direction) -> bool {
        self.is_sturdy(face) || self.is_collision_face_full(face)
    }
}

/// A rectangle on a block's face: `[min_u, min_v, max_u, max_v]` over the
/// two axes across the face, in axis order.
pub(super) type FaceRect = [f64; 4];

const FULL_FACE: FaceRect = [0.0, 0.0, 1.0, 1.0];

/// Whether the shape's `getFaceShape(face)` covers all of `wanted`.
pub(super) fn face_covers(boxes: &[LocalBox], face: Direction, wanted: &[FaceRect]) -> bool {
    let axis = face.axis();
    // `VoxelShape.calculateFace` slices a hair inside the cell.
    let positive = face.offset()[axis] > 0;
    let at = if positive { 0.999_999_9 } else { 1.0e-7 };
    let (u, v) = match axis {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };
    let slice: Vec<FaceRect> = boxes
        .iter()
        .filter(|b| b[axis] <= at && at < b[axis + 3])
        .map(|b| [b[u], b[v], b[u + 3], b[v + 3]])
        .collect();
    wanted.iter().all(|rect| rect_covered(&slice, *rect))
}

fn rect_covered(slice: &[FaceRect], [min_u, min_v, max_u, max_v]: FaceRect) -> bool {
    const EPSILON: f64 = 1.0e-6;
    let cuts = |low: usize, min: f64, max: f64| {
        let mut cuts: Vec<f64> = slice
            .iter()
            .flat_map(|r| [r[low], r[low + 2]])
            .filter(|c| *c > min && *c < max)
            .chain([min, max])
            .collect();
        cuts.sort_by(f64::total_cmp);
        cuts
    };
    let (us, vs) = (cuts(0, min_u, max_u), cuts(1, min_v, max_v));
    let mids = |cuts: &[f64]| -> Vec<f64> {
        cuts.windows(2)
            .filter(|w| w[1] - w[0] > EPSILON)
            .map(|w| (w[0] + w[1]) / 2.0)
            .collect()
    };
    let vs = mids(&vs);
    mids(&us).iter().all(|&u| {
        vs.iter().all(|&v| {
            slice
                .iter()
                .any(|r| r[0] <= u && u <= r[2] && r[1] <= v && v <= r[3])
        })
    })
}

/// One neighbour telling another its shape changed
/// (`CollectingNeighborUpdater.ShapeUpdate`).
struct ShapeUpdate {
    /// The way from `pos` to the block that changed.
    dir: Direction,
    pos: BlockPos,
    neighbour_pos: BlockPos,
    neighbour: Block,
    flags: u32,
    limit: u32,
}

const UPDATE_NEIGHBORS: u32 = 1;
const UPDATE_KNOWN_SHAPE: u32 = 16;
const UPDATE_SUPPRESS_DROPS: u32 = 32;
const UPDATE_SKIP_SHAPE_UPDATE_ON_WIRE: u32 = 128;

pub(super) struct Level<'a> {
    pub table: BlockStateTable,
    pub chunks: &'a ChunkStore,
    pub tags: &'a BlockTags,
    changes: Vec<(BlockPos, BlockState)>,
    /// `CollectingNeighborUpdater.addedThisLayer`, while updates run.
    layer: Option<Vec<ShapeUpdate>>,
}

impl<'a> Level<'a> {
    pub fn new(table: BlockStateTable, chunks: &'a ChunkStore, tags: &'a BlockTags) -> Self {
        Self {
            table,
            chunks,
            tags,
            changes: Vec::new(),
            layer: None,
        }
    }

    /// Every block that ended up another than the chunks have.
    pub fn into_changes(self) -> Vec<(BlockPos, BlockState)> {
        let chunks = self.chunks;
        self.changes
            .into_iter()
            .filter(|(pos, state)| chunks.get_block_state(pos.x, pos.y, pos.z) != *state)
            .collect()
    }

    pub fn block(&self, pos: BlockPos) -> Block {
        let changed = self.changes.iter().find(|(p, _)| *p == pos);
        let state = changed.map_or_else(
            || self.chunks.get_block_state(pos.x, pos.y, pos.z),
            |(_, state)| *state,
        );
        Block::new(self.table, state)
    }

    pub fn beside(&self, pos: BlockPos, dir: Direction) -> Block {
        self.block(pos.relative(dir))
    }

    pub fn above(&self, pos: BlockPos) -> Block {
        self.beside(pos, Direction::Up)
    }

    pub fn below(&self, pos: BlockPos) -> Block {
        self.beside(pos, Direction::Down)
    }

    /// `Block.defaultBlockState`; `None` where the version lacks the block.
    pub fn default_of(&self, id: &str) -> Option<Block> {
        let state = self.table.default_state(id)?;
        Some(Block::new(self.table, state))
    }

    pub fn air(&self) -> Block {
        Block::new(self.table, BlockState::AIR)
    }

    pub fn in_tag(&self, block: Block, tag: &str) -> bool {
        self.tags.contains(&format!("minecraft:{tag}"), block.id())
    }

    /// `getMaxY`: the highest block the level holds.
    pub fn max_y(&self) -> i32 {
        self.chunks.min_y() + self.chunks.height() as i32 - 1
    }

    pub fn is_inside_build_height(&self, pos: BlockPos) -> bool {
        (self.chunks.min_y()..=self.max_y()).contains(&pos.y)
    }

    /// `getRawBrightness(pos, 0)`.
    pub fn raw_brightness(&self, pos: BlockPos) -> u8 {
        self.chunks.max_local_raw_brightness(pos.x, pos.y, pos.z, 0)
    }

    /// `Level.setBlock` on the client: the block and the shapes round it.
    /// Neighbours aren't told of the change, and no ticks are scheduled.
    pub fn set_block(&mut self, pos: BlockPos, block: Block, flags: u32) -> bool {
        self.set_block_limited(pos, block, flags, 512)
    }

    fn set_block_limited(&mut self, pos: BlockPos, block: Block, flags: u32, limit: u32) -> bool {
        let old = self.block(pos);
        if !self.is_inside_build_height(pos) || old == block {
            return false;
        }
        match self.changes.iter_mut().find(|(p, _)| *p == pos) {
            Some(change) => change.1 = block.state,
            None => self.changes.push((pos, block.state)),
        }
        if flags & UPDATE_KNOWN_SHAPE == 0 && limit > 0 {
            let flags = flags & !(UPDATE_NEIGHBORS | UPDATE_SUPPRESS_DROPS);
            self.update_indirect_neighbours(old, pos, flags, limit - 1);
            // `updateNeighbourShapes`.
            for dir in UPDATE_SHAPE_ORDER {
                self.shape_changed(ShapeUpdate {
                    dir: dir.opposite(),
                    pos: pos.relative(dir),
                    neighbour_pos: pos,
                    neighbour: block,
                    flags,
                    limit: limit - 1,
                });
            }
            self.update_indirect_neighbours(block, pos, flags, limit - 1);
        }
        true
    }

    /// `RedStoneWireBlock.updateIndirectNeighbourShapes`: the wires a step
    /// up or down on the sides this one connects to. No other block has any.
    fn update_indirect_neighbours(&mut self, block: Block, pos: BlockPos, flags: u32, limit: u32) {
        if !block.is("redstone_wire") {
            return;
        }
        for dir in HORIZONTAL {
            let side = pos.relative(dir);
            if block.get(dir.name()) == "none" || self.block(side).same_block(block) {
                continue;
            }
            for vertical in [Direction::Down, Direction::Up] {
                let wire = side.relative(vertical);
                if self.block(wire).same_block(block) {
                    let neighbour_pos = wire.relative(dir.opposite());
                    self.shape_changed(ShapeUpdate {
                        dir: dir.opposite(),
                        pos: wire,
                        neighbour_pos,
                        neighbour: self.block(neighbour_pos),
                        flags,
                        limit,
                    });
                }
            }
        }
    }

    /// `neighborShapeChanged` through `CollectingNeighborUpdater`: what one
    /// update sets off runs before the updates already waiting.
    fn shape_changed(&mut self, update: ShapeUpdate) {
        if let Some(layer) = &mut self.layer {
            layer.push(update);
            return;
        }
        let mut stack = vec![update];
        while let Some(update) = stack.pop() {
            self.layer = Some(Vec::new());
            self.run_shape_update(&update);
            stack.extend(self.layer.take().unwrap_or_default().into_iter().rev());
        }
    }

    /// `NeighborUpdater.executeShapeUpdate`. A block that should break stays
    /// as it was: only the server destroys it (`Block.updateOrDestroy`).
    fn run_shape_update(&mut self, update: &ShapeUpdate) {
        let block = self.block(update.pos);
        if update.flags & UPDATE_SKIP_SHAPE_UPDATE_ON_WIRE != 0 && block.is("redstone_wire") {
            return;
        }
        let new = self.updated_shape(
            block,
            update.pos,
            update.dir,
            update.neighbour_pos,
            update.neighbour,
        );
        if new != block && !new.is_air() {
            let flags = update.flags & !UPDATE_SUPPRESS_DROPS;
            self.set_block_limited(update.pos, new, flags, update.limit);
        }
    }

    /// `SignalGetter.hasNeighborSignal`.
    pub fn has_neighbour_signal(&self, pos: BlockPos) -> bool {
        Direction::VALUES
            .into_iter()
            .any(|dir| self.signal(pos.relative(dir), dir) > 0)
    }

    /// `ComparatorBlock.refreshOutputState`. The strength it gave so far is in
    /// its block entity, which the client has at nothing.
    pub fn refresh_comparator(&mut self, pos: BlockPos) {
        let block = self.block(pos);
        let Some(facing) = block.facing() else {
            return;
        };
        let input = self.comparator_input(pos, facing);
        let side = [clockwise(facing), counter_clockwise(facing)]
            .into_iter()
            .map(|dir| self.control_signal(pos.relative(dir), dir))
            .fold(0, i32::max);
        let compares = block.get("mode") == "compare";
        let gives = input > side || (compares && input == side && input > 0);
        if (gives || compares) && block.on("powered") != gives {
            self.set_block(pos, block.with_on("powered", gives), 2);
        }
    }

    /// `ComparatorBlock.getInputSignal`, without the item frames.
    fn comparator_input(&self, pos: BlockPos, facing: Direction) -> i32 {
        let behind = pos.relative(facing);
        let block = self.block(behind);
        if let Some(fill) = analog_signal(block) {
            return fill;
        }
        let wire = if block.is("redstone_wire") {
            block.int("power")
        } else {
            0
        };
        let input = self.signal(behind, facing).max(wire);
        if input < 15 && block.is_conductor() {
            return analog_signal(self.beside(behind, facing)).unwrap_or(input);
        }
        input
    }

    /// `SignalGetter.getControlInputSignal`, for a comparator.
    fn control_signal(&self, pos: BlockPos, dir: Direction) -> i32 {
        let block = self.block(pos);
        match block.id() {
            "redstone_block" => 15,
            "redstone_wire" => block.int("power"),
            id if is_signal_source(id) => self.direct_signal(pos, dir),
            _ => 0,
        }
    }

    /// `SignalGetter.getSignal`.
    fn signal(&self, pos: BlockPos, dir: Direction) -> i32 {
        let block = self.block(pos);
        let own = self.own_signal(block, pos, dir);
        if !block.is_conductor() {
            return own;
        }
        // `getDirectSignalTo`.
        Direction::VALUES
            .into_iter()
            .map(|d| self.direct_signal(pos.relative(d), d))
            .fold(own, i32::max)
    }

    /// `BlockState.getSignal`, by block.
    fn own_signal(&self, block: Block, pos: BlockPos, dir: Direction) -> i32 {
        let when = |on: bool| if on { 15 } else { 0 };
        let id = block.id();
        match id {
            "redstone_block" => 15,
            "daylight_detector" | "target" | "sculk_sensor" => block.int("power"),
            "calibrated_sculk_sensor" if block.facing() == Some(dir) => 0,
            "calibrated_sculk_sensor" => block.int("power"),
            "detector_rail" | "lectern" | "lever" | "tripwire_hook" => when(block.on("powered")),
            "repeater" | "observer" => when(block.on("powered") && block.facing() == Some(dir)),
            // A comparator's strength is in its block entity, which the
            // client has at nothing.
            "comparator" => 0,
            "redstone_torch" => when(block.on("lit") && dir != Direction::Up),
            "redstone_wall_torch" => when(block.on("lit") && block.facing() != Some(dir)),
            "redstone_wire" => {
                let power = block.int("power");
                let reaches = dir == Direction::Up
                    || (dir != Direction::Down
                        && power > 0
                        && self.wire_connections(block, pos).get(dir.opposite().name()) != "none");
                if reaches { power } else { 0 }
            }
            _ if id.ends_with("weighted_pressure_plate") => block.int("power"),
            _ if id.ends_with("_pressure_plate")
                || id.ends_with("_button")
                || id.ends_with("lightning_rod") =>
            {
                when(block.on("powered"))
            }
            _ => 0,
        }
    }

    /// `SignalGetter.getDirectSignal`: what goes through a solid block.
    pub fn direct_signal(&self, pos: BlockPos, dir: Direction) -> i32 {
        let block = self.block(pos);
        let id = block.id();
        let reaches = match id {
            "repeater" | "observer" | "redstone_wire" => true,
            "detector_rail" | "lectern" | "sculk_sensor" | "calibrated_sculk_sensor" => {
                dir == Direction::Up
            }
            "redstone_torch" | "redstone_wall_torch" => dir == Direction::Down,
            "tripwire_hook" => block.facing() == Some(dir),
            "lever" => face_attached_direction(block) == dir,
            _ if id.ends_with("_pressure_plate") => dir == Direction::Up,
            _ if id.ends_with("_button") => face_attached_direction(block) == dir,
            _ if id.ends_with("lightning_rod") => block.facing() == Some(dir),
            _ => false,
        };
        if reaches {
            self.own_signal(block, pos, dir)
        } else {
            0
        }
    }
}

/// `BlockState.getAnalogOutputSignal` as the client sees it, to whom every
/// container is empty; `None` for a block without one.
fn analog_signal(block: Block) -> Option<i32> {
    let id = block.id();
    Some(match id {
        "cake" => (7 - block.int("bites")) * 2,
        "composter" | "water_cauldron" | "powder_snow_cauldron" => block.int("level"),
        "lava_cauldron" => 3,
        "beehive" | "bee_nest" => block.int("honey_level"),
        "end_portal_frame" if block.on("eye") => 15,
        "respawn_anchor" => block.int("charges") * 15 / 4,
        // An empty book counts as read to its end.
        "lectern" if block.on("has_book") => 14,
        "cauldron"
        | "end_portal_frame"
        | "lectern"
        | "jukebox"
        | "chiseled_bookshelf"
        | "barrel"
        | "blast_furnace"
        | "brewing_stand"
        | "command_block"
        | "chain_command_block"
        | "repeating_command_block"
        | "crafter"
        | "creaking_heart"
        | "decorated_pot"
        | "detector_rail"
        | "dispenser"
        | "dropper"
        | "furnace"
        | "hopper"
        | "smoker"
        | "sculk_sensor"
        | "calibrated_sculk_sensor" => 0,
        _ if id.ends_with("candle_cake") => 14,
        _ if id.ends_with("copper_bulb") => {
            if block.on("lit") {
                15
            } else {
                0
            }
        }
        _ if id.ends_with("copper_golem_statue") => match block.get("copper_golem_pose") {
            "standing" => 1,
            "sitting" => 2,
            "running" => 3,
            _ => 4,
        },
        _ if (id.ends_with("chest") && id != "ender_chest")
            || id.ends_with("shulker_box")
            || id.ends_with("_shelf") =>
        {
            0
        }
        _ => return None,
    })
}

/// `FaceAttachedHorizontalDirectionalBlock.getConnectedDirection`: away from
/// what the block sits on.
pub(super) fn face_attached_direction(block: Block) -> Direction {
    match block.get("face") {
        "ceiling" => Direction::Down,
        "floor" => Direction::Up,
        _ => block.facing().unwrap_or(Direction::North),
    }
}
