//! What every vehicle this client moves shares, whether a mount
//! (`ridden`) or a boat (`boat`): vanilla `Entity.move`, the fluids a body
//! is in and what the blocks it passes do to it. The player's own version,
//! with sneaking and flying in it, is `movement`'s.

use azalea_block::BlockState;
use glam::DVec3;

use crate::entity::dimensions::EntityDimensions;
use crate::physics::aabb::Aabb;
use crate::physics::block_shape::CollisionContext;
use crate::physics::collision::{
    CollisionWorld, find_supporting_block, no_collision, resolve_collision,
};
use crate::physics::movement::{DEG_TO_RAD, mth_cos, mth_sin};
use crate::position::BlockPos;
use crate::world::block::FluidKind;

/// `Mth.EPSILON`, a float widened.
const MTH_EPSILON: f64 = 1.0e-5_f32 as f64;
/// The first protocol of the 26 versions.
const PROTOCOL_26_1: i32 = 775;
/// What a water current adds to the speed a tick.
const WATER_CURRENT: f64 = 0.014;
/// And lava's, in most dimensions and where it is quick (`fast_lava`).
const LAVA_CURRENT: f64 = 0.002_333_333_333_333_333_5;
const FAST_LAVA_CURRENT: f64 = 0.007;
/// `LiquidBlock.SHAPE_STABLE`'s height: what a strider stands on.
const STABLE_LAVA: f64 = 0.5;

/// What a body keeps from one tick to the next.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contact {
    /// `stuckSpeedMultiplier`: a cobweb's or a bush's hold on the next move.
    pub stuck: DVec3,
    /// `mainSupportingBlockPos`.
    support: Option<BlockPos>,
    on_ground_no_blocks: bool,
    pub fall_distance: f64,
    /// `wasTouchingWater`.
    pub in_water: bool,
    pub water_height: f64,
    pub lava_height: f64,
}

/// How `checkFallDamage` goes for a body's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Falls {
    /// `LivingEntity`: a dry one looks for water again once it moved.
    Living,
    /// `AbstractBoat`: notes how fast it fell.
    Boat,
    /// `HappyGhast`: not at all.
    Never,
}

/// What sets a body's kind apart from another's.
#[derive(Clone, Copy, Debug)]
pub struct Traits {
    pub falls: Falls,
    /// `maxUpStep`.
    pub step: f32,
    /// `isPushedByFluid`.
    pub drifts: bool,
    /// The `movement_efficiency` attribute, which soul sand answers to.
    pub efficiency: f32,
    /// The Weaving effect, which loosens cobwebs.
    pub weaving: bool,
    /// `canStandOnFluid` for lava: a strider.
    pub stands_on_lava: bool,
}

/// One `Entity.Movement`: from, to, and the move asked for where it was
/// made axis by axis.
type Movement = (DVec3, DVec3, Option<DVec3>);

/// A body as it is moved through one tick.
pub struct Body {
    pub position: DVec3,
    pub velocity: DVec3,
    pub on_ground: bool,
    pub horizontal_collision: bool,
    pub dims: EntityDimensions,
    pub traits: Traits,
    pub contact: Contact,
    /// `AbstractBoat.lastYd`.
    pub last_yd: f64,
    /// Where the tick began (`oldPosition`).
    old_position: DVec3,
    movements: Vec<Movement>,
}

/// Where a body moves: the blocks, and among them the boxes of the entities
/// in its way.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    pub world: CollisionWorld<'a>,
    /// The dimension's `fast_lava`.
    pub fast_lava: bool,
}

/// Where a vehicle is and which way it faces.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub position: DVec3,
    pub y_rot: f32,
    pub x_rot: f32,
}

/// `InterpolationHandler`: the few ticks a vehicle takes to where the server
/// put it, what it does by itself meanwhile added to the way.
#[derive(Clone, Debug, Default)]
pub struct Glide {
    steps: i32,
    to: Option<Pose>,
    /// Where the last step left it (`previousTickPosition` and `Rot`).
    left: Option<Pose>,
}

impl Glide {
    /// `interpolateTo`: `steps` ticks to `to` from `from`.
    pub fn begin(&mut self, from: Pose, to: Pose, steps: i32) {
        if self.goal() != Some(to) {
            *self = Self {
                steps,
                to: Some(to),
                left: Some(from),
            };
        }
    }

    pub fn cancel(&mut self) {
        *self = Self::default();
    }

    /// Where it is on its way to, while it is.
    pub fn goal(&self) -> Option<Pose> {
        self.to.filter(|_| self.steps > 0)
    }

    /// `interpolate`: a tick further for a body of `dims` now at `at`.
    pub fn step(&mut self, at: Pose, dims: EntityDimensions, world: CollisionWorld<'_>) -> Pose {
        let Some(mut to) = self.goal() else {
            self.cancel();
            return at;
        };
        if let Some(left) = self.left {
            let since = at.position - left.position;
            let there = dims.make_bounding_box(to.position + since);
            let ctx = CollisionContext::entity(at.position.y, false, false);
            if no_collision(world, &there, &ctx) {
                to.position += since;
            }
            to.y_rot += at.y_rot - left.y_rot;
            to.x_rot += at.x_rot - left.x_rot;
        }
        let share = 1.0 / f64::from(self.steps);
        let turn = |from: f32, by: f64| (f64::from(from) + share * by) as f32;
        let y_off = f64::from(to.y_rot) - f64::from(at.y_rot);
        let now = Pose {
            position: at.position + (to.position - at.position) * share,
            y_rot: turn(at.y_rot, (y_off + 180.0).rem_euclid(360.0) - 180.0),
            x_rot: turn(at.x_rot, f64::from(to.x_rot) - f64::from(at.x_rot)),
        };
        self.steps -= 1;
        self.to = Some(to);
        self.left = Some(now);
        now
    }
}

/// `Vec3.yRot(-y_rot)` of an attachment: how far it is from its mount's
/// place.
pub fn turned(point: DVec3, y_rot: f32) -> DVec3 {
    let angle = -y_rot * DEG_TO_RAD;
    let (cos, sin) = (f64::from(mth_cos(angle)), f64::from(mth_sin(angle)));
    DVec3::new(
        point.x * cos + point.z * sin,
        point.y,
        point.z * cos - point.x * sin,
    )
}

/// `Vec3.xRot` and then `yRot`, by degrees.
pub fn turn_about(v: DVec3, x_rot: f32, y_rot: f32) -> DVec3 {
    let angle = f64::from(x_rot).to_radians() as f32;
    let (cos, sin) = (f64::from(mth_cos(angle)), f64::from(mth_sin(angle)));
    let v = DVec3::new(v.x, v.y * cos + v.z * sin, v.z * cos - v.y * sin);
    let angle = f64::from(y_rot).to_radians() as f32;
    let (cos, sin) = (f64::from(mth_cos(angle)), f64::from(mth_sin(angle)));
    DVec3::new(v.x * cos + v.z * sin, v.y, v.z * cos - v.x * sin)
}

/// `Vec3.normalize`, which gives up on anything too short.
fn unit(v: DVec3) -> DVec3 {
    let length = v.length();
    if length < MTH_EPSILON {
        DVec3::ZERO
    } else {
        v / length
    }
}

/// `Mth.equal`.
fn mth_equal(a: f64, b: f64) -> bool {
    (b - a).abs() < MTH_EPSILON
}

/// The cells a box spans along one axis, as vanilla's `floor(min)..ceil(max)`.
pub(super) fn cells(min: f64, max: f64) -> std::ops::Range<i32> {
    min.floor() as i32..max.ceil() as i32
}

/// `FluidState.getHeight` of the `kind` at a block: a full block under more
/// of it, else its own level, and whether it is a still source. `None` where
/// there is none.
pub(super) fn fluid_height(
    world: CollisionWorld<'_>,
    kind: FluidKind,
    [x, y, z]: [i32; 3],
) -> Option<(f32, bool)> {
    let fluid_at = |y| {
        world
            .block_state_table
            .block_state_data(world.chunks.get_block_state(x, y, z))
            .fluid()
    };
    let fluid = fluid_at(y);
    if fluid.kind != kind {
        return None;
    }
    let height = if fluid_at(y + 1).kind == kind {
        1.0
    } else {
        fluid.height()
    };
    Some((height, fluid.amount == 8 && !fluid.falling))
}

fn block_id(world: CollisionWorld<'_>, state: BlockState) -> &'static str {
    world.block_state_table.block_state_data(state).id()
}

fn state_at(world: CollisionWorld<'_>, pos: BlockPos) -> BlockState {
    world.chunks.get_block_state(pos.x, pos.y, pos.z)
}

impl Body {
    pub fn new(
        position: DVec3,
        velocity: DVec3,
        on_ground: bool,
        dims: EntityDimensions,
        traits: Traits,
        contact: Contact,
    ) -> Self {
        Self {
            position,
            velocity,
            on_ground,
            horizontal_collision: false,
            dims,
            traits,
            contact,
            last_yd: 0.0,
            old_position: position,
            movements: Vec::new(),
        }
    }

    pub fn aabb(&self) -> Aabb {
        self.dims.make_bounding_box(self.position)
    }

    /// `Entity.blockPosition`.
    pub fn block_position(&self) -> BlockPos {
        let at = self.position.floor().as_ivec3();
        BlockPos::new(at.x, at.y, at.z)
    }

    /// `CollisionContext.of(this)`.
    pub fn collision_context(&self) -> CollisionContext {
        CollisionContext::entity(self.position.y, false, false)
            .with_fall_distance(self.contact.fall_distance)
    }

    /// `Entity.updateFluidHeightAndDoFluidPushing`: how deep the body is in
    /// `kind`, `None` where it isn't, its current having pushed the body.
    fn touch_fluid(
        &mut self,
        world: CollisionWorld<'_>,
        kind: FluidKind,
        current: f64,
    ) -> Option<f64> {
        let aabb = self.aabb().deflate(0.001);
        // Before 26.1 (`EntityFluidInteraction`) the depth counted from the
        // deflated box, and any current at all pushed.
        let since_26 = crate::version::session_protocol() >= PROTOCOL_26_1;
        let (floor, least_flow) = if since_26 {
            (self.aabb().min.y, MTH_EPSILON)
        } else {
            (aabb.min.y, 0.0)
        };
        let mut depth = 0.0_f64;
        let mut touched = false;
        let mut flow = DVec3::ZERO;
        let mut count = 0_u32;
        for x in cells(aabb.min.x, aabb.max.x) {
            for y in cells(aabb.min.y, aabb.max.y) {
                for z in cells(aabb.min.z, aabb.max.z) {
                    let Some((height, _)) = fluid_height(world, kind, [x, y, z]) else {
                        continue;
                    };
                    let surface = if since_26 {
                        f64::from(y) + f64::from(height)
                    } else {
                        f64::from(y as f32 + height)
                    };
                    if surface < aabb.min.y {
                        continue;
                    }
                    touched = true;
                    depth = depth.max(surface - floor);
                    if !self.traits.drifts {
                        continue;
                    }
                    let fluid = world
                        .block_state_table
                        .block_state_data(world.chunks.get_block_state(x, y, z))
                        .fluid();
                    let mut here = crate::player::fluid_flow_at(
                        |x, y, z| world.chunks.get_block_state(x, y, z),
                        world.block_state_table,
                        x,
                        y,
                        z,
                        fluid,
                    );
                    // Shallow water pushes by its depth so far.
                    if depth < 0.4 {
                        here *= depth;
                    }
                    flow += here;
                    count += 1;
                }
            }
        }
        let length = flow.length();
        if length > 0.0 && length >= least_flow {
            let mut push = unit(flow * (1.0 / f64::from(count))) * current;
            // A body at rest is always nudged at least this much.
            const LEAST: f64 = 0.004_500_000_000_000_000_5;
            if self.velocity.x.abs() < 0.003
                && self.velocity.z.abs() < 0.003
                && push.length() < LEAST
            {
                push = unit(push) * LEAST;
            }
            self.velocity += push;
        }
        touched.then_some(depth)
    }

    /// `Entity.updateInWaterStateAndDoWaterCurrentPushing`.
    fn touch_water(&mut self, world: CollisionWorld<'_>) {
        let depth = self.touch_fluid(world, FluidKind::Water, WATER_CURRENT);
        self.contact.in_water = depth.is_some();
        self.contact.water_height = depth.unwrap_or(0.0);
        if depth.is_some() {
            self.contact.fall_distance = 0.0;
        }
    }

    /// `Entity.updateInWaterStateAndDoFluidPushing`, at the head of a tick.
    /// `afloat`: it sits in a boat that isn't under water, which keeps it
    /// dry.
    pub fn touch_fluids(&mut self, place: Place<'_>, afloat: bool) {
        self.contact.water_height = 0.0;
        if afloat {
            self.contact.in_water = false;
        } else {
            self.touch_water(place.world);
        }
        let current = if place.fast_lava {
            FAST_LAVA_CURRENT
        } else {
            LAVA_CURRENT
        };
        self.contact.lava_height = self
            .touch_fluid(place.world, FluidKind::Lava, current)
            .unwrap_or(0.0);
    }

    pub fn in_lava(&self) -> bool {
        self.contact.lava_height > 0.0
    }

    /// The still lava a strider may stand on in `region`
    /// (`LiquidBlock.getCollisionShape`), by block.
    fn stable_lava(&self, world: CollisionWorld<'_>, region: &Aabb) -> Vec<(BlockPos, Aabb)> {
        if !self.traits.stands_on_lava {
            return Vec::new();
        }
        let mut found = Vec::new();
        for x in cells(region.min.x, region.max.x) {
            for y in cells(region.min.y, region.max.y) {
                // `CollisionContext.isAbove`.
                if self.position.y <= f64::from(y) + STABLE_LAVA - MTH_EPSILON {
                    continue;
                }
                for z in cells(region.min.z, region.max.z) {
                    let pos = BlockPos::new(x, y, z);
                    let state = state_at(world, pos);
                    if block_id(world, state) != "lava"
                        || !matches!(fluid_height(world, FluidKind::Lava, [x, y, z]), Some((h, true)) if h < 1.0)
                    {
                        continue;
                    }
                    let mut slab = Aabb::block(x, y, z);
                    slab.max.y = f64::from(y) + STABLE_LAVA;
                    if slab.intersects(region) {
                        found.push((pos, slab));
                    }
                }
            }
        }
        found
    }

    /// `Entity.checkSupportingBlock`.
    fn find_support(&mut self, world: CollisionWorld<'_>, moved: DVec3) {
        if !self.on_ground {
            self.contact.on_ground_no_blocks = false;
            self.contact.support = None;
            return;
        }
        let ctx = self.collision_context();
        let feet = {
            let aabb = self.aabb();
            Aabb::new(
                DVec3::new(aabb.min.x, aabb.min.y - 1.0e-6, aabb.min.z),
                DVec3::new(aabb.max.x, aabb.min.y, aabb.max.z),
            )
        };
        let nearest = |area: Aabb| {
            let distance = |pos: BlockPos| {
                (DVec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)) + 0.5)
                    .distance_squared(self.position)
            };
            self.stable_lava(world, &area)
                .into_iter()
                .map(|(pos, _)| pos)
                .chain(find_supporting_block(world, &area, self.position, &ctx))
                .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))
        };
        let mut support = nearest(feet);
        if support.is_none() && !self.contact.on_ground_no_blocks {
            support = nearest(feet.offset(DVec3::new(-moved.x, 0.0, -moved.z)));
        }
        self.contact.support = support;
        self.contact.on_ground_no_blocks = support.is_none();
    }

    /// `Entity.getOnPos(offset)`: the block `offset` under the feet, or the
    /// wall or gate (or, close under, the fence) the body stands on itself.
    fn block_under(&self, world: CollisionWorld<'_>, offset: f32) -> BlockState {
        let y = (self.position.y - f64::from(offset)).floor() as i32;
        let Some(support) = self.contact.support else {
            let at = self.block_position();
            return state_at(world, BlockPos::new(at.x, y, at.z));
        };
        let state = state_at(world, support);
        let id = block_id(world, state);
        if f64::from(offset) <= 0.5 && id.ends_with("_fence")
            || id.ends_with("_wall")
            || id.ends_with("_fence_gate")
        {
            state
        } else {
            state_at(world, BlockPos::new(support.x, y, support.z))
        }
    }

    /// `getOnPosLegacy`'s block.
    pub fn block_stood_on(&self, world: CollisionWorld<'_>) -> BlockState {
        self.block_under(world, 0.2)
    }

    /// `getBlockPosBelowThatAffectsMyMovement`'s block.
    fn block_moved_over(&self, world: CollisionWorld<'_>) -> BlockState {
        self.block_under(world, 0.500_001)
    }

    /// `Block.getFriction` under a body on the ground, 1 in the air.
    pub fn ground_friction(&self, world: CollisionWorld<'_>) -> f32 {
        if self.on_ground {
            world
                .block_state_table
                .block_state_data(self.block_moved_over(world))
                .movement_friction()
        } else {
            1.0
        }
    }

    /// `getBlockJumpFactor`: honey holds a jump down.
    pub fn jump_factor(&self, world: CollisionWorld<'_>) -> f32 {
        let table = world.block_state_table;
        let here = table
            .block_state_data(state_at(world, self.block_position()))
            .movement_jump_factor();
        if f64::from(here) == 1.0 {
            table
                .block_state_data(self.block_moved_over(world))
                .movement_jump_factor()
        } else {
            here
        }
    }

    /// `getBlockSpeedFactor`: honey and soul sand slow what moves over them.
    pub fn speed_factor(&self, world: CollisionWorld<'_>) -> f32 {
        let table = world.block_state_table;
        let here = table.block_state_data(state_at(world, self.block_position()));
        let factor = here.movement_speed_factor();
        let factor = if matches!(here.id(), "water" | "bubble_column") || f64::from(factor) != 1.0 {
            factor
        } else {
            table
                .block_state_data(self.block_moved_over(world))
                .movement_speed_factor()
        };
        // `Mth.lerp(efficiency, factor, 1)`.
        factor + self.traits.efficiency * (1.0 - factor)
    }

    /// `checkFallDamage` for the body's kind, `fell` its move's rise.
    fn fall(&mut self, world: CollisionWorld<'_>, fell: f64) {
        match self.traits.falls {
            Falls::Never => return,
            Falls::Boat => {
                self.last_yd = self.velocity.y;
                let below = self.block_position();
                let water = fluid_height(world, FluidKind::Water, [below.x, below.y - 1, below.z]);
                if !self.on_ground && water.is_some() {
                    return;
                }
            }
            Falls::Living => {
                if self.traits.stands_on_lava && self.in_lava() {
                    self.contact.fall_distance = 0.0;
                    return;
                }
                if !self.contact.in_water {
                    self.touch_water(world);
                }
                if self.contact.in_water {
                    return;
                }
            }
        }
        if self.on_ground {
            self.contact.fall_distance = 0.0;
        } else if fell < 0.0 {
            self.contact.fall_distance -= f64::from(fell as f32);
        }
    }

    /// `Block.updateEntityMovementAfterFallOn`: most blocks stop a fall; a
    /// slime block throws the body back as fast as it came and a bed two
    /// thirds as fast, a boat a fifth slower than an animal. What rises keeps
    /// its speed over either, vanilla's own quirk.
    fn land_on(&mut self, id: &str) {
        let bounce = match id {
            "slime_block" => 1.0,
            id if id.ends_with("_bed") => f64::from(0.66_f32),
            _ => {
                self.velocity.y = 0.0;
                return;
            }
        };
        let share = if self.traits.falls == Falls::Boat {
            0.8
        } else {
            1.0
        };
        if self.velocity.y < 0.0 {
            self.velocity.y = -self.velocity.y * bounce * share;
        }
    }

    /// `Entity.move`, by the body's own speed.
    // TODO: 26.2's `restituteMovementAfterCollisions` in place of `land_on`,
    // and 26.3's step over solid entities.
    pub fn move_by_speed(&mut self, place: Place<'_>) {
        let world = place.world;
        let mut wanted = self.velocity;
        if self.contact.stuck.length_squared() > 1.0e-7 {
            wanted *= self.contact.stuck;
            self.contact.stuck = DVec3::ZERO;
            self.velocity = DVec3::ZERO;
        }
        let aabb = self.aabb();
        let mut others = world.entities.to_vec();
        let reach = aabb
            .expand(wanted)
            .expand(DVec3::new(0.0, f64::from(self.traits.step), 0.0));
        others.extend(self.stable_lava(world, &reach).into_iter().map(|(_, b)| b));
        let (moved, _) = resolve_collision(
            CollisionWorld {
                entities: &others,
                ..world
            },
            aabb,
            wanted.into(),
            f64::from(self.traits.step),
            self.on_ground,
            &self.collision_context(),
        );
        // A move too short to matter leaves the body where it is.
        let length = moved.length_squared();
        if length > 1.0e-7 || wanted.length_squared() - length < 1.0e-7 {
            let from = self.position;
            self.position += moved;
            self.movements.push((from, self.position, Some(wanted)));
        }
        let x = !mth_equal(wanted.x, moved.x);
        let z = !mth_equal(wanted.z, moved.z);
        let y = wanted.y != moved.y;
        self.horizontal_collision = x || z;
        self.on_ground = y && wanted.y < 0.0;
        self.find_support(world, moved);
        let under = block_id(world, self.block_stood_on(world));
        self.fall(world, moved.y);
        if x {
            self.velocity.x = 0.0;
        }
        if z {
            self.velocity.z = 0.0;
        }
        if y {
            self.land_on(under);
        }
        let factor = f64::from(self.speed_factor(world));
        self.velocity.x *= factor;
        self.velocity.z *= factor;
    }

    /// `Entity.isFree` a step of `offset` away: no blocks, no fluid.
    pub fn is_free(&self, place: Place<'_>, offset: DVec3) -> bool {
        let there = self.aabb().offset(offset);
        if !no_collision(place.world, &there, &self.collision_context()) {
            return false;
        }
        for x in cells(there.min.x, there.max.x) {
            for y in cells(there.min.y, there.max.y) {
                for z in cells(there.min.z, there.max.z) {
                    let state = place.world.chunks.get_block_state(x, y, z);
                    let fluid = place
                        .world
                        .block_state_table
                        .block_state_data(state)
                        .fluid();
                    if fluid.kind != FluidKind::Empty {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// `Entity.applyEffectsFromBlocks`: slime slows what walks on it, and
    /// every block the body passed since the last time does what it does to
    /// what's inside it (`checkInsideBlocks`).
    pub fn apply_block_effects(&mut self, world: CollisionWorld<'_>) {
        let mut movements = std::mem::take(&mut self.movements);
        match movements.last() {
            None => movements.push((self.old_position, self.position, None)),
            Some(&(_, to, _)) if to.distance_squared(self.position) > 9.999_999_439_624_929e-11 => {
                movements.push((to, self.position, None));
            }
            Some(_) => {}
        }
        if self.on_ground && block_id(world, self.block_stood_on(world)) == "slime_block" {
            let speed = self.velocity.y.abs();
            if speed < 0.1 {
                let slow = 0.4 + speed * 0.2;
                self.velocity.x *= slow;
                self.velocity.z *= slow;
            }
        }
        let mut met: Vec<[i32; 3]> = Vec::new();
        for (from, to, wanted) in movements {
            let mut at = from;
            let way = to - from;
            let legs = match wanted {
                // `Direction.axisStepOrder`: down first, then the longer way.
                Some(wanted) if way.length_squared() > 0.0 => {
                    let (x, y, z) = (
                        DVec3::new(way.x, 0.0, 0.0),
                        DVec3::new(0.0, way.y, 0.0),
                        DVec3::new(0.0, 0.0, way.z),
                    );
                    if wanted.x.abs() < wanted.z.abs() {
                        vec![y, z, x]
                    } else {
                        vec![y, x, z]
                    }
                }
                _ => vec![way],
            };
            for leg in legs {
                if wanted.is_some() && leg == DVec3::ZERO && way != DVec3::ZERO {
                    continue;
                }
                let next = at + leg;
                self.pass_blocks(world, at, next, &mut met);
                at = next;
            }
        }
    }

    /// What the blocks between two places do to the body, each once.
    fn pass_blocks(
        &mut self,
        world: CollisionWorld<'_>,
        from: DVec3,
        to: DVec3,
        met: &mut Vec<[i32; 3]>,
    ) {
        let end = self.dims.make_bounding_box(to).deflate(MTH_EPSILON);
        let way = to - from;
        // A move along one axis sweeps a box; a slanted one is walked.
        let straight = [way.x, way.y, way.z].iter().filter(|d| **d != 0.0).count() < 2;
        let steps = if way.length_squared() < f64::from(1.0e-5_f32 * 1.0e-5_f32) {
            0
        } else if straight {
            1
        } else {
            (way.length() / 0.25).ceil().min(64.0) as usize
        };
        let long = way.length_squared() > 0.999_990_000_002_526_f64.powi(2);
        for step in (0..=steps).rev() {
            let swept = if straight && steps > 0 {
                if step == 0 {
                    break;
                }
                end.minmax(&end.offset(-way))
            } else if steps == 0 {
                end
            } else {
                end.offset(-way * (step as f64 / steps as f64))
            };
            let min = swept.min.floor().as_ivec3();
            let max = swept.max.floor().as_ivec3();
            for x in min.x..=max.x {
                for y in min.y..=max.y {
                    for z in min.z..=max.z {
                        if met.contains(&[x, y, z]) {
                            continue;
                        }
                        met.push([x, y, z]);
                        let inside = long || Aabb::block(x, y, z).intersects(&end);
                        self.inside_block(world, BlockPos::new(x, y, z), inside);
                    }
                }
            }
        }
    }

    /// `BlockState.entityInside` for the blocks that act on how a body
    /// moves. `inside`: the body ended up in the block, not just passed it.
    fn inside_block(&mut self, world: CollisionWorld<'_>, pos: BlockPos, inside: bool) {
        let table = world.block_state_table;
        let data = table.block_state_data(state_at(world, pos));
        let living = self.traits.falls != Falls::Boat;
        let stuck = match data.id() {
            "cobweb" if self.traits.weaving => DVec3::new(0.5, 0.25, 0.5),
            "cobweb" => DVec3::new(0.25, f64::from(0.05_f32), 0.25),
            "sweet_berry_bush" if living => {
                DVec3::new(f64::from(0.8_f32), 0.75, f64::from(0.8_f32))
            }
            // A living body only with its feet in it (`getInBlockState`).
            "powder_snow"
                if !living
                    || block_id(world, state_at(world, self.block_position())) == "powder_snow" =>
            {
                DVec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32))
            }
            "bubble_column" if inside => {
                let above =
                    table.block_state_data(state_at(world, BlockPos::new(pos.x, pos.y + 1, pos.z)));
                let open = (!above.has_collision()
                    || above.collision_boxes().is_some_and(<[_]>::is_empty))
                    && above.fluid().amount == 0;
                let down = data.properties().get("drag") == Some("true");
                let y = self.velocity.y;
                // `AbstractBoat.onAboveBubbleColumn` leaves the boat's speed
                // to the server.
                self.velocity.y = match (open, down) {
                    (true, _) if !living => y,
                    (true, true) => (y - 0.03).max(-0.9),
                    (true, false) => (y + 0.1).min(1.8),
                    (false, true) => (y - 0.03).max(-0.3),
                    (false, false) => (y + 0.06).min(0.7),
                };
                if !open {
                    self.contact.fall_distance = 0.0;
                }
                return;
            }
            "honey_block" => {
                self.slide_down_honey(pos);
                return;
            }
            _ => return,
        };
        self.contact.fall_distance = 0.0;
        self.contact.stuck = stuck;
    }

    /// `HoneyBlock.isSlidingDown` and `doSlideMovement`: what falls against
    /// the side of a honey block slides down it.
    fn slide_down_honey(&mut self, block: BlockPos) {
        // The speed before this tick's gravity and drag, and back again.
        let drag = f64::from(0.98_f32);
        let old_y = self.velocity.y / drag + 0.08;
        if self.on_ground
            || self.position.y > f64::from(block.y) + 0.9375 - 1.0e-7
            || old_y >= -0.08
        {
            return;
        }
        let reach = 0.4375 + f64::from(self.dims.width / 2.0);
        let dx = (f64::from(block.x) + 0.5 - self.position.x).abs();
        let dz = (f64::from(block.z) + 0.5 - self.position.z).abs();
        if dx + 1.0e-7 <= reach && dz + 1.0e-7 <= reach {
            return;
        }
        if old_y < -0.13 {
            let slow = -0.05 / old_y;
            self.velocity.x *= slow;
            self.velocity.z *= slow;
        }
        self.velocity.y = (-0.05 - 0.08) * drag;
        self.contact.fall_distance = 0.0;
    }
}

/// `Entity.moveRelative`: `input` (left, up, forward), no longer than one,
/// at `speed` along the way `y_rot` faces.
pub(super) fn relative_push(input: DVec3, speed: f32, y_rot: f32) -> DVec3 {
    let length = input.length_squared();
    if length < 1.0e-7 {
        return DVec3::ZERO;
    }
    let along = if length > 1.0 { unit(input) } else { input } * f64::from(speed);
    let (sin, cos) = crate::physics::movement::vanilla_yaw_sin_cos(y_rot);
    let (sin, cos) = (f64::from(sin), f64::from(cos));
    DVec3::new(
        along.x * cos - along.z * sin,
        along.y,
        along.z * cos + along.x * sin,
    )
}
