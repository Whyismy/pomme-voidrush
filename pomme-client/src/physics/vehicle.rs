//! What every vehicle this client moves shares, whether a mount
//! (`ridden`) or a boat (`boat`): vanilla `Entity.move`, the fluids a body
//! is in and what the blocks it passes do to it. The player's own version,
//! with sneaking and flying in it, is `movement`'s.

use azalea_block::BlockState;
use glam::DVec3;

use crate::entity::dimensions::EntityDimensions;
use crate::physics::aabb::Aabb;
use crate::physics::block_shape::CollisionContext;
use crate::physics::boat::Hull;
use crate::physics::collision::{
    CollisionWorld, find_supporting_block, no_collision, resolve_collision,
};
use crate::physics::movement::{
    DEG_TO_RAD, Pushed, bubble_column_speed, cells_crossed, collided_axes, is_over,
    limit_piston_movement, move_counts, mth_cos, mth_sin, restitute, speed_after_fall_on,
};
use crate::position::BlockPos;
use crate::version::session_protocol;
use crate::world::block::{BlockStateData, FluidKind};

/// `Mth.EPSILON`, a float widened.
pub(crate) const MTH_EPSILON: f64 = 1.0e-5_f32 as f64;
/// The protocols of the versions the rules changed in.
pub const PROTOCOL_26_1: i32 = 775;
pub const PROTOCOL_26_2: i32 = 776;
pub const PROTOCOL_26_3: i32 = 777;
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
    /// `pistonDeltas` and `pistonDeltasGameTime`.
    piston_deltas: [f64; 3],
    piston_deltas_tick: u64,
}

/// How `checkFallDamage` goes for a body's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Falls {
    /// `LivingEntity`: a dry one looks for fluids again once it moved.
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
    /// `getGravity`, and whether Slow Falling holds it down.
    pub gravity: f64,
    pub slow_falling: bool,
    /// `getAirDrag` and `getEntityBounciness`, which a bounce answers to
    /// from 26.2 on.
    pub air_drag: f32,
    pub bounciness: f64,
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
    /// Whether this client moves it (`Entity.canSimulateMovement`).
    pub driven: bool,
    /// The boat it sits in.
    pub hull: Option<Hull>,
    /// `AbstractBoat.lastYd`.
    pub last_yd: f64,
    /// How far each piston moved it, and how high it then was.
    pub pushes: Vec<(DVec3, f64)>,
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

impl Pushed for Body {
    fn aabb(&self) -> Aabb {
        Body::aabb(self)
    }

    fn velocity(&mut self) -> &mut DVec3 {
        &mut self.velocity
    }

    fn moves_itself(&self) -> bool {
        self.driven
    }

    fn stands_on(&self, pos: BlockPos, top: &Aabb) -> bool {
        self.on_ground && (self.contact.support == Some(pos) || is_over(self.position, top))
    }

    fn push(&mut self, place: Place<'_>, delta: DVec3, tick: u64) {
        let contact = &mut self.contact;
        let (moved, at) = (&mut contact.piston_deltas, &mut contact.piston_deltas_tick);
        let delta = limit_piston_movement(moved, at, delta, tick);
        let from = self.position;
        if delta != DVec3::ZERO {
            self.let_loose();
            let moved = self.move_by(place, delta);
            self.pushes.push((moved, self.position.y));
        }
        // `moveEntityByPiston` has the blocks act on it at once.
        self.movements.clear();
        self.meet_blocks(place.world, vec![(from, self.position, None)]);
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

/// What a current adds to a body's speed: `flow`, the sum of the `count`
/// flows it touches, brought to `current` whatever their strength. Up to
/// 1.21.11 (`Entity.updateFluidHeightAndDoFluidPushing`) any flow at all
/// pushed; from 26.1 on (`EntityFluidInteraction`'s `applyCurrentTo`) not one
/// next to nothing.
fn current_push(flow: DVec3, count: u32, current: f64, at_rest: bool, protocol: i32) -> DVec3 {
    /// A body at rest is always nudged at least this much.
    const LEAST: f64 = 0.004_500_000_000_000_000_5;
    let way = if protocol >= PROTOCOL_26_1 {
        if flow.length_squared() < MTH_EPSILON {
            return DVec3::ZERO;
        }
        flow
    } else {
        if flow == DVec3::ZERO {
            return flow;
        }
        flow * (1.0 / f64::from(count))
    };
    let push = unit(way) * current;
    if at_rest && push.length() < LEAST {
        unit(push) * LEAST
    } else {
        push
    }
}

/// How much of its fall the block under it throws back at a body, from 26.2
/// on (`Entity.restituteMovementAfterCollisions`): none of one no faster than
/// a tick's `gravity`, or on honey (`BlockTags.SUPPRESSES_BOUNCE`), and a
/// fifth less of anything lifeless (`getBlockBounciness`).
fn landing_lift(
    under: &BlockStateData,
    fall_y: f64,
    gravity: f64,
    bounciness: f64,
    living: bool,
    protocol: i32,
) -> f64 {
    let slow = if protocol >= PROTOCOL_26_3 {
        -fall_y <= gravity
    } else {
        -fall_y < gravity
    };
    if slow || under.id() == "honey_block" {
        return 0.0;
    }
    let block = under.bounce_restitution();
    bounciness.max(f64::from(if living { block } else { block * 0.8 }))
}

/// Whether a bubble column has a say in how fast a body goes, `driven` by this
/// client or not: from 26.3 on (`Entity.handleOnInsideBubbleColumn`) not for
/// what the server moves.
fn column_moves(driven: bool, protocol: i32) -> bool {
    driven || protocol < PROTOCOL_26_3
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
            driven: true,
            hull: None,
            last_yd: 0.0,
            pushes: Vec::new(),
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

    /// `getEffectiveGravity`.
    pub fn gravity(&self) -> f64 {
        if self.traits.slow_falling && self.velocity.y <= 0.0 {
            self.traits.gravity.min(0.01)
        } else {
            self.traits.gravity
        }
    }

    fn living(&self) -> bool {
        self.traits.falls != Falls::Boat
    }

    /// `Entity.updateFluidHeightAndDoFluidPushing`, or from 26.1 on
    /// `EntityFluidInteraction`: how deep the body is in `kind`, `None` where
    /// it isn't, its current having pushed the body.
    fn touch_fluid(
        &mut self,
        world: CollisionWorld<'_>,
        kind: FluidKind,
        current: f64,
    ) -> Option<f64> {
        let protocol = session_protocol();
        let since_26 = protocol >= PROTOCOL_26_1;
        let mut aabb = self.aabb().deflate(0.001);
        // Before 26.1 the depth counted from the deflated box.
        let floor = if since_26 {
            self.aabb().min.y
        } else {
            aabb.min.y
        };
        if let Some(hull) = self.hull {
            aabb.min.y = hull.wet_from(&aabb, kind, protocol)?;
        }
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
        let at_rest = self.velocity.x.abs() < 0.003 && self.velocity.z.abs() < 0.003;
        self.velocity += current_push(flow, count, current, at_rest, protocol);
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

    /// `Entity.updateInWaterStateAndDoFluidPushing`, or from 26.1 on
    /// `updateFluidInteraction`.
    fn touch_fluids(&mut self, place: Place<'_>) {
        self.touch_water(place.world);
        let current = if place.fast_lava {
            FAST_LAVA_CURRENT
        } else {
            LAVA_CURRENT
        };
        self.contact.lava_height = self
            .touch_fluid(place.world, FluidKind::Lava, current)
            .unwrap_or(0.0);
    }

    /// `Entity.baseTick`, as far as it moves the body.
    pub fn base_tick(&mut self, place: Place<'_>) {
        self.touch_fluids(place);
        if self.in_lava() {
            self.contact.fall_distance *= 0.5;
        }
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
    fn fall(&mut self, place: Place<'_>, fell: f64) {
        let world = place.world;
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
                // Before 26.1 it only looked for water.
                if !self.contact.in_water && session_protocol() >= PROTOCOL_26_1 {
                    self.touch_fluids(place);
                } else if !self.contact.in_water {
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

    /// What a move stopped on these axes leaves of the body's speed:
    /// `Entity.restituteMovementAfterCollisions` from 26.2 on, before that
    /// `Block.updateEntityMovementAfterFallOn`, whose bounces throw a boat
    /// back a fifth slower than an animal. No mount holds a bounce down
    /// (`isSuppressingBounce`): that takes the sneak key. What the server
    /// moves only ever stopped at walls, and that before 26.2.
    fn stop(&mut self, world: CollisionWorld<'_>, resolved_y: f64, [x, y, z]: [bool; 3]) {
        let protocol = session_protocol();
        if !(x || y || z) || !self.driven && protocol >= PROTOCOL_26_2 {
            return;
        }
        let state = self.block_stood_on(world);
        let under = world.block_state_table.block_state_data(state);
        if protocol >= PROTOCOL_26_2 {
            let bounciness = self.traits.bounciness;
            let (fall_y, gravity) = (self.velocity.y, self.gravity());
            let lift = if self.on_ground {
                let living = self.living();
                landing_lift(under, fall_y, gravity, bounciness, living, protocol)
            } else {
                bounciness
            };
            self.velocity = restitute(
                self.velocity,
                resolved_y,
                [x, y, z],
                bounciness,
                lift,
                gravity,
                f64::from(self.traits.air_drag),
            );
            return;
        }
        if x {
            self.velocity.x = 0.0;
        }
        if z {
            self.velocity.z = 0.0;
        }
        if y && self.driven {
            let falls = self.velocity.y < 0.0;
            self.velocity.y = speed_after_fall_on(under.id(), self.velocity.y, false);
            if falls && !self.living() {
                self.velocity.y *= 0.8;
            }
        }
    }

    /// `Entity.move`, by the body's own speed.
    pub fn move_by_speed(&mut self, place: Place<'_>) {
        let (wanted, stuck) = (self.velocity, self.contact.stuck);
        let held = self.let_loose();
        self.move_by(place, if held { wanted * stuck } else { wanted });
    }

    /// Ends the hold of what the body is stuck in, which stops it; whether
    /// anything held it.
    fn let_loose(&mut self) -> bool {
        let held = self.contact.stuck.length_squared() > 1.0e-7;
        if held {
            self.contact.stuck = DVec3::ZERO;
            self.velocity = DVec3::ZERO;
        }
        held
    }

    /// The rest of `Entity.move`, by `wanted`: how far it got.
    fn move_by(&mut self, place: Place<'_>, wanted: DVec3) -> DVec3 {
        let world = place.world;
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
        let from = self.position;
        if move_counts(wanted, moved) {
            self.position += moved;
            self.movements.push((from, self.position, Some(wanted)));
        }
        let collided = collided_axes(wanted, moved);
        let [x, y, z] = collided;
        self.horizontal_collision = x || z;
        if self.driven || wanted.y != 0.0 {
            self.on_ground = y && wanted.y < 0.0;
            self.find_support(world, moved);
        }
        if self.driven {
            self.fall(place, moved.y);
        }
        self.stop(world, moved.y, collided);
        let factor = f64::from(self.speed_factor(world));
        self.velocity.x *= factor;
        self.velocity.z *= factor;
        self.position - from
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

    /// `Entity.applyEffectsFromBlocks`, for all the body did since the last
    /// time.
    pub fn apply_block_effects(&mut self, world: CollisionWorld<'_>) {
        let mut movements = std::mem::take(&mut self.movements);
        match movements.last() {
            None => movements.push((self.old_position, self.position, None)),
            Some(&(_, to, _)) if to.distance_squared(self.position) > 9.999_999_439_624_929e-11 => {
                movements.push((to, self.position, None));
            }
            Some(_) => {}
        }
        self.meet_blocks(world, movements);
    }

    /// Slime slows what walks on it, and every block the body passed on its
    /// `movements` does what it does to what's inside it
    /// (`checkInsideBlocks`).
    fn meet_blocks(&mut self, world: CollisionWorld<'_>, movements: Vec<Movement>) {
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
            let end = self.dims.make_bounding_box(to);
            for (cell, inside) in cells_crossed(&end, from - to, wanted) {
                if !met.contains(&cell) {
                    met.push(cell);
                    self.inside_block(world, BlockPos::new(cell[0], cell[1], cell[2]), inside);
                }
            }
        }
    }

    /// `BlockState.entityInside` for the blocks that act on how a body
    /// moves. `inside`: the body ended up in the block, not just passed it.
    fn inside_block(&mut self, world: CollisionWorld<'_>, pos: BlockPos, inside: bool) {
        let table = world.block_state_table;
        let data = table.block_state_data(state_at(world, pos));
        let living = self.living();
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
                // `AbstractBoat.onAboveBubbleColumn` only shakes a boat on
                // top of one: the server has it launched or pulled under.
                if (living || !open) && column_moves(self.driven, session_protocol()) {
                    self.velocity.y = bubble_column_speed(self.velocity.y, down, open);
                }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::block::BlockStateTable;

    /// Currents push alike whatever their strength; next to none pushed as
    /// hard as any up to 1.21.11, and doesn't push at all from 26.1 on.
    #[test]
    fn a_current_pushes_the_same_whatever_its_strength() {
        let flow = DVec3::new(1.8, 0.0, 0.0);
        for protocol in [774, PROTOCOL_26_1, PROTOCOL_26_3] {
            let push = current_push(flow, 2, WATER_CURRENT, false, protocol);
            assert!((push.x - WATER_CURRENT).abs() < 1.0e-12);
        }
        let trickle = DVec3::new(1.0e-3, 0.0, 0.0);
        assert!(current_push(trickle, 1, WATER_CURRENT, false, 774).x > 0.0139);
        assert_eq!(
            current_push(trickle, 1, WATER_CURRENT, false, PROTOCOL_26_1),
            DVec3::ZERO
        );
        // What lies still is nudged harder than slow lava would.
        let nudge = current_push(flow, 2, LAVA_CURRENT, true, PROTOCOL_26_3);
        assert!((nudge.x - 0.0045).abs() < 1.0e-12);
    }

    /// A column lifts what is in it, which forgets how far it fell. What the
    /// server moves it leaves alone from 26.3 on.
    #[test]
    fn a_column_lifts_what_is_moved_here() {
        let chunks = crate::world::chunk::ChunkStore::with_origin_chunk();
        let table = BlockStateTable::native();
        let column = table.find_state("bubble_column", &[("drag", "false")]);
        for y in 60..63 {
            chunks.set_block_state(8, y, 8, column, table);
        }
        let traits = Traits {
            falls: Falls::Boat,
            step: 0.0,
            drifts: true,
            efficiency: 0.0,
            weaving: false,
            stands_on_lava: false,
            gravity: 0.04,
            slow_falling: false,
            air_drag: 1.0,
            bounciness: 0.0,
        };
        let dims = EntityDimensions {
            width: 0.9,
            height: 0.5,
        };
        let at = DVec3::new(8.5, 60.2, 8.5);
        let mut body = Body::new(at, DVec3::ZERO, false, dims, traits, Contact::default());
        body.contact.fall_distance = 3.0;
        body.apply_block_effects(CollisionWorld::new(&chunks, table));
        assert_eq!((body.velocity.y, body.contact.fall_distance), (0.06, 0.0));

        assert!(column_moves(true, PROTOCOL_26_3) && !column_moves(false, PROTOCOL_26_3));
        assert!(column_moves(false, PROTOCOL_26_2));
    }

    /// Slime throws all of a fall back at a horse and four fifths at a boat,
    /// honey nothing. What falls no faster than a tick's gravity stays down,
    /// from 26.3 on one falling exactly that fast too.
    #[test]
    fn a_landing_bounces_by_the_block() {
        let table = BlockStateTable::native();
        let lift = |id: &str, fall_y, bounciness, living, protocol| {
            let block = table.block_state_data(table.find_state(id, &[]));
            landing_lift(block, fall_y, 0.08, bounciness, living, protocol)
        };
        assert_eq!(lift("slime_block", -0.5, 0.0, true, PROTOCOL_26_2), 1.0);
        let boat = lift("slime_block", -0.5, 0.0, false, PROTOCOL_26_2);
        assert_eq!(boat, f64::from(0.8_f32));
        assert_eq!(lift("stone", -0.5, 0.0, true, PROTOCOL_26_2), 0.0);
        assert_eq!(lift("stone", -0.5, 0.3, true, PROTOCOL_26_2), 0.3);
        assert_eq!(lift("honey_block", -0.5, 0.3, true, PROTOCOL_26_2), 0.0);
        assert_eq!(lift("slime_block", -0.07, 0.0, true, PROTOCOL_26_2), 0.0);
        assert_eq!(lift("slime_block", -0.08, 0.0, true, PROTOCOL_26_2), 1.0);
        assert_eq!(lift("slime_block", -0.08, 0.0, true, PROTOCOL_26_3), 0.0);
    }
}
