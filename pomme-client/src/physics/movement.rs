// TODO: fall damage - track fall distance, reset on water entry, apply damage
// on ground impact; Player.causeFallDamage returns false when may_fly, and
// fall distance resets every tick while flying

use azalea_block::BlockState;
use glam::{DVec3, dvec3};

use super::aabb::Aabb;
use super::block_shape::CollisionContext;
use super::collision::{
    CollisionWorld, find_supporting_block, no_collision, resolve_collision, state_boxes,
    suffocates_in,
};
use super::vehicle::{PROTOCOL_26_3, Place};
use crate::app::input::{self, InputState};
use crate::attribute::AttributeKind;
use crate::entity::components::Velocity;
use crate::mob_effect;
use crate::player::{CROUCH_HEIGHT, LocalPlayer, STANDING_HEIGHT, is_spectator};
use crate::position::{BlockPos, ChunkPos};
use crate::world::block::model::Direction;
use crate::world::block::{BlockStateData, BlockStateTable, BlockTags, FluidKind};
use crate::world::chunk::ChunkStore;
use crate::world::piston::{self, MovingPiston};

// The player's defaults for the attributes physics reads (see
// [`attribute`]); the server's modifiers and potion effects come on top.
const GRAVITY: f64 = 0.08;
// Vanilla mixes float and double physics values. Keep float values as f32 until
// the exact point where vanilla widens them into Vec3/AABB doubles.
const JUMP_VELOCITY: f32 = 0.42;
const VERTICAL_DRAG: f32 = 0.98;
const HORIZONTAL_DRAG: f32 = 0.91;
const GROUND_ACCEL_FACTOR: f32 = 0.216_000_02;
// Player.createAttributes receives 0.1f; the sprint modifier amount is 0.3f.
// Both are widened into the double-backed attribute system before
// Player.getSpeed casts the final value back to float.
const MOVEMENT_SPEED_ATTRIBUTE: f64 = 0.1_f32 as f64;
pub(crate) const SPRINT_SPEED_MODIFIER: f64 = 0.3_f32 as f64;
// SNEAKING_SPEED is a double attribute (default 0.3), then LocalPlayer casts it
// to float before scaling its Vec2 input.
const SNEAKING_SPEED: f32 = 0.3_f64 as f32;
const INPUT_DAMPING: f32 = 0.98;
const AIR_ACCELERATION: f32 = 0.02;
const WATER_ACCELERATION: f32 = 0.02;
// `travelInWater`'s drag at full water movement efficiency.
const EFFICIENT_WATER_DRAG: f32 = 0.546_000_06;
// `travelInWater` under Dolphin's Grace.
const DOLPHINS_GRACE_WATER_DRAG: f32 = 0.96;
const WATER_HORIZONTAL_DRAG: f32 = 0.8;
const WATER_HORIZONTAL_DRAG_SPRINT: f32 = 0.9;
const WATER_VERTICAL_DRAG: f32 = 0.8;
// STEP_HEIGHT is a double attribute, but LivingEntity.maxUpStep casts it to
// float.
const STEP_HEIGHT: f32 = 0.6_f64 as f32;
const SPRINT_JUMP_BOOST: f64 = 0.2;
const FLYING_VERTICAL_FRICTION: f64 = 0.6;
// Vanilla Player.getFlyingSpeed values are floats.
const SPRINT_AIR_ACCELERATION: f32 = 0.025_999_999;
const SPRINT_HUNGER_THRESHOLD: u32 = 6;
const JUMP_DELAY_TICKS: u32 = 10;
// Vanilla `LivingEntity.jumpInLiquid` / `goDownInWater` add/subtract 0.04f.
const LIQUID_JUMP_ACCELERATION: f32 = 0.04;
const DEFAULT_SPRINT_WINDOW: u32 = 7;
const FLY_TOGGLE_WINDOW: u32 = 7;
// Mth.equal(double, double) widens the float EPSILON constant to double.
const MTH_EQUAL_EPSILON: f64 = 1.0e-5_f32 as f64;
const MINOR_COLLISION_ANGLE: f64 = 0.139_626_339_077_949_52;
const CLIMB_UP_VELOCITY: f64 = 0.2;
const CLIMB_MAX_FALL_SPEED: f32 = 0.15;
pub(super) const DEG_TO_RAD: f32 = std::f32::consts::PI / 180.0_f32;
const SIN_SCALE: f64 = 10_430.378_350_470_453;

/// Vanilla `Mth.SIN`: 65536 samples of one turn, in its own division form.
static SIN: std::sync::LazyLock<Box<[f32]>> = std::sync::LazyLock::new(|| {
    (0..65536)
        .map(|i| (f64::from(i) / SIN_SCALE).sin() as f32)
        .collect()
});

/// The vehicle the player rides, as the sprint and flight-toggle gates see it.
#[derive(Clone, Copy)]
pub struct Vehicle {
    /// `jumpableVehicle() != null`.
    pub jumpable: bool,
    /// `vehicleCanSprint`: a camel this client steers.
    pub can_sprint: bool,
}

pub fn tick(
    player: &mut LocalPlayer,
    input: &InputState,
    world: CollisionWorld<'_>,
    tags: &BlockTags,
    use_speed_multiplier: f32,
    slow_due_to_using_item: bool,
    vehicle: Option<Vehicle>,
) {
    let is_passenger = vehicle.is_some();
    // `Player.tick` and `Entity.baseTick`.
    if is_passenger || is_spectator(player.game_mode) {
        player.on_ground = false;
    }
    player.was_in_powder_snow = std::mem::take(&mut player.in_powder_snow);
    let raw_jump_held = input.performing_action(input::Action::Jump);

    // `Player.tick` snapshots `wasUnderwater` before `Entity.baseTick`
    // refreshes fluid contact (and applies its current).
    player.under_water = player.eyes_in_water;
    player.update_water_state(world.chunks, world.block_state_table, is_passenger);

    if player.flying {
        // Vanilla `Player.aiStep`.
        player.fall_distance = 0.0;
    }

    // Vanilla `LivingEntity.aiStep`.
    if player.no_jump_delay > 0 {
        player.no_jump_delay -= 1;
    }

    update_movement_crouching_state(player, world, is_passenger);
    player.tick_eye_height();

    // Vanilla `LocalPlayer.modifyInput` keeps the entire input pipeline in
    // float: damping, item-use slowdown, sneaking slowdown, then square remap.
    let moving_slowly = is_moving_slowly(player);
    let sneaking_speed =
        attribute(player, AttributeKind::SneakingSpeed, SNEAKING_SPEED.into()) as f32;
    let (mut forward, mut strafe) = movement_input(
        input,
        moving_slowly.then_some(sneaking_speed),
        // What a rider uses doesn't slow what they ride.
        if is_passenger {
            1.0
        } else {
            use_speed_multiplier
        },
    );
    if player.sees_through_other {
        // `LivingEntity.applyInput`: what the player last asked for fades.
        (forward, strafe) = (player.move_forward * 0.98, player.move_strafe * 0.98);
    }
    let forward_pressed = has_forward_impulse(input);
    // 26.3 leaves a passenger where its vehicle has it.
    let protocol = crate::version::session_protocol();
    if !is_spectator(player.game_mode) && !(is_passenger && protocol >= 777) {
        let ctx = collision_context(player, player.was_shift_pressed);
        for (dx, dz) in [(-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0), (1.0, 1.0)] {
            move_towards_closest_space(player, world, &ctx, dx, dz);
        }
    }

    update_sprint_state(
        player,
        input,
        forward_pressed,
        slow_due_to_using_item,
        vehicle,
    );

    let (sin_y_rot, cos_y_rot) = vanilla_yaw_sin_cos(player.look_dir.y_rot_deg());

    let toggled_flight = update_fly_state(player, input, world, vehicle, sin_y_rot, cos_y_rot);

    // `LocalPlayer.aiStep`: a fresh press of jump in the air opens an
    // elytra, and the server is told.
    if raw_jump_held
        && !toggled_flight
        && !player.was_jump_pressed
        && !on_climbable(player, world.chunks, world.block_state_table, tags)
        && try_to_start_fall_flying(player, is_passenger, input.selected_slot())
    {
        player.start_fall_flying = true;
    }

    // `LocalPlayer.aiStep`'s `goDownInWater`, before the living jump.
    if player.in_water
        && input.performing_action(input::Action::Sneak)
        && player.is_affected_by_fluids()
    {
        player.velocity.y -= f64::from(LIQUID_JUMP_ACCELERATION);
    }

    if player.flying && !player.sees_through_other {
        let mut input_ya = 0.0f32;
        if input.performing_action(input::Action::Sneak) {
            input_ya -= 1.0;
        }
        if raw_jump_held {
            input_ya += 1.0;
        }
        if input_ya != 0.0 {
            // Vanilla does this math in f32 before widening.
            player.velocity.y += f64::from(input_ya * player.fly_speed * 3.0);
        }
    }

    // `LivingEntity.aiStep` starts here.
    normalize_tiny_velocity(&mut player.velocity);

    // `Player.isImmobile` (asleep) zeroes locomotion and jump input; travel
    // still runs.
    let mut jump_held = raw_jump_held && !player.sees_through_other;
    apply_living_immobility(player, &mut forward, &mut strafe, &mut jump_held);

    // Vanilla `LivingEntity.aiStep`: swim upward when submerged past the jump
    // threshold, in water or in lava, otherwise a full jump off the ground or
    // the shallow-fluid floor.
    if jump_held && player.is_affected_by_fluids() {
        let fluid_height = if player.in_lava {
            player.lava_height
        } else {
            player.fluid_height
        };
        let in_water = player.in_water && fluid_height > 0.0;
        let threshold = player.fluid_jump_threshold();
        let deep = !player.on_ground || fluid_height > threshold;
        if (in_water || player.in_lava) && deep {
            player.velocity.y += f64::from(LIQUID_JUMP_ACCELERATION);
        } else if (player.on_ground || (in_water && fluid_height <= threshold))
            && player.no_jump_delay == 0
        {
            jump_from_ground(player, world, sin_y_rot, cos_y_rot);
            player.no_jump_delay = JUMP_DELAY_TICKS;
        }
    } else {
        player.no_jump_delay = 0;
    }

    player.move_forward = forward;
    player.move_strafe = strafe;
    // `LivingEntity.aiStep`'s `updateFallFlying` (the client's half): a
    // slow glide stops a fall from adding up.
    if player.fall_flying {
        player.fall_fly_ticks += 1;
        if player.velocity.y > -0.5 && player.fall_distance > 1.0 {
            player.fall_distance = 1.0;
        }
    } else {
        player.fall_fly_ticks = 0;
    }
    travel(
        player, input, world, tags, forward, strafe, sin_y_rot, cos_y_rot,
    );
    apply_effects_from_blocks(player, input, world);
    // `Player.aiStep`, for what is aimed at next tick.
    player.head_y_rot = player.look_dir.y_rot_deg();

    player.tick_air_supply();
    stop_flying_on_ground(player);

    // `Player.updatePlayerPose` runs after movement, so the new pose applies
    // from next tick.
    update_player_pose(player, input, world, is_passenger);

    player.was_forward_pressed = forward_pressed;
    player.was_shift_pressed = input.performing_action(input::Action::Sneak);
    player.was_jump_pressed = raw_jump_held;
}

/// Vanilla `LocalPlayer.moveTowardsClosestSpace`: a corner of the player that
/// is inside a block is pushed toward the nearest side with room.
fn move_towards_closest_space(
    player: &mut LocalPlayer,
    world: CollisionWorld<'_>,
    ctx: &CollisionContext,
    dx: f64,
    dz: f64,
) {
    let reach = f64::from(0.6_f32 * player.scale) * 0.35;
    let (x, z) = (
        player.position.x + dx * reach,
        player.position.z + dz * reach,
    );
    let (cell_x, cell_z) = (x.floor(), z.floor());
    let body = player.bounding_box();
    let suffocates_at = |cell_x: f64, cell_z: f64| {
        let column = Aabb::new(
            dvec3(cell_x, body.min.y, cell_z),
            dvec3(cell_x + 1.0, body.max.y, cell_z + 1.0),
        );
        suffocates_in(world, &column.deflate(1.0e-7), ctx)
    };
    if !suffocates_at(cell_x, cell_z) {
        return;
    }
    let (in_x, in_z) = (x - cell_x, z - cell_z);
    let mut nearest = f64::MAX;
    let mut toward = None;
    for (step_x, step_z, distance) in [
        (-1.0, 0.0, in_x),
        (1.0, 0.0, 1.0 - in_x),
        (0.0, -1.0, in_z),
        (0.0, 1.0, 1.0 - in_z),
    ] {
        if distance < nearest && !suffocates_at(cell_x + step_x, cell_z + step_z) {
            nearest = distance;
            toward = Some((step_x, step_z));
        }
    }
    match toward {
        Some((step_x, 0.0)) => player.velocity.x = 0.1 * step_x,
        Some((_, step_z)) => player.velocity.z = 0.1 * step_z,
        None => {}
    }
}

fn apply_living_immobility(
    player: &LocalPlayer,
    forward: &mut f32,
    strafe: &mut f32,
    jumping: &mut bool,
) {
    if player.is_sleeping() {
        *forward = 0.0;
        *strafe = 0.0;
        *jumping = false;
    }
}

/// Vanilla `Player.tryToStartFallFlying`: gliding starts if it can, out of
/// water, and from 26.3 on out of lava.
fn try_to_start_fall_flying(player: &mut LocalPlayer, is_passenger: bool, selected: u8) -> bool {
    let in_liquid = player.in_water || player.in_lava && crate::version::session_protocol() >= 777;
    if player.fall_flying || !can_glide(player, is_passenger, selected) || in_liquid {
        return false;
    }
    player.fall_flying = true;
    true
}

/// Vanilla `Player.canGlide`: in the air, not flying or riding or
/// levitating, and wearing a glider that has a use left, or holding one whose
/// `equippable` slot is that hand.
fn can_glide(player: &LocalPlayer, is_passenger: bool, selected: u8) -> bool {
    use azalea_inventory::components::EquipmentSlot;
    if player.flying
        || player.on_ground
        || is_passenger
        || player.effects.amplifier(mob_effect::LEVITATION).is_some()
    {
        return false;
    }
    [
        EquipmentSlot::Mainhand,
        EquipmentSlot::Offhand,
        EquipmentSlot::Feet,
        EquipmentSlot::Legs,
        EquipmentSlot::Chest,
        EquipmentSlot::Head,
    ]
    .into_iter()
    .any(|slot| {
        player
            .inventory
            .equipped(slot, selected)
            .is_some_and(|stack| crate::player::inventory::can_glide_using(stack, slot))
    })
}

/// Vanilla `Entity.calculateViewVector`: where a look (degrees) points.
pub fn look_angle(x_rot_deg: f32, y_rot_deg: f32) -> DVec3 {
    let x_rot = x_rot_deg * DEG_TO_RAD;
    let y_rot = -y_rot_deg * DEG_TO_RAD;
    let (cos_y, sin_y) = (mth_cos(y_rot), mth_sin(y_rot));
    let (cos_x, sin_x) = (mth_cos(x_rot), mth_sin(x_rot));
    dvec3(
        f64::from(sin_y * cos_x),
        f64::from(-sin_x),
        f64::from(cos_y * cos_x),
    )
}

/// Vanilla `TridentItem.releaseUsing` for a Riptide of `strength`, as the
/// client plays it: a push along the look, off the ground first.
pub fn riptide(player: &mut LocalPlayer, world: CollisionWorld<'_>, strength: f32, sneaking: bool) {
    let (sin_x, cos_x) = {
        let angle = player.look_dir.x_rot_deg() * DEG_TO_RAD;
        (mth_sin(angle), mth_cos(angle))
    };
    let (sin_y, cos_y) = vanilla_yaw_sin_cos(player.look_dir.y_rot_deg());
    let (x, y, z) = (-sin_y * cos_x, -sin_x, cos_y * cos_x);
    let length = mth_sqrt(x * x + y * y + z * z);
    *player.velocity += dvec3(
        f64::from(x * (strength / length)),
        f64::from(y * (strength / length)),
        f64::from(z * (strength / length)),
    );
    player.spin_ticks = 20;
    if player.on_ground {
        move_by_itself(
            player,
            world,
            sneaking,
            dvec3(0.0, f64::from(1.199_999_9_f32), 0.0),
        );
    }
}

/// Vanilla `LivingEntity.aiStep`'s `checkAutoSpinAttack`: a spin ends on what
/// it hits, thrown back from anything alive (`hits`), or at a wall.
pub fn tick_spin(player: &mut LocalPlayer, hits: impl FnOnce(&Aabb) -> bool) {
    if player.spin_ticks == 0 {
        return;
    }
    player.spin_ticks -= 1;
    let now = player.bounding_box();
    let before = now.offset(DVec3::from(player.prev_position) - DVec3::from(player.position));
    if hits(&Aabb::new(now.min.min(before.min), now.max.max(before.max))) {
        player.spin_ticks = 0;
        *player.velocity *= -0.2;
    } else if player.horizontal_collision {
        player.spin_ticks = 0;
    }
}

/// Vanilla `FireworkRocketEntity.tick` for the glider a rocket is attached
/// to: each tick the rocket lasts, the glide is pushed a tenth of a block
/// along the look and half way toward a block and a half a tick that way.
pub(crate) fn firework_boost(movement: DVec3, x_rot_deg: f32, y_rot_deg: f32) -> DVec3 {
    let look = look_angle(x_rot_deg, y_rot_deg);
    // Summed in vanilla's order, down to the last bit.
    movement + (look * 0.1 + (look * 1.5 - movement) * 0.5)
}

/// Vanilla `LivingEntity.updateFallFlyingMovement`: a glide's new velocity,
/// from the old one, where the glider looks (degrees) and gravity. Looking
/// level trades almost no height for distance, looking down dives and
/// gathers speed, and looking up spends speed to climb.
fn fall_flying_movement(movement: DVec3, x_rot_deg: f32, y_rot_deg: f32, gravity: f64) -> DVec3 {
    let look = look_angle(x_rot_deg, y_rot_deg);
    let x_rot = x_rot_deg * DEG_TO_RAD;

    let look_horizontal = (look.x * look.x + look.z * look.z).sqrt();
    let move_horizontal = (movement.x * movement.x + movement.z * movement.z).sqrt();
    let lift = f64::from(x_rot).cos().powi(2);
    let mut movement = movement + dvec3(0.0, gravity * (-1.0 + lift * 0.75), 0.0);
    if movement.y < 0.0 && look_horizontal > 0.0 {
        let convert = movement.y * -0.1 * lift;
        movement += dvec3(
            look.x * convert / look_horizontal,
            convert,
            look.z * convert / look_horizontal,
        );
    }
    if x_rot < 0.0 && look_horizontal > 0.0 {
        let convert = move_horizontal * f64::from(-mth_sin(x_rot)) * 0.04;
        movement += dvec3(
            -look.x * convert / look_horizontal,
            convert * 3.2,
            -look.z * convert / look_horizontal,
        );
    }
    if look_horizontal > 0.0 {
        movement += dvec3(
            (look.x / look_horizontal * move_horizontal - movement.x) * 0.1,
            0.0,
            (look.z / look_horizontal * move_horizontal - movement.z) * 0.1,
        );
    }
    movement
        * dvec3(
            f64::from(0.99_f32),
            f64::from(0.98_f32),
            f64::from(0.99_f32),
        )
}

/// Vanilla `LivingEntity.travelFallFlying`: the glide, then the move. On
/// something climbable the glide ends in an ordinary tick of air travel.
#[allow(clippy::too_many_arguments)]
fn tick_fall_flying(
    player: &mut LocalPlayer,
    input: &InputState,
    world: CollisionWorld<'_>,
    tags: &BlockTags,
    forward: f32,
    strafe: f32,
    sin_y_rot: f32,
    cos_y_rot: f32,
) {
    if on_climbable(player, world.chunks, world.block_state_table, tags) {
        tick_land(
            player, input, world, tags, forward, strafe, sin_y_rot, cos_y_rot,
        );
        player.fall_flying = false;
        return;
    }
    *player.velocity = fall_flying_movement(
        *player.velocity,
        player.look_dir.x_rot_deg(),
        player.look_dir.y_rot_deg(),
        effective_gravity(player),
    );
    apply_collision(player, input, world, forward, strafe, sin_y_rot, cos_y_rot);
}

/// Vanilla `LivingEntity.travel`: fluid travel only when fluids affect the
/// player (not while flying).
#[allow(clippy::too_many_arguments)]
fn travel(
    player: &mut LocalPlayer,
    input: &InputState,
    world: CollisionWorld<'_>,
    tags: &BlockTags,
    forward: f32,
    strafe: f32,
    sin_y_rot: f32,
    cos_y_rot: f32,
) {
    if player.in_water && player.is_affected_by_fluids() {
        tick_water(
            player, input, world, tags, forward, strafe, sin_y_rot, cos_y_rot,
        );
    } else if player.in_lava && player.is_affected_by_fluids() {
        tick_lava(player, input, world, forward, strafe, sin_y_rot, cos_y_rot);
    } else if player.fall_flying {
        tick_fall_flying(
            player, input, world, tags, forward, strafe, sin_y_rot, cos_y_rot,
        );
    } else {
        tick_land(
            player, input, world, tags, forward, strafe, sin_y_rot, cos_y_rot,
        );
    }
}

/// Touching down cancels flight, even in creative.
fn stop_flying_on_ground(player: &mut LocalPlayer) {
    if player.on_ground && player.flying && player.game_mode != 3 {
        player.flying = false;
        player.abilities_dirty = true;
    }
}

/// Vanilla dead-player `LivingEntity.aiStep`: input is immobile, but travel
/// still applies existing velocity, gravity, collision, and drag until tick-20
/// removal. `forward_pressed` keeps the player's run up, as it is only without
/// a death screen, which lets go of every key.
pub fn tick_dead(
    player: &mut LocalPlayer,
    world: CollisionWorld<'_>,
    tags: &BlockTags,
    is_passenger: bool,
    forward_pressed: bool,
) {
    player.no_jump_delay = 0;

    // Local players enter death through SetHealth; entity event 3 intentionally
    // skips LivingEntity.die for players, so the current ordinary player pose
    // remains authoritative until Player.updatePlayerPose runs at tick end.
    let neutral = InputState::released();
    let vehicle = is_passenger.then_some(Vehicle {
        jumpable: false,
        can_sprint: false,
    });
    update_sprint_state(player, &neutral, forward_pressed, false, vehicle);
    player.update_water_state(world.chunks, world.block_state_table, is_passenger);
    player.tick_eye_height();

    let (sin_y_rot, cos_y_rot) = vanilla_yaw_sin_cos(player.look_dir.y_rot_deg());
    normalize_tiny_velocity(&mut player.velocity);
    player.move_forward = 0.0;
    player.move_strafe = 0.0;
    travel(
        player, &neutral, world, tags, 0.0, 0.0, sin_y_rot, cos_y_rot,
    );

    // Player.updatePlayerPose runs after LivingEntity.tick in vanilla. With
    // death-screen input released, this becomes standing unless clearance keeps
    // the player in the crouching pose for the following tick.
    update_player_pose(player, &neutral, world, is_passenger);

    stop_flying_on_ground(player);
    player.was_forward_pressed = forward_pressed;
    player.was_shift_pressed = false;
    player.was_jump_pressed = false;
}

// Vanilla `LocalPlayer.aiStep`: a fresh jump press arms the toggle window;
// a second one inside it toggles flight.
fn update_fly_state(
    player: &mut LocalPlayer,
    input: &InputState,
    world: CollisionWorld<'_>,
    vehicle: Option<Vehicle>,
    sin_y_rot: f32,
    cos_y_rot: f32,
) -> bool {
    // Whether this press toggled flight, which keeps it from also opening
    // an elytra.
    let mut toggled = false;
    if player.may_fly {
        if player.game_mode == 3 {
            // Spectator flight is forced on.
            if !player.flying {
                player.flying = true;
                player.abilities_dirty = true;
            }
        } else if !player.was_jump_pressed && input.performing_action(input::Action::Jump) {
            if player.jump_trigger_time == 0 {
                player.jump_trigger_time = FLY_TOGGLE_WINDOW;
            } else if !player.swimming && vehicle.is_none_or(|v| v.jumpable) {
                player.flying = !player.flying;
                if player.flying && player.on_ground {
                    jump_from_ground(player, world, sin_y_rot, cos_y_rot);
                }
                player.abilities_dirty = true;
                player.jump_trigger_time = 0;
                toggled = true;
            }
        }
    }
    // Vanilla decrements after the toggle check (unlike sprint_toggle_timer).
    if player.jump_trigger_time > 0 {
        player.jump_trigger_time -= 1;
    }
    toggled
}

fn jump_from_ground(
    player: &mut LocalPlayer,
    world: CollisionWorld<'_>,
    sin_y_rot: f32,
    cos_y_rot: f32,
) {
    // `LivingEntity.getJumpPower`: jump strength times the block's factor,
    // plus Jump Boost's 0.1 a level; no jump at all at (near) zero.
    let jump_factor = block_jump_factor(player, world);
    let jump_velocity = attribute(player, AttributeKind::JumpStrength, JUMP_VELOCITY.into()) as f32
        * jump_factor
        + jump_boost_power(player);
    if jump_velocity <= 1.0e-5 {
        return;
    }
    player.velocity.y = f64::from(jump_velocity).max(player.velocity.y);

    if player.sprinting {
        player.velocity.x += f64::from(-sin_y_rot) * SPRINT_JUMP_BOOST;
        player.velocity.z += f64::from(cos_y_rot) * SPRINT_JUMP_BOOST;
    }
}

fn is_climbable_state(block_state_data: &BlockStateData, tags: &BlockTags) -> bool {
    tags.contains("minecraft:climbable", block_state_data.id())
}

fn trapdoor_usable_as_ladder(
    trapdoor_block_state_data: &BlockStateData,
    below_block_state_data: &BlockStateData,
) -> bool {
    let props = trapdoor_block_state_data.properties();
    trapdoor_block_state_data.id().ends_with("_trapdoor")
        && props.get("open") == Some("true")
        && below_block_state_data.id() == "ladder"
        && props.get("facing") == below_block_state_data.properties().get("facing")
}

fn on_climbable_state(
    player: &LocalPlayer,
    chunk_store: &ChunkStore,
    block_state_table: BlockStateTable,
    tags: &BlockTags,
) -> Option<azalea_block::BlockState> {
    if player.flying || is_spectator(player.game_mode) {
        return None;
    }

    let x = player.position.x.floor() as i32;
    let y = player.position.y.floor() as i32;
    let z = player.position.z.floor() as i32;
    let state = chunk_store.get_block_state(x, y, z);
    if player.fall_flying
        && tags.contains(
            "minecraft:can_glide_through",
            block_state_table.block_state_data(state).id(),
        )
    {
        return None;
    }
    if is_climbable_state(block_state_table.block_state_data(state), tags) {
        return Some(state);
    }

    let below = chunk_store.get_block_state(x, y - 1, z);
    trapdoor_usable_as_ladder(
        block_state_table.block_state_data(state),
        block_state_table.block_state_data(below),
    )
    .then_some(state)
}

fn apply_climbable_velocity(
    player: &mut LocalPlayer,
    block_state_data: &BlockStateData,
    suppress_slide: bool,
) {
    player.fall_distance = 0.0;
    let max = f64::from(CLIMB_MAX_FALL_SPEED);
    player.velocity.x = player.velocity.x.clamp(-max, max);
    player.velocity.z = player.velocity.z.clamp(-max, max);
    player.velocity.y = player.velocity.y.max(-max);

    if player.velocity.y < 0.0 && block_state_data.id() != "scaffolding" && suppress_slide {
        player.velocity.y = 0.0;
    }
}

fn handle_on_climbable(
    player: &mut LocalPlayer,
    world: CollisionWorld<'_>,
    tags: &BlockTags,
    suppress_slide: bool,
) {
    let Some(state) = on_climbable_state(player, world.chunks, world.block_state_table, tags)
    else {
        return;
    };
    apply_climbable_velocity(
        player,
        world.block_state_table.block_state_data(state),
        suppress_slide,
    );
}

/// `Player.onClimbable`.
pub(crate) fn on_climbable(
    player: &LocalPlayer,
    chunk_store: &ChunkStore,
    block_state_table: BlockStateTable,
    tags: &BlockTags,
) -> bool {
    on_climbable_state(player, chunk_store, block_state_table, tags).is_some()
}

#[allow(clippy::too_many_arguments)]
fn tick_land(
    player: &mut LocalPlayer,
    input: &InputState,
    world: CollisionWorld<'_>,
    tags: &BlockTags,
    forward: f32,
    strafe: f32,
    sin_y_rot: f32,
    cos_y_rot: f32,
) {
    // Vanilla `travelInAir` samples on-ground once before the move and reuses
    // it for the end-of-tick drag, so a jump launches with ground friction.
    let on_ground_at_start = player.on_ground;
    let loaded = world
        .chunks
        .get_chunk(&ChunkPos::new(
            (player.position.x.floor() as i32).div_euclid(16),
            (player.position.z.floor() as i32).div_euclid(16),
        ))
        .is_some();

    let saved_vy = player.velocity.y;
    let block_friction = if on_ground_at_start {
        let friction = world
            .block_state_table
            .block_state_data(block_below_affecting_movement(player, world))
            .movement_friction();
        let modifier = attribute(player, AttributeKind::FrictionModifier, 1.0);
        modified_friction(friction, modifier)
    } else {
        1.0
    };
    let speed = movement_speed(player);
    let accel = friction_influenced_speed(speed, player, block_friction);
    move_relative(player, forward, strafe, accel, sin_y_rot, cos_y_rot);

    handle_on_climbable(
        player,
        world,
        tags,
        input.performing_action(input::Action::Sneak),
    );

    apply_collision(player, input, world, forward, strafe, sin_y_rot, cos_y_rot);

    if (player.horizontal_collision || input.performing_action(input::Action::Jump))
        && (on_climbable(player, world.chunks, world.block_state_table, tags)
            || player.was_in_powder_snow && player.inventory.wears_leather_boots())
    {
        player.velocity.y = CLIMB_UP_VELOCITY;
    }

    // `travelInAir`: Levitation eases toward its climb rate in place of
    // gravity.
    match player.effects.amplifier(mob_effect::LEVITATION) {
        Some(amplifier) => {
            player.velocity.y += (0.05 * f64::from(amplifier + 1) - player.velocity.y) * 0.2;
        }
        None if !loaded => {
            player.velocity.y = if player.position.y > f64::from(world.chunks.min_y()) {
                -0.1
            } else {
                0.0
            };
        }
        None => player.velocity.y -= effective_gravity(player),
    }
    player.velocity.y *= f64::from(vertical_drag(player));

    let modifier = attribute(player, AttributeKind::AirDragModifier, 1.0);
    let h_friction = block_friction * modified_friction(HORIZONTAL_DRAG, modifier);
    player.velocity.x *= f64::from(h_friction);
    player.velocity.z *= f64::from(h_friction);

    overwrite_flying_vy(player, saved_vy);
}

fn water_falling_adjusted_y(
    movement_y: f64,
    base_gravity: f64,
    is_falling: bool,
    sprinting: bool,
) -> f64 {
    if base_gravity == 0.0 || sprinting {
        return movement_y;
    }
    if is_falling
        && (movement_y - 0.005).abs() >= 0.003
        && (movement_y - base_gravity / 16.0).abs() < 0.003
    {
        -0.003
    } else {
        movement_y - base_gravity / 16.0
    }
}

#[allow(clippy::too_many_arguments)]
fn tick_water(
    player: &mut LocalPlayer,
    input: &InputState,
    world: CollisionWorld<'_>,
    tags: &BlockTags,
    forward: f32,
    strafe: f32,
    sin_y_rot: f32,
    cos_y_rot: f32,
) {
    // `Player.travel`'s swim pitch steering; no upward pull at the surface
    // unless jumping.
    if player.swimming {
        let target_vy = vanilla_look_y(player.look_dir.x_rot_deg());
        let surface_y = (player.position.y + 1.0 - 0.1).floor() as i32;
        let surface_fluid = world
            .block_state_table
            .block_state_data(world.chunks.get_block_state(
                player.position.x.floor() as i32,
                surface_y,
                player.position.z.floor() as i32,
            ))
            .fluid();
        if target_vy <= 0.0
            || input.performing_action(input::Action::Jump)
            || surface_fluid.kind != FluidKind::Empty
        {
            let boost = if target_vy < -0.2 { 0.085 } else { 0.06 };
            player.velocity.y += (target_vy - player.velocity.y) * boost;
        }
    }

    let is_falling = player.velocity.y <= 0.0;
    let old_y = player.position.y;
    let saved_vy = player.velocity.y;

    // `travelInWater`: water movement efficiency (Depth Strider) eases the
    // drag and acceleration toward land's, Dolphin's Grace lifts the drag.
    let mut slow_down = if player.sprinting {
        WATER_HORIZONTAL_DRAG_SPRINT
    } else {
        WATER_HORIZONTAL_DRAG
    };
    let mut acceleration = WATER_ACCELERATION;
    let mut efficiency = attribute(player, AttributeKind::WaterMovementEfficiency, 0.0) as f32;
    if !player.on_ground {
        efficiency *= 0.5;
    }
    if efficiency > 0.0 {
        slow_down += (EFFICIENT_WATER_DRAG - slow_down) * efficiency;
        acceleration += (movement_speed(player) - acceleration) * efficiency;
    }
    if player
        .effects
        .amplifier(mob_effect::DOLPHINS_GRACE)
        .is_some()
    {
        slow_down = DOLPHINS_GRACE_WATER_DRAG;
    }
    move_relative(player, forward, strafe, acceleration, sin_y_rot, cos_y_rot);

    apply_collision(player, input, world, forward, strafe, sin_y_rot, cos_y_rot);

    if player.horizontal_collision
        && on_climbable(player, world.chunks, world.block_state_table, tags)
    {
        player.velocity.y = CLIMB_UP_VELOCITY;
    }

    player.velocity.x *= f64::from(slow_down);
    player.velocity.y *= f64::from(WATER_VERTICAL_DRAG);
    player.velocity.z *= f64::from(slow_down);

    // `LivingEntity.getFluidFallingAdjustedMovement`.
    let gravity = effective_gravity(player);
    player.velocity.y =
        water_falling_adjusted_y(player.velocity.y, gravity, is_falling, player.sprinting);

    // `LivingEntity.jumpOutOfFluid`.
    if player.horizontal_collision {
        let y_offset =
            player.velocity.y + f64::from(step_height(player)) - player.position.y + old_y;
        let ctx = collision_context(player, input.performing_action(input::Action::Sneak));
        let probe =
            player
                .bounding_box()
                .offset(dvec3(player.velocity.x, y_offset, player.velocity.z));
        if no_collision(world, &probe, &ctx) && !contains_any_liquid(world, &probe) {
            player.velocity.y = f64::from(0.3_f32);
        }
    }

    overwrite_flying_vy(player, saved_vy);
}

/// Vanilla `LivingEntity.travelInLava`: a fiftieth of a block a tick of
/// push, the move, then half the speed kept; in lava no deeper than the
/// jump threshold the fall is gentler, and gravity is a quarter of air's.
fn tick_lava(
    player: &mut LocalPlayer,
    input: &InputState,
    world: CollisionWorld<'_>,
    forward: f32,
    strafe: f32,
    sin_y_rot: f32,
    cos_y_rot: f32,
) {
    let is_falling = player.velocity.y <= 0.0;
    let old_y = player.position.y;
    let saved_vy = player.velocity.y;
    let gravity = effective_gravity(player);

    move_relative(player, forward, strafe, 0.02, sin_y_rot, cos_y_rot);
    apply_collision(player, input, world, forward, strafe, sin_y_rot, cos_y_rot);

    if player.lava_height <= player.fluid_jump_threshold() {
        player.velocity.x *= 0.5;
        player.velocity.y *= f64::from(0.8_f32);
        player.velocity.z *= 0.5;
        player.velocity.y =
            water_falling_adjusted_y(player.velocity.y, gravity, is_falling, player.sprinting);
    } else {
        *player.velocity *= 0.5;
    }
    if gravity != 0.0 {
        player.velocity.y -= gravity / 4.0;
    }

    // `LivingEntity.jumpOutOfFluid`.
    if player.horizontal_collision {
        let y_offset =
            player.velocity.y + f64::from(step_height(player)) - player.position.y + old_y;
        let ctx = collision_context(player, input.performing_action(input::Action::Sneak));
        let probe =
            player
                .bounding_box()
                .offset(dvec3(player.velocity.x, y_offset, player.velocity.z));
        if no_collision(world, &probe, &ctx) && !contains_any_liquid(world, &probe) {
            player.velocity.y = f64::from(0.3_f32);
        }
    }

    overwrite_flying_vy(player, saved_vy);
}

// Vanilla `Player.travel`: while flying the air travel step runs normally but
// its vertical result is discarded for the pre-travel vy decayed by 0.6.
fn overwrite_flying_vy(player: &mut LocalPlayer, saved_vy: f64) {
    if player.flying {
        player.velocity.y = saved_vy * FLYING_VERTICAL_FRICTION;
    }
}

/// Vanilla `LevelReader.containsAnyLiquid`: any fluid in an overlapped cell,
/// whatever its height.
fn contains_any_liquid(world: CollisionWorld<'_>, aabb: &Aabb) -> bool {
    let x0 = aabb.min.x.floor() as i32;
    let x1 = aabb.max.x.ceil() as i32;
    let y0 = aabb.min.y.floor() as i32;
    let y1 = aabb.max.y.ceil() as i32;
    let z0 = aabb.min.z.floor() as i32;
    let z1 = aabb.max.z.ceil() as i32;

    for x in x0..x1 {
        for y in y0..y1 {
            for z in z0..z1 {
                if world
                    .block_state_table
                    .block_state_data(world.chunks.get_block_state(x, y, z))
                    .fluid()
                    .kind
                    != FluidKind::Empty
                {
                    return true;
                }
            }
        }
    }
    false
}

fn apply_collision(
    player: &mut LocalPlayer,
    input: &InputState,
    world: CollisionWorld<'_>,
    forward: f32,
    strafe: f32,
    sin_y_rot: f32,
    cos_y_rot: f32,
) {
    if is_spectator(player.game_mode) {
        // `noPhysics`: straight through everything.
        let movement = *player.velocity;
        player.position += movement;
        player.horizontal_collision = false;
        player.minor_horizontal_collision = false;
        return;
    }
    let aabb = player.bounding_box();
    let shift_down = input.performing_action(input::Action::Sneak);
    let ctx = collision_context(player, shift_down);
    // `Entity.move`: a block the player is stuck in scales this move, and
    // leaves the player with no speed of its own.
    let mut movement = *player.velocity;
    if player.stuck_speed.length_squared() > 1.0e-7 {
        movement *= player.stuck_speed;
        player.stuck_speed = DVec3::ZERO;
        *player.velocity = DVec3::ZERO;
    }
    let delta = back_off_from_edge(world, player, movement, shift_down, &ctx);
    player.wanted_move = Some(delta);
    let (resolved, on_ground) = resolve_collision(
        world,
        aabb,
        delta.into(),
        f64::from(step_height(player)),
        player.on_ground,
        &ctx,
    );

    let collided = collided_axes(delta, resolved);
    let horizontal_collision = collided[0] || collided[2];

    if move_counts(delta, resolved) {
        player.position += resolved;
    }
    player.horizontal_collision = horizontal_collision;
    player.minor_horizontal_collision = horizontal_collision
        && is_minor_horizontal_collision(forward, strafe, sin_y_rot, cos_y_rot, resolved);
    settle_after_move(
        player, world, resolved, on_ground, collided, &ctx, shift_down,
    );
    let speed_factor = f64::from(block_speed_factor(player, world));
    player.velocity.x *= speed_factor;
    player.velocity.z *= speed_factor;
}

/// Whether `Entity.move` goes anywhere at all: what is left of a stopped move
/// must be more than a hair.
pub(super) fn move_counts(delta: DVec3, resolved: DVec3) -> bool {
    let moved = resolved.length_squared();
    moved > 1.0e-7 || delta.length_squared() - moved < 1.0e-7
}

/// Which axes `Entity.move`'s collision shortened `delta` on.
pub(super) fn collided_axes(delta: DVec3, resolved: DVec3) -> [bool; 3] {
    // Vanilla horizontal collision flags use Mth.equal(double, double), whose
    // epsilon is the widened float constant 1.0E-5f. Vertical collision is an
    // exact double comparison.
    [
        !mth_equal(delta.x, resolved.x),
        delta.y != resolved.y,
        !mth_equal(delta.z, resolved.z),
    ]
}

/// Vanilla `Block.updateEntityMovementAfterFallOn`: the vertical speed left
/// after a vertical collision over the block `id`. Most blocks stop it; a
/// slime block throws a falling player back up as fast as it came, and a
/// bed two thirds as fast, unless the player sneaks (`isSuppressingBounce`).
/// A rising player keeps its speed over either, vanilla's own quirk.
pub(super) fn speed_after_fall_on(id: &str, velocity_y: f64, sneaking: bool) -> f64 {
    let bounce = match id {
        "slime_block" => 1.0,
        id if id.ends_with("_bed") => f64::from(0.66_f32),
        _ => return 0.0,
    };
    if sneaking {
        0.0
    } else if velocity_y < 0.0 {
        -velocity_y * bounce
    } else {
        velocity_y
    }
}

/// Vanilla `LivingEntity.computeModifiedFriction`: how much speed a drag
/// leaves under its attribute (`modifier`).
pub(super) fn modified_friction(friction: f32, modifier: f64) -> f32 {
    (1.0 - (1.0 - friction) * modifier as f32).clamp(0.0, 1.0)
}

/// Vanilla `Entity.restituteMovementAfterCollisions` (26.2 and later): the
/// speed left on the axes a move was stopped on: `bounciness` of it thrown
/// back sideways, `lift` of it up or down. A bounce up starts from where in
/// the tick the player landed, with that much of the tick's `gravity` and
/// `air_drag`.
pub(super) fn restitute(
    velocity: DVec3,
    resolved_y: f64,
    [x, y, z]: [bool; 3],
    bounciness: f64,
    lift: f64,
    gravity: f64,
    air_drag: f64,
) -> DVec3 {
    let mut left = velocity;
    if x {
        left.x = -velocity.x * bounciness;
    }
    if z {
        left.z = -velocity.z * bounciness;
    }
    if y {
        left.y = if lift > 0.0 {
            let before = resolved_y / velocity.y;
            (before * gravity - velocity.y) * (1.0 + before * (air_drag - 1.0)) * lift
        } else {
            0.0
        };
    }
    left
}

/// The rest of vanilla `Entity.move` once the move is applied: ground and
/// supporting block, fluid contact, fall distance, and stopping (or
/// bouncing) on the collided axes. `sneaking` holds a bounce down.
fn settle_after_move(
    player: &mut LocalPlayer,
    world: CollisionWorld<'_>,
    resolved: DVec3,
    on_ground: bool,
    collided: [bool; 3],
    ctx: &CollisionContext,
    sneaking: bool,
) {
    player.on_ground = on_ground;
    update_supporting_block(player, world, on_ground, resolved, ctx);

    // `LivingEntity.checkFallDamage` refreshes a dry player's fluid contact
    // (adding any current) before collided axes are zeroed; the fall distance
    // narrows the movement Y to float.
    if !player.in_water {
        player.refresh_water_interaction(world.chunks, world.block_state_table, true);
    }
    if !player.in_water && resolved.y < 0.0 {
        player.fall_distance -= f64::from(resolved.y as f32);
    }
    if on_ground {
        player.fall_distance = 0.0;
    }

    let [x, y, z] = collided;
    let protocol = crate::version::session_protocol();
    if protocol >= 776 {
        if !(x || y || z) {
            return;
        }
        let under = world
            .block_state_table
            .block_state_data(block_on_pos_legacy(player, world));
        let gravity = effective_gravity(player);
        // A fall slower than a tick's gravity (26.3: or as slow) ends.
        let too_slow = if protocol >= 777 {
            -player.velocity.y <= gravity
        } else {
            -player.velocity.y < gravity
        };
        // `BlockTags.SUPPRESSES_BOUNCE` is honey alone.
        let bounces = !too_slow && !sneaking && under.id() != "honey_block";
        let bounciness = if sneaking {
            0.0
        } else {
            attribute(player, AttributeKind::Bounciness, 0.0)
        };
        let lift = match (on_ground, bounces) {
            (true, true) => bounciness.max(f64::from(under.bounce_restitution())),
            (true, false) => 0.0,
            (false, _) => bounciness,
        };
        *player.velocity = restitute(
            *player.velocity,
            resolved.y,
            collided,
            bounciness,
            lift,
            gravity,
            f64::from(vertical_drag(player)),
        );
        return;
    }
    if x {
        player.velocity.x = 0.0;
    }
    if z {
        player.velocity.z = 0.0;
    }
    if y {
        let under = world
            .block_state_table
            .block_state_data(block_on_pos_legacy(player, world))
            .id();
        player.velocity.y = speed_after_fall_on(under, player.velocity.y, sneaking);
    }
}

/// `LivingEntity.getAirDrag`.
fn vertical_drag(player: &LocalPlayer) -> f32 {
    let modifier = attribute(player, AttributeKind::AirDragModifier, 1.0);
    modified_friction(VERTICAL_DRAG, modifier)
}

/// Vanilla `Player.makeStuckInBlock`: the block scales the next move, and
/// the fall so far is forgotten. A flying player is never stuck.
fn make_stuck(player: &mut LocalPlayer, multiplier: DVec3) {
    if !player.flying {
        player.fall_distance = 0.0;
        player.stuck_speed = multiplier;
    }
}

/// Vanilla `Entity.handleOnAboveBubbleColumn` and
/// `handleOnInsideBubbleColumn`: a column's push on the vertical speed, up
/// or (`drag_down`) down, stronger at its open top than inside it.
pub(super) fn bubble_column_speed(velocity_y: f64, drag_down: bool, open_above: bool) -> f64 {
    match (open_above, drag_down) {
        (true, true) => (velocity_y - 0.03).max(-0.9),
        (true, false) => (velocity_y + 0.1).min(1.8),
        (false, true) => (velocity_y - 0.03).max(-0.3),
        (false, false) => (velocity_y + 0.06).min(0.7),
    }
}

/// Vanilla `HoneyBlock.isSlidingDown` and `doSlideMovement`: a player
/// falling against the side of a honey block (at `block`) slides down it at
/// a twentieth of a block a tick. Returns the new velocity, if it slides.
fn honey_slide(player: &LocalPlayer, block: BlockPos) -> Option<DVec3> {
    // The speed before this tick's gravity and drag, and back again.
    let drag = f64::from(0.98_f32);
    let old_y = player.velocity.y / drag + 0.08;
    let new_y = (-0.05 - 0.08) * drag;
    if player.on_ground
        || player.position.y > f64::from(block.y) + 0.9375 - 1.0e-7
        || old_y >= -0.08
    {
        return None;
    }
    let reach = 0.4375 + player.half_width();
    let dx = (f64::from(block.x) + 0.5 - player.position.x).abs();
    let dz = (f64::from(block.z) + 0.5 - player.position.z).abs();
    if dx + 1.0e-7 <= reach && dz + 1.0e-7 <= reach {
        return None;
    }
    Some(if old_y < -0.13 {
        let slow = -0.05 / old_y;
        dvec3(player.velocity.x * slow, new_y, player.velocity.z * slow)
    } else {
        dvec3(player.velocity.x, new_y, player.velocity.z)
    })
}

/// Vanilla `Entity.applyEffectsFromBlocks`, for the blocks that act on how
/// the player moves: slime slows whoever walks on it (`stepOn`); cobwebs,
/// sweet berry bushes and powder snow hold the player back; bubble columns
/// push it up or pull it down; honey lets it slide down its side. Each
/// block the player's box crossed on the way from where the tick began
/// counts once (`checkInsideBlocks`), so a fast fall doesn't skip a cobweb.
fn apply_effects_from_blocks(
    player: &mut LocalPlayer,
    input: &InputState,
    world: CollisionWorld<'_>,
) {
    let table = world.block_state_table;
    if player.on_ground {
        let under = table
            .block_state_data(block_on_pos_legacy(player, world))
            .id();
        let speed_y = player.velocity.y.abs();
        if under == "slime_block" && speed_y < 0.1 && !input.performing_action(input::Action::Sneak)
        {
            let slow = 0.4 + speed_y * 0.2;
            player.velocity.x *= slow;
            player.velocity.z *= slow;
        }
    }

    let feet = table
        .block_state_data(block_state_at_player_position(player, world.chunks))
        .id();
    let cells = cells_crossed(
        &player.bounding_box(),
        DVec3::from(player.prev_position) - DVec3::from(player.position),
        player.wanted_move.take(),
    );
    for ([x, y, z], reached) in cells {
        let data = table.block_state_data(world.chunks.get_block_state(x, y, z));
        match data.id() {
            "cobweb" => {
                let weaving = player.effects.amplifier(mob_effect::WEAVING).is_some();
                make_stuck(
                    player,
                    if weaving {
                        dvec3(0.5, 0.25, 0.5)
                    } else {
                        dvec3(0.25, f64::from(0.05_f32), 0.25)
                    },
                );
            }
            "sweet_berry_bush" => {
                make_stuck(player, dvec3(f64::from(0.8_f32), 0.75, f64::from(0.8_f32)))
            }
            "powder_snow" => {
                player.in_powder_snow = true;
                // `getInBlockState`: only with the feet in it.
                if feet == "powder_snow" {
                    make_stuck(player, dvec3(f64::from(0.9_f32), 1.5, f64::from(0.9_f32)));
                }
            }
            // `Player.onAboveBubbleColumn`: not while flying.
            "bubble_column" if reached && !player.flying => {
                let above = table.block_state_data(world.chunks.get_block_state(x, y + 1, z));
                let open_above = (!above.has_collision()
                    || above.collision_boxes().is_some_and(<[_]>::is_empty))
                    && above.fluid().amount == 0;
                let drag_down = data.properties().get("drag") == Some("true");
                player.velocity.y = bubble_column_speed(player.velocity.y, drag_down, open_above);
                if !open_above {
                    player.fall_distance = 0.0;
                }
            }
            "honey_block" => {
                if let Some(slid) = honey_slide(player, BlockPos { x, y, z }) {
                    *player.velocity = slid;
                    player.fall_distance = 0.0;
                }
            }
            _ => {}
        }
    }
}

fn update_sprint_state(
    player: &mut LocalPlayer,
    input: &InputState,
    forward_pressed: bool,
    slow_due_to_using_item: bool,
    vehicle: Option<Vehicle>,
) {
    // Vanilla `LocalPlayer.aiStep`: `was_*` is the input before this tick's
    // `KeyboardInput.tick`.
    if player.sprint_toggle_timer > 0 {
        player.sprint_toggle_timer -= 1;
    }
    let current_shift = input.performing_action(input::Action::Sneak);
    let current_backward = input.action_held(input::Action::Backward)
        || input
            .analog_movement_axes()
            .map(|vec| vec.y < -input::STICK_MOVEMENT_THRESHOLD)
            .unwrap_or(false);
    if player.was_shift_pressed || slow_due_to_using_item && vehicle.is_none() || current_backward {
        player.sprint_toggle_timer = 0;
    }

    let in_shallow_water = player.in_water && !player.under_water;
    // `LocalPlayer.isSprintingPossible`.
    let able = !player.effects.has("blindness")
        && vehicle.map_or(
            player.food > SPRINT_HUNGER_THRESHOLD || player.may_fly,
            |v| v.can_sprint,
        );
    let sprinting_possible =
        |allowed_in_shallow_water: bool| able && (allowed_in_shallow_water || !in_shallow_water);
    let can_start_sprinting = !player.sprinting
        && forward_pressed
        && sprinting_possible(player.flying)
        && !slow_due_to_using_item
        && (!is_moving_slowly(player) || player.under_water);

    if can_start_sprinting {
        if !player.was_forward_pressed {
            if player.sprint_toggle_timer > 0 {
                player.set_sprinting(true);
            } else {
                player.sprint_toggle_timer = DEFAULT_SPRINT_WINDOW;
            }
        }
        if input.performing_action(input::Action::Sprint) {
            player.set_sprinting(true);
        }
    }

    if player.sprinting {
        if player.swimming {
            // `LocalPlayer.shouldStopSwimSprinting`.
            if !sprinting_possible(true)
                || !player.in_water
                || (!forward_pressed && !player.on_ground && !current_shift)
            {
                player.set_sprinting(false);
            }
        } else {
            let hard_run_collision =
                player.horizontal_collision && !player.minor_horizontal_collision;
            // `LocalPlayer.shouldStopRunSprinting`.
            if !sprinting_possible(player.flying) || !forward_pressed || hard_run_collision {
                player.set_sprinting(false);
            }
        }
    }
}

/// `LocalPlayer.aiStep`'s private `crouching` field, from last tick's Shift;
/// distinct from the physical pose.
fn update_movement_crouching_state(
    player: &mut LocalPlayer,
    world: CollisionWorld<'_>,
    is_passenger: bool,
) {
    let descending = player.was_shift_pressed;
    let crouch_fits = can_fit_with_height(world, player, CROUCH_HEIGHT, descending);
    let stand_fits = can_fit_with_height(world, player, STANDING_HEIGHT, descending);
    let shift_or_forced_crouch =
        player.was_shift_pressed || (player.sleeping_pos.is_none() && !stand_fits);

    player.movement_crouching = !player.flying
        && !player.swimming
        && !is_passenger
        && crouch_fits
        && shift_or_forced_crouch;
}

// Vanilla `Player.updatePlayerPose`: an unfitting desired pose falls back to
// crouching, then swimming; spectators and passengers take it directly.
// Sleeping isn't simulated.
fn update_player_pose(
    player: &mut LocalPlayer,
    input: &InputState,
    world: CollisionWorld<'_>,
    is_passenger: bool,
) {
    player.refresh_scale();
    let descending = input.performing_action(input::Action::Sneak);
    if !can_fit_with_height(world, player, crate::player::SWIMMING_HEIGHT, descending) {
        return;
    }

    let wants_crouch = !player.flying && descending;
    let desired_height = if wants_crouch {
        CROUCH_HEIGHT
    } else {
        STANDING_HEIGHT
    };
    // `Player.getDesiredPose`.
    player.flat_pose = !player.swimming && (player.fall_flying || player.spinning);
    let (swimming_pose, crouching) = if player.swimming {
        (true, false)
    } else if player.flat_pose {
        (false, false)
    } else if is_passenger
        || player.game_mode == 3
        || can_fit_with_height(world, player, desired_height, descending)
    {
        (false, wants_crouch)
    } else if can_fit_with_height(world, player, CROUCH_HEIGHT, descending) {
        (false, true)
    } else {
        (true, false)
    };
    player.swimming_pose = swimming_pose;
    player.crouching = crouching;
}

fn can_fit_with_height(
    world: CollisionWorld<'_>,
    player: &LocalPlayer,
    height: f64,
    descending: bool,
) -> bool {
    no_collision(
        world,
        &Aabb::from_center(
            player.position.into(),
            player.half_width(),
            player.scaled(height) / 2.0,
        )
        .deflate(1.0e-7),
        &collision_context(player, descending),
    )
}

// While holding shift on the ground, clamp the horizontal move so the player
// can't fall further than the step height.
fn back_off_from_edge(
    world: CollisionWorld<'_>,
    player: &LocalPlayer,
    delta: DVec3,
    shift_down: bool,
    ctx: &CollisionContext,
) -> DVec3 {
    if !shift_down || player.flying || delta.y > 0.0 {
        return delta;
    }
    let bb = &player.bounding_box();
    let can_fall = |dx, dz, min_height| can_fall_at_least(world, bb, dx, dz, min_height, ctx);
    // `Player.isAboveGround`.
    let max_down_step = f64::from(step_height(player));
    let above_ground = player.on_ground
        || (player.fall_distance < max_down_step
            && !can_fall(0.0, 0.0, max_down_step - player.fall_distance));
    if !above_ground {
        return delta;
    }

    let mut dx = delta.x;
    let mut dz = delta.z;
    let step_x = dx.signum() * 0.05;
    let step_z = dz.signum() * 0.05;

    while dx != 0.0 && can_fall(dx, 0.0, max_down_step) {
        if dx.abs() <= 0.05 {
            dx = 0.0;
            break;
        }
        dx -= step_x;
    }
    while dz != 0.0 && can_fall(0.0, dz, max_down_step) {
        if dz.abs() <= 0.05 {
            dz = 0.0;
            break;
        }
        dz -= step_z;
    }
    while dx != 0.0 && dz != 0.0 && can_fall(dx, dz, max_down_step) {
        dx = if dx.abs() <= 0.05 { 0.0 } else { dx - step_x };
        if dz.abs() <= 0.05 {
            dz = 0.0;
            continue;
        }
        dz -= step_z;
    }

    dvec3(dx, delta.y, dz)
}

fn can_fall_at_least(
    world: CollisionWorld<'_>,
    bb: &Aabb,
    dx: f64,
    dz: f64,
    min_height: f64,
    ctx: &CollisionContext,
) -> bool {
    no_collision(
        world,
        &Aabb::new(
            dvec3(
                bb.min.x + 1.0e-7 + dx,
                bb.min.y - min_height - 1.0e-7,
                bb.min.z + 1.0e-7 + dz,
            ),
            dvec3(bb.max.x - 1.0e-7 + dx, bb.min.y, bb.max.z - 1.0e-7 + dz),
        ),
        ctx,
    )
}

/// `Player.getSpeed`: the movement-speed attribute (Speed, Slowness, the
/// server's own modifiers and the sprint's).
pub(crate) fn movement_speed(player: &LocalPlayer) -> f32 {
    attribute(
        player,
        AttributeKind::MovementSpeed,
        MOVEMENT_SPEED_ATTRIBUTE,
    ) as f32
}

/// The player's value of `kind`, or its default without one.
fn attribute(player: &LocalPlayer, kind: AttributeKind, default: f64) -> f64 {
    player.attributes.value(kind).unwrap_or(default)
}

/// `LivingEntity.getEffectiveGravity`: the gravity attribute, at most 0.01
/// while falling under Slow Falling.
fn effective_gravity(player: &LocalPlayer) -> f64 {
    let gravity = attribute(player, AttributeKind::Gravity, GRAVITY);
    if player.velocity.y <= 0.0 && player.effects.amplifier(mob_effect::SLOW_FALLING).is_some() {
        gravity.min(0.01)
    } else {
        gravity
    }
}

/// `LivingEntity.getJumpBoostPower`.
fn jump_boost_power(player: &LocalPlayer) -> f32 {
    player
        .effects
        .amplifier(mob_effect::JUMP_BOOST)
        .map_or(0.0, |amplifier| 0.1 * (amplifier as f32 + 1.0))
}

/// `LivingEntity.maxUpStep`, the step-height attribute as a float.
fn step_height(player: &LocalPlayer) -> f32 {
    attribute(player, AttributeKind::StepHeight, STEP_HEIGHT.into()) as f32
}

/// Vanilla `Entity.moveRelative`.
fn move_relative(
    player: &mut LocalPlayer,
    forward: f32,
    strafe: f32,
    speed: f32,
    sin_y_rot: f32,
    cos_y_rot: f32,
) {
    let (x, z) = movement_delta(forward, strafe, speed, sin_y_rot, cos_y_rot);
    player.velocity.x += x;
    player.velocity.z += z;
}

fn movement_delta(
    forward: f32,
    strafe: f32,
    speed: f32,
    sin_y_rot: f32,
    cos_y_rot: f32,
) -> (f64, f64) {
    // Vanilla constructs Vec3 from the float xxa/zza fields, then performs the
    // normalization and speed scaling in double precision.
    let mut x = f64::from(strafe);
    let mut z = f64::from(forward);
    let length_sq = x * x + z * z;
    if length_sq < 1.0e-7 {
        return (0.0, 0.0);
    }
    if length_sq > 1.0 {
        // `Vec3.normalize` divides; a reciprocal multiply lands an ULP off.
        let length = length_sq.sqrt();
        x /= length;
        z /= length;
    }
    let speed = f64::from(speed);
    x *= speed;
    z *= speed;

    let sin = f64::from(sin_y_rot);
    let cos = f64::from(cos_y_rot);
    (x * cos - z * sin, z * cos + x * sin)
}

fn world_input_direction(forward: f32, strafe: f32, sin_y_rot: f32, cos_y_rot: f32) -> (f64, f64) {
    let forward = f64::from(forward);
    let strafe = f64::from(strafe);
    let sin = f64::from(sin_y_rot);
    let cos = f64::from(cos_y_rot);
    (strafe * cos - forward * sin, forward * cos + strafe * sin)
}

/// `CollisionContext.of(player)`.
fn collision_context(player: &LocalPlayer, descending: bool) -> CollisionContext {
    CollisionContext::entity(
        player.position.y,
        descending,
        player.inventory.wears_leather_boots(),
    )
    .with_fall_distance(player.fall_distance)
}

fn block_state_at_player_position(
    player: &LocalPlayer,
    chunk_store: &ChunkStore,
) -> azalea_block::BlockState {
    chunk_store.get_block_state(
        player.position.x.floor() as i32,
        player.position.y.floor() as i32,
        player.position.z.floor() as i32,
    )
}

/// The block cells a box crossed in reaching where it is (`aabb`) from
/// `back` away, each once, in the order met, and whether the leg of the way
/// that met it also ended in it or was a block long (`entityInside`'s
/// precise flag): vanilla `Entity.checkInsideBlocks`. A move that set out to
/// go `wanted` counts as one leg up or down and then one along each side.
pub(super) fn cells_crossed(
    aabb: &Aabb,
    back: DVec3,
    wanted: Option<DVec3>,
) -> Vec<([i32; 3], bool)> {
    let mut cells = Vec::new();
    match wanted {
        Some(wanted) if back != DVec3::ZERO => {
            let mut from = back;
            for axis in axis_step_order(wanted) {
                if from[axis] != 0.0 {
                    let mut to = from;
                    to[axis] = 0.0;
                    cross_cells(aabb, from, to, &mut cells);
                    from = to;
                }
            }
        }
        _ => cross_cells(aabb, back, DVec3::ZERO, &mut cells),
    }
    cells
}

/// Vanilla `Direction.axisStepOrder`.
fn axis_step_order(way: DVec3) -> [usize; 3] {
    if way.x.abs() < way.z.abs() {
        [1, 2, 0]
    } else {
        [1, 0, 2]
    }
}

/// One straight leg of [`cells_crossed`], `from`..`to` as offsets of `aabb`:
/// vanilla `BlockGetter.forEachBlockIntersectedBetween`, with the box a
/// hundred-thousandth smaller all round. The way is walked a quarter of a
/// block at a time; a jump too long to be a move (a teleport) counts only
/// where it ends.
fn cross_cells(aabb: &Aabb, from: DVec3, to: DVec3, cells: &mut Vec<([i32; 3], bool)>) {
    let inset = DVec3::splat(f64::from(1.0e-5_f32));
    let cells_at = |offset: DVec3| {
        (
            (aabb.min + offset + inset).floor().as_ivec3(),
            (aabb.max + offset - inset).floor().as_ivec3(),
        )
    };
    let way = to - from;
    let length = way.length();
    let still = length < f64::from(1.0e-5_f32);
    let steps = if still || length > 16.0 {
        0
    } else {
        (length / 0.25).ceil() as usize
    };
    let far = length > f64::from(0.999_99_f32);
    let (end_min, end_max) = cells_at(to);
    // Outermost loop first; `BlockPos.betweenClosed` goes by x fastest.
    let order = if still {
        [2, 1, 0]
    } else {
        axis_step_order(way)
    };
    for step in 0..=steps {
        let offset = if step == steps {
            to
        } else {
            from + way * (step as f64 / steps as f64)
        };
        let (min, max) = cells_at(offset);
        let span = |axis: usize| {
            let count = max[axis] - min[axis];
            let backwards = way[axis] < 0.0;
            (0..=count).map(move |i| {
                if backwards {
                    max[axis] - i
                } else {
                    min[axis] + i
                }
            })
        };
        for a in span(order[0]) {
            for b in span(order[1]) {
                for c in span(order[2]) {
                    let mut cell = [0; 3];
                    cell[order[0]] = a;
                    cell[order[1]] = b;
                    cell[order[2]] = c;
                    if cells.iter().any(|(met, _)| *met == cell) {
                        continue;
                    }
                    let ends_in = (0..3).all(|i| (end_min[i]..=end_max[i]).contains(&cell[i]));
                    cells.push((cell, far || ends_in));
                }
            }
        }
    }
}

/// Vanilla `Entity.getOnPosLegacy`: the block a fifth of a block under the
/// feet, or the fence, wall or gate the player stands on itself.
fn block_on_pos_legacy(
    player: &LocalPlayer,
    world: CollisionWorld<'_>,
) -> azalea_block::BlockState {
    let chunk_store = world.chunks;
    let y = (player.position.y - f64::from(0.2_f32)).floor() as i32;
    if let Some(support) = player.main_supporting_block_pos {
        let support_state = chunk_store.get_block_state(support.x, support.y, support.z);
        let support_id = world.block_state_table.block_state_data(support_state).id();
        if support_id.ends_with("_fence")
            || support_id.ends_with("_wall")
            || support_id.ends_with("_fence_gate")
        {
            return support_state;
        }
        return chunk_store.get_block_state(support.x, y, support.z);
    }
    chunk_store.get_block_state(
        player.position.x.floor() as i32,
        y,
        player.position.z.floor() as i32,
    )
}

fn block_below_affecting_movement(
    player: &LocalPlayer,
    world: CollisionWorld<'_>,
) -> azalea_block::BlockState {
    let chunk_store = world.chunks;
    let offset = f64::from(0.500_001_f32);
    let y = (player.position.y - offset).floor() as i32;

    if let Some(support) = player.main_supporting_block_pos {
        let support_state = chunk_store.get_block_state(support.x, support.y, support.z);
        let support_id = world.block_state_table.block_state_data(support_state).id();
        // `Entity.getOnPos`: walls and fence gates keep the support's own Y.
        if support_id.ends_with("_wall") || support_id.ends_with("_fence_gate") {
            return support_state;
        }
        return chunk_store.get_block_state(support.x, y, support.z);
    }

    chunk_store.get_block_state(
        player.position.x.floor() as i32,
        y,
        player.position.z.floor() as i32,
    )
}

fn update_supporting_block(
    player: &mut LocalPlayer,
    world: CollisionWorld<'_>,
    on_ground: bool,
    movement: DVec3,
    ctx: &CollisionContext,
) {
    if !on_ground {
        player.on_ground_no_blocks = false;
        player.main_supporting_block_pos = None;
        return;
    }

    let bounding_box = player.bounding_box();
    let test_area = Aabb::new(
        dvec3(
            bounding_box.min.x,
            bounding_box.min.y - 1.0e-6,
            bounding_box.min.z,
        ),
        dvec3(bounding_box.max.x, bounding_box.min.y, bounding_box.max.z),
    );
    let entity_position: DVec3 = player.position.into();
    let mut support = find_supporting_block(world, &test_area, entity_position, ctx);

    if support.is_some() || player.on_ground_no_blocks {
        player.main_supporting_block_pos = support;
    } else {
        let previous_test_area = test_area.offset(dvec3(-movement.x, 0.0, -movement.z));
        support = find_supporting_block(world, &previous_test_area, entity_position, ctx);
        player.main_supporting_block_pos = support;
    }
    player.on_ground_no_blocks = support.is_none();
}

fn block_jump_factor(player: &LocalPlayer, world: CollisionWorld<'_>) -> f32 {
    let here_factor = world
        .block_state_table
        .block_state_data(block_state_at_player_position(player, world.chunks))
        .movement_jump_factor();
    if f64::from(here_factor) == 1.0 {
        world
            .block_state_table
            .block_state_data(block_below_affecting_movement(player, world))
            .movement_jump_factor()
    } else {
        here_factor
    }
}

/// `Player.getBlockSpeedFactor`.
fn block_speed_factor(player: &LocalPlayer, world: CollisionWorld<'_>) -> f32 {
    if player.flying || player.fall_flying {
        return 1.0;
    }
    let block_state_data = world
        .block_state_table
        .block_state_data(block_state_at_player_position(player, world.chunks));
    let here_factor = block_state_data.movement_speed_factor();
    let factor = if matches!(block_state_data.id(), "water" | "bubble_column")
        || f64::from(here_factor) != 1.0
    {
        here_factor
    } else {
        world
            .block_state_table
            .block_state_data(block_below_affecting_movement(player, world))
            .movement_speed_factor()
    };
    // `LivingEntity.getBlockSpeedFactor`: movement efficiency (Soul Speed)
    // eases slow blocks back toward full speed.
    let efficiency = attribute(player, AttributeKind::MovementEfficiency, 0.0) as f32;
    factor + (1.0 - factor) * efficiency
}

fn friction_influenced_speed(speed: f32, player: &LocalPlayer, block_friction: f32) -> f32 {
    if player.on_ground {
        // Vanilla deliberately compares the widened float friction against the
        // double literal 0.6. Normal-block 0.6f therefore enters this branch.
        if f64::from(block_friction) > 0.6 {
            speed * (GROUND_ACCEL_FACTOR / (block_friction * block_friction * block_friction))
        } else {
            speed
        }
    } else if player.flying {
        // Vanilla Player.getFlyingSpeed.
        if player.sprinting {
            player.fly_speed * 2.0_f32
        } else {
            player.fly_speed
        }
    } else if player.sprinting {
        SPRINT_AIR_ACCELERATION
    } else {
        AIR_ACCELERATION
    }
}

fn is_minor_horizontal_collision(
    forward: f32,
    strafe: f32,
    sin_y_rot: f32,
    cos_y_rot: f32,
    resolved: DVec3,
) -> bool {
    let (intent_x, intent_z) = world_input_direction(forward, strafe, sin_y_rot, cos_y_rot);
    let intent_len_sq = intent_x * intent_x + intent_z * intent_z;
    let resolved_len_sq = resolved.x * resolved.x + resolved.z * resolved.z;
    if intent_len_sq < f64::from(1.0e-5_f32) || resolved_len_sq < f64::from(1.0e-5_f32) {
        return false;
    }
    let dot = intent_x * resolved.x + intent_z * resolved.z;
    let angle = (dot / (intent_len_sq * resolved_len_sq).sqrt()).acos();
    angle < MINOR_COLLISION_ANGLE
}

fn is_moving_slowly(player: &LocalPlayer) -> bool {
    // `LocalPlayer.isMovingSlowly`: the private crouching flag, or visually
    // crawling (swimming pose without the swimming flag).
    player.movement_crouching || (player.swimming_pose && !player.in_water)
}

/// `ClientInput.moveVector` as `(left, forward)`. Pomme's analog stick is
/// already clamped to unit length; keys normalize like `KeyboardInput.tick`.
fn move_vector(input: &InputState) -> (f32, f32) {
    if let Some(analog) = input.analog_movement_axes() {
        (analog.x, analog.y)
    } else {
        let mut forward = 0.0_f32;
        let mut strafe = 0.0_f32;
        if input.action_held(input::Action::Forward) {
            forward += 1.0;
        }
        if input.action_held(input::Action::Backward) {
            forward -= 1.0;
        }
        if input.action_held(input::Action::StrafeLeft) {
            strafe += 1.0;
        }
        if input.action_held(input::Action::StrafeRight) {
            strafe -= 1.0;
        }
        normalize_vec2(strafe, forward)
    }
}

/// `ClientInput.hasForwardImpulse`.
fn has_forward_impulse(input: &InputState) -> bool {
    move_vector(input).1 > 1.0e-5
}

/// `strafe` follows vanilla xxa: positive is left.
/// `sneaking_speed` scales the input while moving slowly.
fn movement_input(
    input: &InputState,
    sneaking_speed: Option<f32>,
    use_speed_multiplier: f32,
) -> (f32, f32) {
    let (mut strafe, mut forward) = move_vector(input);
    if strafe == 0.0 && forward == 0.0 {
        return (forward, strafe);
    }

    strafe *= INPUT_DAMPING;
    forward *= INPUT_DAMPING;
    strafe *= use_speed_multiplier;
    forward *= use_speed_multiplier;

    if let Some(sneaking_speed) = sneaking_speed {
        strafe *= sneaking_speed;
        forward *= sneaking_speed;
    }

    let (strafe, forward) = square_movement(strafe, forward);
    (forward, strafe)
}

fn normalize_vec2(x: f32, y: f32) -> (f32, f32) {
    let length = mth_sqrt(x * x + y * y);
    if length < 1.0e-4_f32 {
        return (0.0, 0.0);
    }
    (x / length, y / length)
}

fn square_movement(x: f32, y: f32) -> (f32, f32) {
    let length = mth_sqrt(x * x + y * y);
    if length <= 0.0 {
        return (x, y);
    }
    let inv_len = 1.0_f32 / length;
    let dir_x = x * inv_len;
    let dir_y = y * inv_len;
    let abs_x = dir_x.abs();
    let abs_y = dir_y.abs();
    let tan = if abs_y > abs_x {
        abs_x / abs_y
    } else {
        abs_y / abs_x
    };
    let distance_to_square = mth_sqrt(1.0_f32 + tan * tan);
    let modified_length = (length * distance_to_square).min(1.0_f32);
    (dir_x * modified_length, dir_y * modified_length)
}

fn normalize_tiny_velocity(velocity: &mut Velocity) {
    if velocity.x * velocity.x + velocity.z * velocity.z < 9.0e-6 {
        velocity.x = 0.0;
        velocity.z = 0.0;
    }
    if velocity.y.abs() < 0.003 {
        velocity.y = 0.0;
    }
}

fn mth_equal(a: f64, b: f64) -> bool {
    (b - a).abs() < MTH_EQUAL_EPSILON
}

fn mth_sqrt(value: f32) -> f32 {
    f64::from(value).sqrt() as f32
}

pub(crate) fn mth_sin(angle: f32) -> f32 {
    let index = ((f64::from(angle) * SIN_SCALE) as i64 & 0xFFFF) as usize;
    SIN[index]
}

pub(crate) fn mth_cos(angle: f32) -> f32 {
    let index = ((f64::from(angle) * SIN_SCALE + 16_384.0) as i64 & 0xFFFF) as usize;
    SIN[index]
}

pub(super) fn vanilla_yaw_sin_cos(yaw_degrees: f32) -> (f32, f32) {
    let angle = yaw_degrees * DEG_TO_RAD;
    (mth_sin(angle), mth_cos(angle))
}

fn vanilla_look_y(pitch_degrees: f32) -> f64 {
    let angle = pitch_degrees * DEG_TO_RAD;
    -f64::from(mth_sin(angle))
}

/// What a moving piston pushes: the player, a mob or a vehicle.
pub trait Pushed {
    fn aabb(&self) -> Aabb;
    fn velocity(&mut self) -> &mut DVec3;
    /// `getEntities`' `NO_SPECTATORS`.
    fn is_spectator(&self) -> bool {
        false
    }
    /// `Entity.canSimulateMovement`: whether it isn't the server that moves it.
    fn moves_itself(&self) -> bool {
        true
    }
    /// `matchesStickyCritera`: whether it stands on the block at `pos`, or
    /// with its middle over `top`.
    fn stands_on(&self, pos: BlockPos, top: &Aabb) -> bool;
    /// Vanilla `Entity.move` with `MoverType.PISTON`: no edge back-off and no
    /// stuck-speed slowdown, but the usual collision.
    fn push(&mut self, place: Place<'_>, delta: DVec3, tick: u64);
}

impl Pushed for LocalPlayer {
    fn aabb(&self) -> Aabb {
        self.bounding_box()
    }

    fn velocity(&mut self) -> &mut DVec3 {
        &mut self.velocity
    }

    fn is_spectator(&self) -> bool {
        is_spectator(self.game_mode)
    }

    fn stands_on(&self, pos: BlockPos, top: &Aabb) -> bool {
        let support = self.main_supporting_block_pos;
        self.on_ground && (support == Some(pos) || is_over(*self.position, top))
    }

    // TODO: `addMovementThisTick` for `applyEffectsFromBlocks`, which the
    // player's own move doesn't do yet either.
    fn push(&mut self, place: Place<'_>, delta: DVec3, tick: u64) {
        let (moved, at) = (&mut self.piston_deltas, &mut self.piston_deltas_tick);
        let delta = limit_piston_movement(moved, at, delta, tick);
        if delta != DVec3::ZERO {
            move_by_itself(self, place.world, self.was_shift_pressed, delta);
        }
    }
}

/// Whether `position` is over or under `area`.
pub(super) fn is_over(position: DVec3, area: &Aabb) -> bool {
    position.x >= area.min.x
        && position.x <= area.max.x
        && position.z >= area.min.z
        && position.z <= area.max.z
}

/// Vanilla `Entity.limitPistonMovement`: a piston moves an entity along one
/// axis, at most 0.51 per axis per game tick however many pistons push it.
/// `moved` is how far they did in the tick `moved_at`.
pub(super) fn limit_piston_movement(
    moved: &mut [f64; 3],
    moved_at: &mut u64,
    delta: DVec3,
    tick: u64,
) -> DVec3 {
    if delta.length_squared() <= 1.0e-7 {
        return delta;
    }
    // Not the game time, which pomme advances outside the tick loop.
    if tick != *moved_at {
        *moved = [0.0; 3];
        *moved_at = tick;
    }
    let Some(axis) = (0..3).find(|&axis| delta[axis] != 0.0) else {
        return DVec3::ZERO;
    };
    let total = (delta[axis] + moved[axis]).clamp(-0.51, 0.51);
    let amount = total - moved[axis];
    moved[axis] = total;
    if amount.abs() <= f64::from(1.0e-5_f32) {
        return DVec3::ZERO;
    }
    let mut out = DVec3::ZERO;
    out[axis] = amount;
    out
}

/// Vanilla `Entity.move` by the lid of a shulker, or of its box
/// (`MoverType.SHULKER`).
pub fn push_by_lid(player: &mut LocalPlayer, world: CollisionWorld<'_>, mut delta: DVec3) {
    if is_spectator(player.game_mode) {
        return;
    }
    if player.stuck_speed.length_squared() > 1.0e-7 {
        delta *= player.stuck_speed;
        player.stuck_speed = DVec3::ZERO;
        *player.velocity = DVec3::ZERO;
    }
    move_by_itself(player, world, player.was_shift_pressed, delta);
}

/// Vanilla `Entity.move` by `delta`, whatever the player's own speed.
fn move_by_itself(
    player: &mut LocalPlayer,
    world: CollisionWorld<'_>,
    descending: bool,
    delta: DVec3,
) {
    let ctx = collision_context(player, descending);
    let (resolved, on_ground) = resolve_collision(
        world,
        player.bounding_box(),
        delta.into(),
        f64::from(step_height(player)),
        player.on_ground,
        &ctx,
    );
    let collided = collided_axes(delta, resolved);
    if move_counts(delta, resolved) {
        player.position += resolved;
    }
    player.horizontal_collision = collided[0] || collided[2];
    let (sin_y_rot, cos_y_rot) = vanilla_yaw_sin_cos(player.look_dir.y_rot_deg());
    player.minor_horizontal_collision = player.horizontal_collision
        && is_minor_horizontal_collision(
            player.move_forward,
            player.move_strafe,
            sin_y_rot,
            cos_y_rot,
            resolved,
        );
    settle_after_move(
        player, world, resolved, on_ground, collided, &ctx, descending,
    );
    let speed_factor = f64::from(block_speed_factor(player, world));
    player.velocity.x *= speed_factor;
    player.velocity.z *= speed_factor;
}

/// Vanilla `PistonMovingBlockEntity.moveEntityByPiston`: `piston_direction`
/// stops its own moving blocks colliding while the entity moves.
fn move_entity_by_piston(
    entity: &mut impl Pushed,
    place: Place<'_>,
    tick: u64,
    piston_direction: Direction,
    delta: f64,
    movement: Direction,
) {
    let world = CollisionWorld {
        piston_noclip: Some(piston_direction),
        ..place.world
    };
    entity.push(Place { world, ..place }, movement.step() * delta, tick);
}

/// Vanilla `PistonMovingBlockEntity.getMovement`: how far `aabb` must move
/// along `movement` to clear `outside`.
fn piston_movement(outside: &Aabb, movement: Direction, aabb: &Aabb) -> f64 {
    match movement {
        Direction::East => outside.max.x - aabb.min.x,
        Direction::West => aabb.max.x - outside.min.x,
        Direction::Up => outside.max.y - aabb.min.y,
        Direction::Down => aabb.max.y - outside.min.y,
        Direction::South => outside.max.z - aabb.min.z,
        Direction::North => aabb.max.z - outside.min.z,
    }
}

/// Vanilla `PistonMath.getMovementArea`: the slab `aabb`'s leading face
/// sweeps when it moves `amount` along `direction`.
fn movement_area(aabb: &Aabb, direction: Direction, amount: f64) -> Aabb {
    let step = direction.step();
    let axis = direction.axis();
    let delta = amount * step[axis];
    let face = if step[axis] > 0.0 {
        aabb.max[axis]
    } else {
        aabb.min[axis]
    };
    let (mut min, mut max) = (aabb.min, aabb.max);
    min[axis] = face + delta.min(0.0);
    max[axis] = face + delta.max(0.0);
    Aabb::new(min, max)
}

/// Vanilla `PistonMovingBlockEntity.tick`'s move of `entity`:
/// `moveCollidedEntities` (with its slime bounce and the source piston's
/// `fixEntityWithinPistonBase`), then `moveStuckEntities` for honey. Runs
/// before the moving block's progress reaches `new_progress`.
pub fn push_by_moving_piston(
    entity: &mut impl Pushed,
    place: Place<'_>,
    pos: BlockPos,
    piston: &MovingPiston,
    new_progress: f32,
    tick: u64,
) {
    // Honey's own filter needs `onGround`, which `Player.tick` clears for
    // spectators.
    if entity.is_spectator() {
        return;
    }
    let blocks = place.world.block_state_table;
    let moved_id = blocks.block_state_data(piston.moved_state).id();
    let movement = piston.movement_direction();
    let delta_progress = f64::from(new_progress - piston.progress);
    let empty = &CollisionContext::EMPTY;

    // `moveCollidedEntities`.
    let mut shape = Vec::new();
    state_boxes(
        blocks,
        collision_related_state(blocks, piston),
        pos,
        empty,
        piston.extension(),
        &mut shape,
    );
    if let Some(aabb) = shape.iter().copied().reduce(|a, b| a.minmax(&b))
        && entity
            .aabb()
            .intersects(&movement_area(&aabb, movement, delta_progress).minmax(&aabb))
    {
        // From 26.3 on slime only throws what this client moves.
        if moved_id == "slime_block"
            && (entity.moves_itself() || crate::version::session_protocol() < PROTOCOL_26_3)
        {
            entity.velocity()[movement.axis()] = movement.step()[movement.axis()];
        }
        let mut delta = 0.0_f64;
        for part in &shape {
            let moving = movement_area(part, movement, delta_progress);
            if moving.intersects(&entity.aabb()) {
                delta = delta.max(piston_movement(&moving, movement, &entity.aabb()));
                if delta >= delta_progress {
                    break;
                }
            }
        }
        if delta > 0.0 {
            let delta = delta.min(delta_progress) + 0.01;
            move_entity_by_piston(entity, place, tick, movement, delta, movement);
            if !piston.extending && piston.source {
                fix_entity_within_piston_base(entity, place, tick, pos, movement, delta_progress);
            }
        }
    }

    // `moveStuckEntities`.
    if moved_id == "honey_block" && !matches!(movement, Direction::Up | Direction::Down) {
        let mut honey = Vec::new();
        state_boxes(
            blocks,
            piston.moved_state,
            pos,
            empty,
            DVec3::ZERO,
            &mut honey,
        );
        let cell = Aabb::block(pos.x, pos.y, pos.z);
        let top = honey.iter().map(|b| b.max.y).fold(cell.min.y, f64::max);
        let aabb = Aabb::new(
            dvec3(cell.min.x, top, cell.min.z),
            dvec3(cell.max.x, cell.min.y + 1.500_001_000_000_000_1, cell.max.z),
        )
        .offset(piston.extension());
        if entity.stands_on(pos, &aabb) && entity.aabb().intersects(&aabb) {
            move_entity_by_piston(entity, place, tick, movement, delta_progress, movement);
        }
    }
}

/// Vanilla `getCollisionRelatedBlockState`: a retracting piston's base
/// collides as its head.
fn collision_related_state(blocks: BlockStateTable, piston: &MovingPiston) -> BlockState {
    let moved = piston.moved_state;
    if !piston.extending && piston.source && piston::is_piston_base(blocks, moved) {
        return piston::head_of(blocks, moved, piston.progress > 0.25).unwrap_or(moved);
    }
    moved
}

/// Vanilla `PistonMovingBlockEntity.fixEntityWithinPistonBase`: an entity
/// caught in the base cell of a retracting piston is pushed out the front.
fn fix_entity_within_piston_base(
    entity: &mut impl Pushed,
    place: Place<'_>,
    tick: u64,
    pos: BlockPos,
    direction: Direction,
    delta_progress: f64,
) {
    let aabb = entity.aabb();
    let cell = Aabb::block(pos.x, pos.y, pos.z);
    if !aabb.intersects(&cell) {
        return;
    }
    let opposite = direction.opposite();
    let delta = piston_movement(&cell, opposite, &aabb) + 0.01;
    let delta_intersected = piston_movement(&cell, opposite, &aabb.intersect(&cell)) + 0.01;
    if (delta - delta_intersected).abs() < 0.01 {
        let delta = delta.min(delta_progress) + 0.01;
        move_entity_by_piston(entity, place, tick, direction, delta, opposite);
    }
}

#[cfg(test)]
mod tests {
    use winit::keyboard::KeyCode;

    use super::*;
    use crate::physics::aabb::{Axis, clip_shape};

    fn speed_with_sprint(base: f64, sprinting: bool) -> f32 {
        (base
            * if sprinting {
                1.0 + SPRINT_SPEED_MODIFIER
            } else {
                1.0
            }) as f32
    }
    use crate::player::{CROUCH_EYE_HEIGHT, PLAYER_HALF_WIDTH, STANDING_EYE_HEIGHT};
    use crate::world::block_entity_anim::BlockEntityAnimStore;

    /// A glide by the game's own arithmetic: level, a block a tick due
    /// south, it loses a quarter of gravity less the tenth it turns into
    /// speed, eases toward where it looks, then drags.
    #[test]
    fn a_level_glide_matches_vanilla() {
        let glided = fall_flying_movement(dvec3(0.0, 0.0, 1.0), 0.0, 0.0, 0.08);
        let drag_y = f64::from(0.98_f32);
        let drag = f64::from(0.99_f32);
        assert!(glided.x.abs() < 1e-12);
        assert!((glided.y - (-0.02 + 0.002) * drag_y).abs() < 1e-12);
        assert!((glided.z - (1.002 + (1.0 - 1.002) * 0.1) * drag).abs() < 1e-12);
    }

    /// A fall onto slime comes back up as fast, onto a bed two thirds as
    /// fast, and onto anything else stops; sneaking holds a bounce down, and
    /// a rise under a ceiling over slime keeps its speed.
    #[test]
    fn slime_and_beds_bounce_a_fall() {
        assert_eq!(speed_after_fall_on("stone", -0.9, false), 0.0);
        assert_eq!(speed_after_fall_on("slime_block", -0.9, false), 0.9);
        assert_eq!(speed_after_fall_on("slime_block", -0.9, true), 0.0);
        assert!((speed_after_fall_on("red_bed", -1.0, false) - f64::from(0.66_f32)).abs() < 1e-12);
        assert_eq!(speed_after_fall_on("red_bed", -1.0, true), 0.0);
        assert_eq!(speed_after_fall_on("slime_block", 0.3, false), 0.3);
    }

    /// The 26.2 bounce: half a tick into the fall that lands, half a tick's
    /// gravity and drag are left for the way up. Walls only throw back what
    /// has a bounce of its own.
    #[test]
    fn a_bounce_starts_where_the_fall_ended() {
        let floor = [false, true, false];
        let drag = f64::from(0.98_f32);
        let fall = dvec3(0.1, -1.0, 0.0);
        let up = restitute(fall, -0.5, floor, 0.0, 1.0, 0.08, drag);
        assert!((up.y - 1.04 * (1.0 + 0.5 * (drag - 1.0))).abs() < 1e-12);
        assert_eq!(up.x, 0.1);
        let held = restitute(fall, -0.5, floor, 0.0, 0.0, 0.08, drag);
        assert_eq!(held.y, 0.0);
        let wall = [true, false, false];
        assert_eq!(
            restitute(fall, -1.0, wall, 0.5, 0.0, 0.08, drag),
            dvec3(-0.05, -1.0, 0.0)
        );
        // An attribute of one leaves the drags exactly as they are.
        for friction in [0.6, 0.8, 0.91, 0.98, 0.989] {
            assert_eq!(modified_friction(friction, 1.0), friction);
        }
    }

    /// A box that fell three blocks in a tick crossed every cell on the
    /// way, each once and in order; one that didn't move, or jumped too far
    /// to have moved there, only the cells it is in.
    #[test]
    fn a_fast_move_crosses_the_cells_between() {
        let aabb = Aabb::new(dvec3(0.2, 10.0, 0.2), dvec3(0.8, 11.8, 0.8));
        let met = |back: DVec3| -> Vec<[i32; 3]> {
            let cells = cells_crossed(&aabb, back, Some(-back));
            cells.into_iter().map(|(cell, _)| cell).collect()
        };
        assert_eq!(met(DVec3::ZERO), [[0, 10, 0], [0, 11, 0]]);
        assert_eq!(
            met(dvec3(0.0, 3.0, 0.0)),
            [[0, 14, 0], [0, 13, 0], [0, 12, 0], [0, 11, 0], [0, 10, 0]]
        );
        assert_eq!(met(dvec3(0.0, 300.0, 0.0)), [[0, 11, 0], [0, 10, 0]]);
        // Sideways across a block edge: the cells of both columns.
        let slid = met(dvec3(-1.0, 0.0, 0.0));
        assert!(slid.contains(&[-1, 10, 0]) && slid.contains(&[0, 11, 0]));
    }

    /// A short move is not yet in a cell it only left behind, nor in one
    /// that its first leg, up or down, was still out of; a move a block long
    /// is in all it crossed.
    #[test]
    fn a_cell_left_behind_is_not_reached() {
        let aabb = Aabb::new(dvec3(0.2, 10.1, 0.2), dvec3(0.8, 11.9, 0.8));
        let rose = cells_crossed(&aabb, dvec3(0.0, -0.2, 0.0), Some(dvec3(0.0, 0.2, 0.0)));
        assert_eq!(
            rose,
            [([0, 9, 0], false), ([0, 10, 0], true), ([0, 11, 0], true)]
        );
        let far = cells_crossed(&aabb, dvec3(0.0, -1.0, 0.0), Some(DVec3::Y));
        assert!(far.iter().all(|&(_, reached)| reached));
    }

    /// A bubble column lifts faster at its open top than inside it, and
    /// drags down more gently than it lifts; each has its limit.
    #[test]
    fn bubble_columns_push_and_pull_to_their_limits() {
        assert!((bubble_column_speed(0.0, false, false) - 0.06).abs() < 1e-12);
        assert!((bubble_column_speed(0.0, false, true) - 0.1).abs() < 1e-12);
        assert!((bubble_column_speed(0.0, true, false) + 0.03).abs() < 1e-12);
        assert_eq!(bubble_column_speed(0.69, false, false), 0.7);
        assert_eq!(bubble_column_speed(1.75, false, true), 1.8);
        assert_eq!(bubble_column_speed(-0.29, true, false), -0.3);
        assert_eq!(bubble_column_speed(-0.89, true, true), -0.9);
    }

    /// A rocket takes a still glider to 0.85 of a block a tick along its
    /// look at once, and on toward a block and a half.
    #[test]
    fn a_rocket_speeds_a_glide_along_the_look() {
        let first = firework_boost(DVec3::ZERO, 0.0, 0.0);
        assert!(first.x.abs() < 1e-9 && first.y.abs() < 1e-9);
        assert!((first.z - 0.85).abs() < 1e-6);
        let mut speed = first;
        for _ in 0..40 {
            speed = firework_boost(speed, 0.0, 0.0);
        }
        assert!((speed.z - 1.7).abs() < 1e-3);
        // Straight up: the same push, upward.
        let up = firework_boost(DVec3::ZERO, -90.0, 0.0);
        assert!((up.y - 0.85).abs() < 1e-6);
    }

    /// Looking down, a glide dives and gathers speed; looking up, it spends
    /// speed to climb; with no speed and no height to spend it only falls.
    #[test]
    fn a_glide_dives_and_climbs_with_the_look() {
        let level = fall_flying_movement(dvec3(0.0, 0.0, 1.0), 0.0, 0.0, 0.08);
        let down = fall_flying_movement(dvec3(0.0, 0.0, 1.0), 45.0, 0.0, 0.08);
        let up = fall_flying_movement(dvec3(0.0, 0.0, 1.0), -45.0, 0.0, 0.08);
        assert!(down.y < level.y);
        assert!(up.y > 0.0 && up.z < level.z);
        let still = fall_flying_movement(DVec3::ZERO, 0.0, 0.0, 0.08);
        assert!(still.y < 0.0);
        // Straight down has no heading to steer by: gravity alone.
        let plunge = fall_flying_movement(DVec3::ZERO, 90.0, 0.0, 0.08);
        assert!((plunge.y - -0.08 * f64::from(0.98_f32)).abs() < 1e-6);
    }

    fn test_world<'a>(
        chunks: &'a ChunkStore,
        anim: &'a BlockEntityAnimStore,
    ) -> CollisionWorld<'a> {
        CollisionWorld::with_block_entities(chunks, BlockStateTable::native(), anim)
    }

    #[test]
    fn player_width_stops_at_negative_two_block_face() {
        let block = Aabb::block(0, 0, -2);
        let player = Aabb::from_center(
            dvec3(0.5, 0.0, block.min.z - PLAYER_HALF_WIDTH),
            PLAYER_HALF_WIDTH,
            STANDING_HEIGHT / 2.0,
        );

        assert_eq!(player.max.z, block.min.z);
        assert_eq!(clip_shape(&[block], &player, 0.1, Axis::Z), 0.0);
    }

    #[test]
    fn float_derived_width_reconstructs_problem_block_faces_exactly() {
        // These are the sparse integer boundaries where the old direct f64
        // literal `0.3` could reconstruct one ULP inside the block face.
        for block_coord in [-2, -32, -512, -8192, -131_072, -2_097_152] {
            let face = f64::from(block_coord);
            assert_eq!((face - PLAYER_HALF_WIDTH) + PLAYER_HALF_WIDTH, face);
        }
        for block_coord in [2, 32, 512, 8192, 131_072, 2_097_152] {
            let face = f64::from(block_coord);
            assert_eq!((face + PLAYER_HALF_WIDTH) - PLAYER_HALF_WIDTH, face);
        }
    }

    #[test]
    fn player_dimensions_match_vanilla_float_widening() {
        assert_eq!(PLAYER_HALF_WIDTH.to_bits(), 0x3fd3333340000000);
        assert_eq!(STANDING_HEIGHT.to_bits(), 0x3ffcccccc0000000);
        assert_eq!(CROUCH_HEIGHT.to_bits(), 1.5_f64.to_bits());
        assert_eq!(STANDING_EYE_HEIGHT.to_bits(), 0x3fcf5c29);
        assert_eq!(CROUCH_EYE_HEIGHT.to_bits(), 0x3fa28f5c);
    }

    #[test]
    fn movement_constants_match_vanilla_value_types() {
        assert_eq!(JUMP_VELOCITY.to_bits(), 0x3ed70a3d);
        assert_eq!(HORIZONTAL_DRAG.to_bits(), 0x3f68f5c3);
        assert_eq!(0.6_f32.to_bits(), 0x3f19999a);
        assert_eq!((0.6_f32 * HORIZONTAL_DRAG).to_bits(), 0x3f0bc6a9);
        assert_eq!(GROUND_ACCEL_FACTOR.to_bits(), 0x3e5d2f1c);
        assert_eq!((GRAVITY / 16.0).to_bits(), 0x3f747ae147ae147b);
        assert_eq!(MTH_EQUAL_EPSILON.to_bits(), 0x3ee4f8b580000000);
        assert_eq!(MINOR_COLLISION_ANGLE.to_bits(), 0x3fc1df46a0000000);
    }

    /// An open north-facing trapdoor at (8, 64, 8) over a matching ladder.
    fn trapdoor_ladder_store(waterlogged: bool) -> ChunkStore {
        let chunks = ChunkStore::with_origin_chunk();
        let waterlogged = if waterlogged { "true" } else { "false" };
        let trapdoor = [
            ("open", "true"),
            ("facing", "north"),
            ("waterlogged", waterlogged),
        ];
        chunks.set_block_state(
            8,
            64,
            8,
            BlockStateTable::native().find_state("oak_trapdoor", &trapdoor),
            BlockStateTable::native(),
        );
        chunks.set_block_state(
            8,
            63,
            8,
            BlockStateTable::native().find_state("ladder", &[("facing", "north")]),
            BlockStateTable::native(),
        );
        chunks
    }

    #[test]
    fn climbable_membership_comes_from_synchronized_tags() {
        let tags = crate::world::block::block_tags_for_test(
            BlockStateTable::native(),
            &[("climbable", &["stone"])],
        );
        let stone = BlockStateTable::native().find_state("stone", &[]);
        let ladder = BlockStateTable::native().find_state("ladder", &[("facing", "north")]);

        assert!(is_climbable_state(
            BlockStateTable::native().block_state_data(stone),
            &tags
        ));
        assert!(!is_climbable_state(
            BlockStateTable::native().block_state_data(ladder),
            &tags
        ));
    }

    #[test]
    fn open_matching_trapdoor_continues_ladder() {
        let north_ladder = BlockStateTable::native().find_state("ladder", &[("facing", "north")]);
        let south_ladder = BlockStateTable::native().find_state("ladder", &[("facing", "south")]);
        let open_north = BlockStateTable::native()
            .find_state("oak_trapdoor", &[("open", "true"), ("facing", "north")]);
        let open_south = BlockStateTable::native()
            .find_state("oak_trapdoor", &[("open", "true"), ("facing", "south")]);
        let closed_north = BlockStateTable::native()
            .find_state("oak_trapdoor", &[("open", "false"), ("facing", "north")]);

        assert!(trapdoor_usable_as_ladder(
            BlockStateTable::native().block_state_data(open_north),
            BlockStateTable::native().block_state_data(north_ladder)
        ));
        assert!(!trapdoor_usable_as_ladder(
            BlockStateTable::native().block_state_data(open_north),
            BlockStateTable::native().block_state_data(south_ladder)
        ));
        assert!(!trapdoor_usable_as_ladder(
            BlockStateTable::native().block_state_data(open_south),
            BlockStateTable::native().block_state_data(north_ladder)
        ));
        assert!(!trapdoor_usable_as_ladder(
            BlockStateTable::native().block_state_data(closed_north),
            BlockStateTable::native().block_state_data(north_ladder)
        ));
        assert!(!trapdoor_usable_as_ladder(
            BlockStateTable::native().block_state_data(open_north),
            BlockStateTable::native()
                .block_state_data(BlockStateTable::native().find_state("stone", &[]))
        ));
    }

    #[test]
    fn climbable_handling_clamps_velocity_and_resets_fall_distance() {
        let chunks = trapdoor_ladder_store(false);

        let mut player = LocalPlayer::new();
        player.position = dvec3(8.5, 64.5, 8.5).into();
        player.velocity = Velocity::new(0.5, -0.7, -0.5);
        player.fall_distance = 12.0;

        handle_on_climbable(
            &mut player,
            CollisionWorld::new(&chunks, BlockStateTable::native()),
            &BlockTags::default(),
            false,
        );

        let max = f64::from(CLIMB_MAX_FALL_SPEED);
        assert_eq!(player.velocity, Velocity::new(max, -max, -max));
        assert_eq!(player.fall_distance, 0.0);

        player.velocity.y = -0.1;
        handle_on_climbable(
            &mut player,
            CollisionWorld::new(&chunks, BlockStateTable::native()),
            &BlockTags::default(),
            true,
        );
        assert_eq!(player.velocity.y, 0.0);
    }

    #[test]
    fn scaffolding_does_not_suppress_downward_climbable_motion() {
        let scaffolding =
            BlockStateTable::native().find_state("scaffolding", &[("bottom", "false")]);
        let mut player = LocalPlayer::new();
        player.velocity.y = -0.4;

        apply_climbable_velocity(
            &mut player,
            BlockStateTable::native().block_state_data(scaffolding),
            true,
        );

        assert_eq!(player.velocity.y, -f64::from(CLIMB_MAX_FALL_SPEED));
    }

    #[test]
    fn flying_and_spectator_players_do_not_use_trapdoor_ladder_continuation() {
        let chunks = trapdoor_ladder_store(false);
        let mut player = LocalPlayer::new();
        player.position = dvec3(8.5, 64.5, 8.5).into();

        player.flying = true;
        assert!(
            on_climbable_state(
                &player,
                &chunks,
                BlockStateTable::native(),
                &BlockTags::default()
            )
            .is_none()
        );

        player.flying = false;
        player.game_mode = 3;
        assert!(
            on_climbable_state(
                &player,
                &chunks,
                BlockStateTable::native(),
                &BlockTags::default()
            )
            .is_none()
        );

        player.game_mode = 0;
        assert!(
            on_climbable_state(
                &player,
                &chunks,
                BlockStateTable::native(),
                &BlockTags::default()
            )
            .is_some()
        );
    }

    #[test]
    fn land_travel_clamps_before_collision_then_applies_climb_impulse() {
        let chunks = trapdoor_ladder_store(false);
        chunks.set_block_state(
            9,
            64,
            8,
            BlockStateTable::native().find_state("stone", &[]),
            BlockStateTable::native(),
        );

        let mut player = LocalPlayer::new();
        player.position = dvec3(8.6, 64.5, 8.5).into();
        player.velocity = Velocity::new(0.5, -0.7, -0.5);
        player.fall_distance = 12.0;
        let neutral = InputState::released();

        tick_land(
            &mut player,
            &neutral,
            CollisionWorld::new(&chunks, BlockStateTable::native()),
            &BlockTags::default(),
            0.0,
            0.0,
            0.0,
            1.0,
        );

        assert!(player.horizontal_collision);
        assert!((player.position.z - (8.5 - f64::from(CLIMB_MAX_FALL_SPEED))).abs() < 1.0e-12);
        let expected_y = (CLIMB_UP_VELOCITY - GRAVITY) * f64::from(VERTICAL_DRAG);
        assert!((player.velocity.y - expected_y).abs() < 1.0e-12);
    }

    #[test]
    fn water_travel_applies_post_collision_climb_impulse() {
        let chunks = trapdoor_ladder_store(true);
        chunks.set_block_state(
            9,
            64,
            8,
            BlockStateTable::native().find_state("stone", &[]),
            BlockStateTable::native(),
        );

        let mut player = LocalPlayer::new();
        player.position = dvec3(8.6, 64.0, 8.5).into();
        player.velocity = Velocity::new(0.5, 0.0, 0.0);
        let neutral = InputState::released();

        tick_water(
            &mut player,
            &neutral,
            CollisionWorld::new(&chunks, BlockStateTable::native()),
            &BlockTags::default(),
            0.0,
            0.0,
            0.0,
            1.0,
        );

        assert!(player.horizontal_collision);
        let expected_y = CLIMB_UP_VELOCITY * f64::from(WATER_VERTICAL_DRAG) - GRAVITY / 16.0;
        assert!((player.velocity.y - expected_y).abs() < 1.0e-12);
    }

    #[test]
    fn tiny_velocity_cleanup_matches_living_entity_thresholds() {
        let mut below = Velocity::new(0.002, 0.002999, 0.002);
        normalize_tiny_velocity(&mut below);
        assert_eq!(below, Velocity::new(0.0, 0.0, 0.0));

        let mut horizontal_edge = Velocity::new(0.003, 0.003, 0.0);
        normalize_tiny_velocity(&mut horizontal_edge);
        assert_eq!(horizontal_edge.x, 0.003);
        assert_eq!(horizontal_edge.y, 0.003);

        let mut vertical_edge = Velocity::new(0.0, -0.003, 0.0);
        normalize_tiny_velocity(&mut vertical_edge);
        assert_eq!(vertical_edge.y, -0.003);
    }

    fn with_effect(player: &mut LocalPlayer, effect_id: u32, amplifier: i32) {
        player.effects.update(crate::mob_effect::MobEffectInstance {
            effect_id,
            amplifier,
            duration: 200,
            ambient: false,
            show_icon: true,
        });
    }

    /// Slow Falling caps gravity at 0.01 only while falling; Jump Boost adds
    /// 0.1 a level to the jump; Levitation is handled in `tick_land`.
    #[test]
    fn effects_change_gravity_and_jump_like_vanilla() {
        let mut player = LocalPlayer::new();
        player.velocity.y = -0.5;
        assert_eq!(effective_gravity(&player), GRAVITY);
        with_effect(&mut player, crate::mob_effect::SLOW_FALLING, 0);
        assert_eq!(effective_gravity(&player), 0.01);
        player.velocity.y = 0.2;
        assert_eq!(
            effective_gravity(&player),
            GRAVITY,
            "rising keeps full gravity"
        );

        assert_eq!(jump_boost_power(&player), 0.0);
        with_effect(&mut player, crate::mob_effect::JUMP_BOOST, 1);
        assert!((jump_boost_power(&player) - 0.2).abs() < 1e-6);
    }

    /// Speed and Slowness reach the client as movement-speed modifiers; the
    /// sprint modifier is the client's own, whatever the server sent.
    #[test]
    fn movement_speed_reads_the_attribute() {
        use crate::attribute::{AttributeModifier, AttributeModifierOperation, AttributeSnapshot};
        let mut player = LocalPlayer::new();
        let snapshot = |modifiers| AttributeSnapshot {
            attribute: AttributeKind::MovementSpeed,
            base: MOVEMENT_SPEED_ATTRIBUTE,
            modifiers,
        };
        let speed_ii = AttributeModifier {
            id: "minecraft:effect.speed".into(),
            amount: 0.4,
            operation: AttributeModifierOperation::MultipliedTotal,
        };
        let sprinting = AttributeModifier {
            id: "minecraft:sprinting".into(),
            amount: SPRINT_SPEED_MODIFIER,
            operation: AttributeModifierOperation::MultipliedTotal,
        };
        assert!(
            player
                .attributes
                .apply_snapshot(&snapshot(vec![speed_ii, sprinting]))
        );
        // The server's snapshot decides until the next `setSprinting`.
        let boosted = (MOVEMENT_SPEED_ATTRIBUTE * 1.4) as f32;
        assert!((movement_speed(&player) - boosted * 1.3).abs() < 1e-7);
        player.set_sprinting(false);
        assert!((movement_speed(&player) - boosted).abs() < 1e-7);
        player.set_sprinting(true);
        let sprinting = (MOVEMENT_SPEED_ATTRIBUTE * 1.4 * 1.3) as f32;
        assert!((movement_speed(&player) - sprinting).abs() < 1e-7);
    }

    #[test]
    fn movement_speed_matches_vanilla_attribute_rounding() {
        assert_eq!(
            speed_with_sprint(MOVEMENT_SPEED_ATTRIBUTE, false).to_bits(),
            0x3dcccccd
        );
        assert_eq!(
            speed_with_sprint(MOVEMENT_SPEED_ATTRIBUTE, true).to_bits(),
            0x3e051eb9
        );

        let mut player = LocalPlayer::new();
        player.on_ground = true;
        assert_eq!(
            friction_influenced_speed(
                speed_with_sprint(MOVEMENT_SPEED_ATTRIBUTE, false),
                &player,
                0.6_f32
            )
            .to_bits(),
            0x3dcccccd
        );
        assert_eq!(
            friction_influenced_speed(
                speed_with_sprint(MOVEMENT_SPEED_ATTRIBUTE, true),
                &player,
                0.6_f32
            )
            .to_bits(),
            0x3e051eb9
        );
    }

    #[test]
    fn keyboard_input_math_matches_vanilla_float_pipeline() {
        let (left, forward) = normalize_vec2(1.0, 1.0);
        let (left, forward) = square_movement(left * INPUT_DAMPING, forward * INPUT_DAMPING);
        assert_eq!(left.to_bits(), 0x3f3504f2);
        assert_eq!(forward.to_bits(), 0x3f3504f2);

        let (left, forward) = normalize_vec2(0.0, 1.0);
        let (left, forward) = square_movement(left * INPUT_DAMPING, forward * INPUT_DAMPING);
        assert_eq!(left.to_bits(), 0x00000000);
        assert_eq!(forward.to_bits(), 0x3f7ae148);
    }

    #[test]
    fn a_spectator_inside_a_mob_stays_where_they_are() {
        let chunks = ChunkStore::new(2);
        let block_entity_anim = BlockEntityAnimStore::default();
        let mut input = InputState::released();
        input.set_key_pressed_for_test(KeyCode::KeyW, true);
        input.set_key_pressed_for_test(KeyCode::Space, true);
        let moved = |sees_through_other| {
            let mut player = LocalPlayer::new();
            player.position = dvec3(0.0, 80.0, 0.0).into();
            (player.game_mode, player.flying) = (3, true);
            player.sees_through_other = sees_through_other;
            tick(
                &mut player,
                &input,
                test_world(&chunks, &block_entity_anim),
                &BlockTags::default(),
                1.0,
                false,
                None,
            );
            DVec3::from(player.position) - dvec3(0.0, 80.0, 0.0)
        };
        assert_eq!(moved(true), DVec3::ZERO);
        let free = moved(false);
        assert!(free.y > 0.0 && free.z > 0.0, "{free}");
    }

    #[test]
    fn crouch_press_changes_pose_after_current_ticks_unslowed_movement() {
        let chunks = ChunkStore::new(2);
        let block_entity_anim = BlockEntityAnimStore::default();

        let mut shifted = LocalPlayer::new();
        shifted.position = dvec3(0.0, 80.0, 0.0).into();
        let mut plain = LocalPlayer::new();
        plain.position = shifted.position;

        let mut shift_input = InputState::released();
        shift_input.set_key_pressed_for_test(KeyCode::KeyW, true);
        shift_input.set_key_pressed_for_test(KeyCode::ShiftLeft, true);
        let mut plain_input = InputState::released();
        plain_input.set_key_pressed_for_test(KeyCode::KeyW, true);

        tick(
            &mut shifted,
            &shift_input,
            test_world(&chunks, &block_entity_anim),
            &BlockTags::default(),
            1.0,
            false,
            None,
        );
        tick(
            &mut plain,
            &plain_input,
            test_world(&chunks, &block_entity_anim),
            &BlockTags::default(),
            1.0,
            false,
            None,
        );

        assert_eq!(shifted.position, plain.position);
        assert_eq!(shifted.velocity, plain.velocity);
        assert!(
            shifted.crouching,
            "the current Shift press must select the crouch pose at tick end"
        );
        assert!(!plain.crouching);

        let first_shifted_horizontal_speed =
            shifted.velocity.x * shifted.velocity.x + shifted.velocity.z * shifted.velocity.z;
        tick(
            &mut shifted,
            &shift_input,
            test_world(&chunks, &block_entity_anim),
            &BlockTags::default(),
            1.0,
            false,
            None,
        );
        let second_shifted_horizontal_speed =
            shifted.velocity.x * shifted.velocity.x + shifted.velocity.z * shifted.velocity.z;

        let first_plain_horizontal_speed =
            plain.velocity.x * plain.velocity.x + plain.velocity.z * plain.velocity.z;
        tick(
            &mut plain,
            &plain_input,
            test_world(&chunks, &block_entity_anim),
            &BlockTags::default(),
            1.0,
            false,
            None,
        );
        let second_plain_horizontal_speed =
            plain.velocity.x * plain.velocity.x + plain.velocity.z * plain.velocity.z;

        assert_eq!(first_shifted_horizontal_speed, first_plain_horizontal_speed);
        assert!(second_shifted_horizontal_speed < second_plain_horizontal_speed);
        assert!(shifted.movement_crouching);

        // Releasing Shift keeps this tick slowed (last tick's Shift) but
        // stands the pose at tick end.
        tick(
            &mut shifted,
            &plain_input,
            test_world(&chunks, &block_entity_anim),
            &BlockTags::default(),
            1.0,
            false,
            None,
        );
        assert!(shifted.movement_crouching);
        assert!(
            !shifted.crouching,
            "physical pose must stand at the end of the Shift-release tick"
        );

        tick(
            &mut shifted,
            &plain_input,
            test_world(&chunks, &block_entity_anim),
            &BlockTags::default(),
            1.0,
            false,
            None,
        );
        assert!(!shifted.movement_crouching);
    }

    /// `LocalPlayer.modifyInput`: a shield held up slows who walks, but no
    /// mount.
    #[test]
    fn a_rider_is_not_slowed_by_what_they_use() {
        let chunks = ChunkStore::with_origin_chunk();
        let mut input = InputState::released();
        input.set_key_pressed_for_test(KeyCode::KeyW, true);
        let pull = |vehicle| {
            let mut player = LocalPlayer::new();
            player.position = dvec3(8.5, 64.0, 8.5).into();
            let world = CollisionWorld::new(&chunks, BlockStateTable::native());
            tick(
                &mut player,
                &input,
                world,
                &BlockTags::default(),
                0.2,
                true,
                vehicle,
            );
            player.move_forward
        };
        let vehicle = Vehicle {
            jumpable: true,
            can_sprint: false,
        };
        assert_eq!(pull(Some(vehicle)), INPUT_DAMPING);
        assert_eq!(pull(None), INPUT_DAMPING * 0.2);
    }

    #[test]
    fn passenger_clears_private_crouching_and_uses_desired_pose_directly() {
        let chunks = ChunkStore::with_origin_chunk();
        let mut player = LocalPlayer::new();
        player.position = dvec3(8.5, 64.0, 8.5).into();
        player.was_shift_pressed = true;

        update_movement_crouching_state(
            &mut player,
            CollisionWorld::new(&chunks, BlockStateTable::native()),
            true,
        );
        assert!(
            !player.movement_crouching,
            "LocalPlayer private crouching flag is forced false while passenger"
        );

        // One block of headroom: swimming fits, crouching doesn't.
        let stone = BlockStateTable::native().find_state("stone", &[]);
        chunks.set_block_state(8, 65, 8, stone, BlockStateTable::native());
        let mut input = InputState::released();
        input.set_key_pressed_for_test(KeyCode::ShiftLeft, true);
        update_player_pose(
            &mut player,
            &input,
            CollisionWorld::new(&chunks, BlockStateTable::native()),
            true,
        );
        assert!(player.crouching);
        assert!(!player.swimming_pose);

        player.crouching = false;
        player.swimming_pose = false;
        update_player_pose(
            &mut player,
            &input,
            CollisionWorld::new(&chunks, BlockStateTable::native()),
            false,
        );
        assert!(
            player.swimming_pose,
            "unmounted player falls back to SWIMMING when desired crouch pose does not fit"
        );
    }

    #[test]
    fn private_crouching_flag_drives_slow_input_not_physical_pose() {
        let mut player = LocalPlayer::new();
        player.crouching = true;
        player.movement_crouching = false;
        assert!(
            !is_moving_slowly(&player),
            "physical CROUCHING pose alone is not LocalPlayer.isCrouching()"
        );

        player.crouching = false;
        player.movement_crouching = true;
        assert!(is_moving_slowly(&player));

        player.movement_crouching = false;
        player.swimming_pose = true;
        player.in_water = false;
        assert!(
            is_moving_slowly(&player),
            "visual crawling remains the independent second isMovingSlowly branch"
        );
    }

    #[test]
    fn crouch_swim_cancels_near_point_zero_four_vertical_speed_before_pitch_steering() {
        let chunks = ChunkStore::with_origin_chunk();
        let source = BlockStateTable::native().find_state("water", &[("level", "0")]);
        for x in 7..=9 {
            for y in 64..=66 {
                for z in 7..=9 {
                    chunks.set_block_state(x, y, z, source, BlockStateTable::native());
                }
            }
        }

        let mut player = LocalPlayer::new();
        player.position = dvec3(8.5, 64.0, 8.5).into();
        player.velocity.y = f64::from(LIQUID_JUMP_ACCELERATION) + 0.001;
        player.look_dir = crate::entity::components::LookDirection::new(0.0, -38.0);
        player.set_sprinting(true);
        player.swimming = true;
        player.swimming_pose = true;
        player.eyes_in_water = true;
        player.food = 20;

        let mut input = InputState::released();
        input.set_key_pressed_for_test(KeyCode::KeyW, true);
        input.set_key_pressed_for_test(KeyCode::ShiftLeft, true);
        let anim = BlockEntityAnimStore::default();

        tick(
            &mut player,
            &input,
            test_world(&chunks, &anim),
            &BlockTags::default(),
            1.0,
            false,
            None,
        );

        let target_vy = vanilla_look_y(-38.0);
        let expected = target_vy * 0.06 * f64::from(WATER_VERTICAL_DRAG);
        assert!(
            (player.velocity.y - expected).abs() < 1.0e-12,
            "goDownInWater must run before LivingEntity tiny-motion cleanup: got {:.15}, expected {:.15}",
            player.velocity.y,
            expected
        );

        let old_order_residual = 0.001 * (1.0 - 0.06) * f64::from(WATER_VERTICAL_DRAG);
        assert!(old_order_residual > 0.0007);
    }

    #[test]
    fn falling_water_subthreshold_horizontal_current_is_cleaned_before_travel() {
        let chunks = ChunkStore::with_origin_chunk();
        let falling = BlockStateTable::native().find_state("water", &[("level", "8")]);
        let low = BlockStateTable::native().find_state("water", &[("level", "7")]);
        let stone = BlockStateTable::native().find_state("stone", &[]);
        chunks.set_block_state(8, 64, 8, falling, BlockStateTable::native());
        chunks.set_block_state(9, 64, 8, low, BlockStateTable::native());
        chunks.set_block_state(8, 64, 7, stone, BlockStateTable::native());

        let mut player = LocalPlayer::new();
        player.position = dvec3(8.5, 64.0, 8.5).into();
        player.refresh_water_interaction(&chunks, BlockStateTable::native(), false);

        let expected_horizontal = 0.014_f64 / 37.0_f64.sqrt();
        assert!(
            (player.velocity.x - expected_horizontal).abs() < 1.0e-12,
            "falling-water +X/-6Y flow must produce the observed 0.014/sqrt(37) current: got {:.12}",
            player.velocity.x
        );
        assert!(player.velocity.x.abs() < 0.003);
        assert!(player.velocity.y.abs() >= 0.003);

        normalize_tiny_velocity(&mut player.velocity);
        assert_eq!(player.velocity.x, 0.0);
        assert_eq!(player.velocity.z, 0.0);
        assert_ne!(player.velocity.y, 0.0);
    }

    #[test]
    fn surface_exit_visual_crawl_applies_exact_vanilla_slow_input_impulse() {
        let mut player = LocalPlayer::new();
        player.swimming = false;
        player.swimming_pose = true;
        player.in_water = false;
        player.crouching = false;
        player.set_sprinting(true);

        assert!(
            is_moving_slowly(&player),
            "Pose.SWIMMING outside water is vanilla isVisuallyCrawling()"
        );

        let mut input = InputState::released();
        input.set_key_pressed_for_test(KeyCode::KeyW, true);
        let (slowed_forward, _) = movement_input(
            &input,
            is_moving_slowly(&player).then_some(SNEAKING_SPEED),
            1.0,
        );
        let (full_forward, _) = movement_input(&input, None, 1.0);

        assert_eq!(full_forward.to_bits(), INPUT_DAMPING.to_bits());
        assert_eq!(
            slowed_forward.to_bits(),
            (INPUT_DAMPING * SNEAKING_SPEED).to_bits()
        );

        // First dry tick after swimming: the kept swimming pose slows input.
        let observed_signature =
            f64::from((full_forward - slowed_forward) * SPRINT_AIR_ACCELERATION);
        assert!(
            (observed_signature - 0.017_835_998_88).abs() < 2.0e-9,
            "surface-exit Grim signature: {observed_signature:.12}"
        );
    }

    #[test]
    fn dry_move_into_partial_flowing_water_applies_current_before_ground_friction() {
        let wet = ChunkStore::with_origin_chunk();
        let dry = ChunkStore::with_origin_chunk();
        let stone = BlockStateTable::native().find_state("stone", &[]);
        for x in 6..=10 {
            for z in 7..=9 {
                wet.set_block_state(x, 63, z, stone, BlockStateTable::native());
                dry.set_block_state(x, 63, z, stone, BlockStateTable::native());
            }
        }

        // A source to the east makes this level-3 cell flow west.
        let partial = BlockStateTable::native().find_state("water", &[("level", "3")]);
        let source = BlockStateTable::native().find_state("water", &[("level", "0")]);
        wet.set_block_state(8, 64, 8, partial, BlockStateTable::native());
        wet.set_block_state(9, 64, 8, source, BlockStateTable::native());

        let mut wet_player = LocalPlayer::new();
        wet_player.position = dvec3(7.65, 64.0, 8.5).into();
        wet_player.velocity = Velocity::new(0.08, 0.0, 0.0);
        wet_player.on_ground = true;
        let mut dry_player = LocalPlayer::new();
        dry_player.position = wet_player.position;
        dry_player.velocity = Velocity::new(0.08, 0.0, 0.0);
        dry_player.on_ground = true;

        let neutral = InputState::released();
        tick_land(
            &mut wet_player,
            &neutral,
            CollisionWorld::new(&wet, BlockStateTable::native()),
            &BlockTags::default(),
            0.0,
            0.0,
            0.0,
            1.0,
        );
        tick_land(
            &mut dry_player,
            &neutral,
            CollisionWorld::new(&dry, BlockStateTable::native()),
            &BlockTags::default(),
            0.0,
            0.0,
            0.0,
            1.0,
        );

        assert!(
            wet_player.in_water,
            "post-move fluid refresh must detect entry"
        );
        assert!(!dry_player.in_water);
        let observed = dry_player.velocity.x - wet_player.velocity.x;
        let expected = 0.014_f64 * f64::from(0.6_f32 * HORIZONTAL_DRAG);
        assert!(
            (observed - expected).abs() < 1.0e-12,
            "missing-current Grim signature: observed={observed:.15} expected={expected:.15}"
        );
    }

    #[test]
    fn jump_out_of_fluid_rejects_collision_free_boxes_that_still_contain_liquid() {
        let chunks = ChunkStore::with_origin_chunk();
        let water = BlockStateTable::native().find_state("water", &[("level", "0")]);
        chunks.set_block_state(8, 64, 8, water, BlockStateTable::native());

        let wet_box = Aabb::new(dvec3(8.2, 64.2, 8.2), dvec3(8.8, 65.8, 8.8));
        assert!(
            !BlockStateTable::native()
                .block_state_data(water)
                .has_collision(),
            "water has no collision shape"
        );
        assert!(
            contains_any_liquid(
                CollisionWorld::new(&chunks, BlockStateTable::native()),
                &wet_box
            ),
            "vanilla Entity.isFree must still reject a collision-free box containing fluid"
        );

        let dry_box = wet_box.offset(dvec3(2.0, 0.0, 0.0));
        assert!(!contains_any_liquid(
            CollisionWorld::new(&chunks, BlockStateTable::native()),
            &dry_box
        ));
    }

    #[test]
    fn water_falling_adjustment_matches_vanilla_order_and_sprint_suppression() {
        let dragged = -0.002_f64;
        assert_eq!(
            water_falling_adjusted_y(dragged, 0.01, true, false),
            -0.003,
            "vanilla snaps the narrow falling-water band under reduced effective gravity"
        );
        assert_eq!(
            water_falling_adjusted_y(0.0, GRAVITY, false, false),
            -GRAVITY / 16.0
        );
        assert_eq!(
            water_falling_adjusted_y(dragged, GRAVITY, true, true),
            dragged,
            "sprint-swimming suppresses water gravity entirely"
        );
    }

    #[test]
    fn swim_sprint_uses_water_specific_stop_predicate() {
        let mut player = LocalPlayer::new();
        player.set_sprinting(true);
        player.swimming = true;
        player.in_water = true;
        player.food = 20;
        player.horizontal_collision = true;
        player.minor_horizontal_collision = false;

        let released = InputState::released();
        player.on_ground = true;
        update_sprint_state(&mut player, &released, false, false, None);
        assert!(
            player.sprinting,
            "vanilla swim sprint ignores hard-wall collision and may persist without forward input on ground"
        );

        player.on_ground = false;
        update_sprint_state(&mut player, &released, false, false, None);
        assert!(
            !player.sprinting,
            "airborne swim sprint stops when forward input is lost"
        );

        let mut descending = InputState::released();
        descending.set_key_pressed_for_test(KeyCode::ShiftLeft, true);
        player.set_sprinting(true);
        update_sprint_state(&mut player, &descending, false, false, None);
        assert!(
            player.sprinting,
            "descending is the vanilla exception to the no-forward swim-sprint stop"
        );
    }

    #[test]
    fn sprint_window_uses_previous_shift_and_current_backward_like_vanilla() {
        let mut player = LocalPlayer::new();
        player.food = 20;
        player.sprint_toggle_timer = 4;
        player.was_shift_pressed = true;

        let mut forward = InputState::released();
        forward.set_key_pressed_for_test(KeyCode::KeyW, true);
        update_sprint_state(&mut player, &forward, true, false, None);
        assert_eq!(
            player.sprint_toggle_timer, DEFAULT_SPRINT_WINDOW,
            "previous shift clears the old window before the new forward edge arms a fresh one"
        );
        assert!(!player.sprinting);

        player.sprint_toggle_timer = 4;
        player.was_shift_pressed = false;
        player.was_forward_pressed = true;
        let mut backward = InputState::released();
        backward.set_key_pressed_for_test(KeyCode::KeyS, true);
        update_sprint_state(&mut player, &backward, false, false, None);
        assert_eq!(player.sprint_toggle_timer, 0);
    }

    #[test]
    fn item_slowdown_blocks_start_but_does_not_cancel_existing_sprint() {
        let mut input = InputState::released();
        input.set_key_pressed_for_test(KeyCode::KeyW, true);
        input.set_key_pressed_for_test(KeyCode::ControlLeft, true);

        let mut player = LocalPlayer::new();
        player.food = 20;
        update_sprint_state(&mut player, &input, true, true, None);
        assert!(!player.sprinting, "item slowdown blocks canStartSprinting");

        player.set_sprinting(true);
        player.was_forward_pressed = true;
        update_sprint_state(&mut player, &input, true, true, None);
        assert!(
            player.sprinting,
            "vanilla shouldStopRunSprinting does not cancel an already-active sprint solely for item slowdown"
        );
    }

    #[test]
    fn shallow_water_stops_existing_run_sprint_even_while_sprint_key_is_held() {
        let mut input = InputState::released();
        input.set_key_pressed_for_test(KeyCode::KeyW, true);
        input.set_key_pressed_for_test(KeyCode::ControlLeft, true);

        let mut player = LocalPlayer::new();
        player.set_sprinting(true);
        player.swimming = false;
        player.in_water = true;
        player.under_water = false;
        player.food = 20;

        update_sprint_state(&mut player, &input, true, false, None);

        assert!(
            !player.sprinting,
            "vanilla shouldStopRunSprinting cancels sprint in shallow water even while Sprint remains held"
        );
    }

    #[test]
    fn previous_hard_wall_collision_stops_run_sprint_but_minor_collision_does_not() {
        let input = InputState::released();
        let mut player = LocalPlayer::new();
        player.set_sprinting(true);
        player.was_forward_pressed = true;
        player.horizontal_collision = true;
        player.minor_horizontal_collision = false;

        update_sprint_state(&mut player, &input, true, false, None);
        assert!(
            !player.sprinting,
            "vanilla shouldStopRunSprinting consumes the prior hard wall collision"
        );

        player.set_sprinting(true);
        player.minor_horizontal_collision = true;
        update_sprint_state(&mut player, &input, true, false, None);
        assert!(
            player.sprinting,
            "minorHorizontalCollision is the vanilla wall-sprint exemption"
        );
    }

    #[test]
    fn gamepad_horizontal_axis_matches_vanilla_strafe_sign() {
        let analog = input::gamepad_movement_axes(glam::vec2(-1.0, 0.0));
        assert_eq!(analog, glam::vec2(1.0, 0.0));
        let (sin, cos) = vanilla_yaw_sin_cos(0.0);
        let (dx, dz) = movement_delta(analog.y, analog.x, 1.0, sin, cos);
        assert_eq!((dx, dz), (1.0, 0.0));

        let analog = input::gamepad_movement_axes(glam::vec2(1.0, 0.0));
        assert_eq!(analog, glam::vec2(-1.0, 0.0));
        let (dx, dz) = movement_delta(analog.y, analog.x, 1.0, sin, cos);
        assert_eq!((dx, dz), (-1.0, 0.0));

        assert_eq!(
            input::gamepad_movement_axes(glam::vec2(-0.6, 0.8)),
            glam::vec2(0.6, 0.8)
        );
    }

    /// A float direction that widens to just over unit length takes the
    /// normalize branch, where a reciprocal multiply lands one ULP off.
    #[test]
    fn over_unit_input_normalizes_like_vanilla() {
        let (sin, cos) = vanilla_yaw_sin_cos(0.0);
        let strafe = f32::from_bits(0x3f7ffb1c);
        let forward = f32::from_bits(0x3c4829d1);
        let (dx, dz) = movement_delta(forward, strafe, 1.0, sin, cos);
        assert_eq!(dx.to_bits(), 0x3fefff637d23f861);
        assert_eq!(dz.to_bits(), 0x3f89053a1dc39789);
    }

    #[test]
    fn vanilla_mth_trig_and_movement_rotation_match_java_bits() {
        let (sin, cos) = vanilla_yaw_sin_cos(30.0);
        assert_eq!(sin.to_bits(), 0x3efffc5f);
        assert_eq!(cos.to_bits(), 0x3f5db4e3);

        let (sin, cos) = vanilla_yaw_sin_cos(45.0);
        assert_eq!(sin.to_bits(), 0x3f3504f3);
        assert_eq!(cos.to_bits(), 0x3f3504f3);

        let forward = f32::from_bits(0x3f3504f2);
        let (dx, dz) = movement_delta(
            forward,
            0.0,
            speed_with_sprint(MOVEMENT_SPEED_ATTRIBUTE, false),
            sin,
            cos,
        );
        assert_eq!(dx.to_bits(), 0xbfa999996d18578d);
        assert_eq!(dz.to_bits(), 0x3fa999996d18578d);

        assert_eq!(vanilla_look_y(30.0).to_bits(), 0xbfdfff8be0000000);
    }

    #[test]
    fn sleeping_player_is_immobile_without_freezing_travel() {
        let mut player = LocalPlayer::new();
        player.sleeping_pos = Some(crate::position::BlockPos::new(0, 64, 0));

        let mut forward = 0.75;
        let mut strafe = -0.25;
        let mut jumping = true;
        apply_living_immobility(&player, &mut forward, &mut strafe, &mut jumping);
        assert_eq!((forward, strafe, jumping), (0.0, 0.0, false));

        player.position = dvec3(0.0, 80.0, 0.0).into();
        player.velocity = Velocity::new(0.25, 0.0, -0.1);
        let chunks = ChunkStore::new(2);
        tick(
            &mut player,
            &InputState::released(),
            test_world(&chunks, &BlockEntityAnimStore::default()),
            &BlockTags::default(),
            1.0,
            false,
            None,
        );
        assert!(player.position.x > 0.0);
        assert!(player.position.z < 0.0);
        assert!(player.position.y <= 80.0);
    }

    #[test]
    fn dead_player_keeps_zero_input_air_travel() {
        let mut player = LocalPlayer::new();
        player.position = dvec3(0.0, 80.0, 0.0).into();
        player.velocity = crate::entity::components::Velocity::new(0.25, 0.0, -0.1);
        player.set_sprinting(true);
        player.crouching = true;
        player.eye_height = 1.27;
        player.prev_eye_height = 1.27;
        let chunks = ChunkStore::new(2);
        let block_entity_anim = BlockEntityAnimStore::default();

        player.death_time = 1;
        let starting_height = player.height();
        tick_dead(
            &mut player,
            test_world(&chunks, &block_entity_anim),
            &BlockTags::default(),
            false,
            false,
        );

        assert_eq!(
            starting_height, CROUCH_HEIGHT,
            "death must begin from the player's existing ordinary pose"
        );

        assert!(
            !player.crouching,
            "the first dead tick must end by selecting the neutral-input pose"
        );
        assert_eq!(
            player.eye_height, 1.27,
            "the first dead tick must still use the pre-tick crouching eye height"
        );
        player.death_time = 2;
        tick_dead(
            &mut player,
            test_world(&chunks, &block_entity_anim),
            &BlockTags::default(),
            false,
            false,
        );
        assert!(
            player.eye_height > 1.27,
            "the next dead tick must smooth toward the neutral standing pose"
        );
        assert!(
            player.position.x > 0.0,
            "dead-player momentum must still move the corpse"
        );
        assert!(
            player.position.z < 0.0,
            "dead-player momentum must still move the corpse"
        );
        assert!(
            player.position.y <= 80.0,
            "dead-player travel must continue applying gravity"
        );
        assert!(
            player.velocity.y < 0.0,
            "dead-player travel must retain downward gravity/drag"
        );
        assert!(
            !player.sprinting,
            "immobile dead-player input must stop sprinting"
        );
    }

    #[test]
    fn forward_and_backward_cancel_the_forward_impulse() {
        let mut input = InputState::released();
        input.set_key_pressed_for_test(KeyCode::KeyW, true);
        assert!(has_forward_impulse(&input));
        input.set_key_pressed_for_test(KeyCode::KeyS, true);
        assert!(!has_forward_impulse(&input));
    }

    #[test]
    fn rebound_movement_replaces_defaults_and_cancels_forward_impulse() {
        let mut input = InputState::released();
        input.key_bindings.set(
            input::Action::Forward,
            vec![input::InputKey::Keyboard(KeyCode::KeyI)],
        );
        input.key_bindings.set(
            input::Action::Backward,
            vec![input::InputKey::Keyboard(KeyCode::KeyK)],
        );
        input.set_key_pressed_for_test(KeyCode::KeyW, true);
        assert_eq!(movement_input(&input, None, 1.0), (0.0, 0.0));

        input.set_key_pressed_for_test(KeyCode::KeyI, true);
        assert_eq!(movement_input(&input, None, 1.0), (INPUT_DAMPING, 0.0));
        assert!(has_forward_impulse(&input));
        input.set_key_pressed_for_test(KeyCode::KeyK, true);
        assert_eq!(movement_input(&input, None, 1.0), (0.0, 0.0));
        assert!(!has_forward_impulse(&input));

        let mut player = LocalPlayer::new();
        player.sprint_toggle_timer = 4;
        player.was_forward_pressed = true;
        update_sprint_state(&mut player, &input, false, false, None);
        assert_eq!(player.sprint_toggle_timer, 0);
    }

    #[test]
    fn flight_toggle_off_the_ground_skips_the_living_jump() {
        let chunks = ChunkStore::with_origin_chunk();
        chunks.set_block_state(
            8,
            63,
            8,
            BlockStateTable::native().find_state("stone", &[]),
            BlockStateTable::native(),
        );
        let mut player = LocalPlayer::new();
        player.position = dvec3(8.5, 64.0, 8.5).into();
        player.on_ground = true;
        player.may_fly = true;
        player.jump_trigger_time = 5;
        let mut input = InputState::released();
        input.set_key_pressed_for_test(KeyCode::Space, true);

        tick(
            &mut player,
            &input,
            test_world(&chunks, &BlockEntityAnimStore::default()),
            &BlockTags::default(),
            1.0,
            false,
            None,
        );
        assert!(player.flying);
        assert_eq!(
            player.no_jump_delay, 0,
            "flying players skip the jump block"
        );
    }

    #[test]
    fn flying_through_water_uses_air_travel() {
        let chunks = ChunkStore::with_origin_chunk();
        chunks.set_block_state(
            8,
            64,
            8,
            BlockStateTable::native().find_state("water", &[]),
            BlockStateTable::native(),
        );
        let mut player = LocalPlayer::new();
        player.position = dvec3(8.5, 64.1, 8.5).into();
        player.may_fly = true;
        player.flying = true;
        player.velocity = Velocity::new(0.1, 0.0, 0.0);

        tick(
            &mut player,
            &InputState::released(),
            test_world(&chunks, &BlockEntityAnimStore::default()),
            &BlockTags::default(),
            1.0,
            false,
            None,
        );
        assert!(player.in_water);
        assert_eq!(player.velocity.x, 0.1 * f64::from(HORIZONTAL_DRAG));
    }

    #[test]
    fn flying_ignores_the_block_speed_factor() {
        let chunks = ChunkStore::with_origin_chunk();
        chunks.set_block_state(
            8,
            64,
            8,
            BlockStateTable::native().find_state("soul_sand", &[]),
            BlockStateTable::native(),
        );
        let mut player = LocalPlayer::new();
        player.position = dvec3(8.5, 65.0, 8.5).into();
        assert_eq!(
            block_speed_factor(
                &player,
                CollisionWorld::new(&chunks, BlockStateTable::native())
            ),
            0.4
        );
        player.flying = true;
        assert_eq!(
            block_speed_factor(
                &player,
                CollisionWorld::new(&chunks, BlockStateTable::native())
            ),
            1.0
        );
    }

    #[test]
    fn piston_movement_caps_at_0_51_per_axis_per_tick() {
        let (mut moved, mut at) = ([0.0; 3], 0);
        let mut push = |x, y, tick| {
            let delta = limit_piston_movement(&mut moved, &mut at, dvec3(x, y, 0.0), tick);
            (delta.x, delta.y)
        };
        assert_eq!(push(0.0, 0.3, 7), (0.0, 0.3));
        assert!((push(0.0, 0.3, 7).1 - 0.21).abs() < 1e-12);
        assert_eq!(push(0.0, 0.3, 7), (0.0, 0.0));
        // A new tick starts the budget over.
        assert_eq!(push(0.0, 0.3, 8), (0.0, 0.3));
        // Only the first non-zero axis moves.
        assert_eq!(push(0.2, 0.2, 9), (0.2, 0.0));
    }

    #[test]
    fn piston_movement_area_and_overlap_match_vanilla() {
        let block = Aabb::block(0, 0, 0);
        let up = movement_area(&block, Direction::Up, 0.5);
        assert_eq!(
            (up.min, up.max),
            (dvec3(0.0, 1.0, 0.0), dvec3(1.0, 1.5, 1.0))
        );
        let west = movement_area(&block, Direction::West, 0.5);
        assert_eq!(
            (west.min, west.max),
            (dvec3(-0.5, 0.0, 0.0), dvec3(0.0, 1.0, 1.0))
        );
        let entity = Aabb::new(dvec3(0.2, 1.2, 0.2), dvec3(0.8, 3.0, 0.8));
        assert!((piston_movement(&up, Direction::Up, &entity) - 0.3).abs() < 1e-12);
    }

    /// The player's y after a stone rising out of (8, 64, 8) moves from
    /// half to fully out, with them standing on its top face.
    fn y_after_rising_stone(game_mode: u8) -> f64 {
        let chunks = ChunkStore::new(2);
        let anim = BlockEntityAnimStore::default();
        let pos = BlockPos::new(8, 64, 8);
        let stone = BlockStateTable::native().find_state("stone", &[]);
        let mut piston = MovingPiston::new(stone, Direction::Up, true, false);
        piston.progress = 0.5;
        let mut player = LocalPlayer::new();
        player.game_mode = game_mode;
        player.position = dvec3(8.5, 64.5, 8.5).into();
        player.on_ground = true;
        let place = Place {
            world: test_world(&chunks, &anim),
            fast_lava: false,
        };
        push_by_moving_piston(&mut player, place, pos, &piston, 1.0, 1);
        player.position.y
    }

    #[test]
    fn an_extending_piston_lifts_the_player_standing_on_it() {
        let y = y_after_rising_stone(0);
        assert!((y - 65.01).abs() < 1e-9, "{y}");
    }

    #[test]
    fn pistons_leave_spectators_alone() {
        assert_eq!(y_after_rising_stone(3), 64.5);
    }
}
