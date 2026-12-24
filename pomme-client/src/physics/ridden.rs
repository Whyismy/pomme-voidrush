//! A mount driven by its rider's client, as vanilla's is: the mount is
//! `isLocalInstanceAuthoritative` for the player in its saddle, so the server
//! stops moving it and waits for the client's `move_vehicle`.
//! `LivingEntity.travelRidden` and the travelling under it, with what each
//! mount makes of its rider's keys: the horse family, camels, pigs and
//! striders led by a stick, happy ghasts in harness and nautiluses.

use azalea_registry::builtin::{EntityKind, ItemKind};
use glam::DVec3;

use crate::attribute::AttributeKind;
use crate::entity::components::LookDirection;
use crate::entity::{LivingEntity, is_equine, is_llama, wrap_degrees};
use crate::mob_effect::ActiveMobEffects;
use crate::physics::collision::CollisionWorld;
use crate::physics::movement::{DEG_TO_RAD, look_angle, mth_cos, mth_sin, vanilla_yaw_sin_cos};
use crate::physics::vehicle::{
    Body, Contact, Falls, Glide, Place, Pose, Traits, relative_push, turned,
};
use crate::world::block::{BlockTags, FluidKind};

/// `AbstractHorse.standIfPossible`: how long a horse rears.
const REAR_TICKS: i32 = 20;
/// `Camel.DASH_COOLDOWN_TICKS` and `AbstractNautilus`' own.
const CAMEL_DASH_COOLDOWN: i32 = 55;
const NAUTILUS_DASH_COOLDOWN: i32 = 40;
/// How long a camel takes to sit down and to stand up.
const CAMEL_SITS_DOWN: i64 = 40;
const CAMEL_STANDS_UP: i64 = 52;
/// How much lower a sitting camel is (`Camel.SITTING_HEIGHT_DIFFERENCE`).
pub const CAMEL_SITTING_DROP: f32 = 1.43;
/// `Pose.SITTING`'s id.
pub const POSE_SITTING: u32 = 10;
/// `LivingEntity.getFluidJumpThreshold` of everything ridden, whose eyes are
/// all higher than that.
const FLUID_JUMP_THRESHOLD: f64 = 0.4;

/// What a mount keeps between ticks beside its place and speed, whoever
/// drives it.
#[derive(Default)]
pub struct Mount {
    contact: Contact,
    /// `playerJumpPendingScale`: the charged jump its rider let go of, spent
    /// when the mount can leave the ground.
    jump_pending: f32,
    /// `standCounter`: ticks left of rearing.
    stand_counter: i32,
    allow_stand_sliding: bool,
    /// `dashCooldown` and the `DASH` flag, of a camel or a nautilus.
    dash_cooldown: i32,
    dashing: bool,
    /// `Camel.LAST_POSE_CHANGE_TICK`: below zero while it sits.
    pose_changed: i64,
    /// `ItemBasedSteering`: a pig's or strider's burst of speed.
    boosting: bool,
    boost_time: i32,
    boost_total: i32,
    /// `Strider.DATA_SUFFOCATING`: out of the lava and cold.
    cold: bool,
    /// `HappyGhast.STAYS_STILL`.
    stays_still: bool,
    /// The effects the server tells the mount's riders of.
    pub effects: ActiveMobEffects,
    /// The way to where the server put it while its rider drives.
    pub glide: Glide,
}

/// The mount's own synched data, by what it sets.
#[derive(Clone, Copy, Debug)]
pub enum MountData {
    Dash(bool),
    PoseChanged(i64),
    Boost(i32),
    Cold(bool),
    StaysStill(bool),
}

/// The rider as its mount finds it: the keys after the last tick and the
/// look of this one.
#[derive(Clone, Copy, Debug)]
pub struct Rider {
    pub look: LookDirection,
    /// `zza` and `xxa`.
    pub forward: f32,
    pub strafe: f32,
    pub jumping: bool,
    pub sprinting: bool,
}

/// Where and when a mount is ridden.
#[derive(Clone, Copy)]
pub struct Ride<'a> {
    pub place: Place<'a>,
    pub tags: &'a BlockTags,
    pub game_time: i64,
    /// It sits in a boat that isn't under water.
    pub afloat: bool,
}

pub fn is_camel(kind: EntityKind) -> bool {
    matches!(kind, EntityKind::Camel | EntityKind::CamelHusk)
}

pub fn is_nautilus(kind: EntityKind) -> bool {
    matches!(kind, EntityKind::Nautilus | EntityKind::ZombieNautilus)
}

/// `EntityTypeTags.CAN_FLOAT_WHILE_RIDDEN`.
fn floats_while_ridden(kind: EntityKind) -> bool {
    is_camel(kind)
        || matches!(
            kind,
            EntityKind::Horse | EntityKind::ZombieHorse | EntityKind::Mule | EntityKind::Donkey
        )
}

/// Vanilla `AbstractHorse.getPlayerJumpPendingScale`: the jump bar's charge
/// (0 to 100) as the jump's strength.
pub fn jump_pending_scale(amount: i32) -> f32 {
    if amount >= 90 {
        1.0
    } else {
        0.4 + 0.4 * amount.max(0) as f32 / 90.0
    }
}

/// `getControllingPassenger` for a player who sits first on `mount` and
/// holds `held`: whether the mount goes where they want.
pub fn obeys(mount: &LivingEntity, held: [Option<ItemKind>; 2]) -> bool {
    use azalea_inventory::components::EquipmentSlot;
    let saddled = mount.equipment(EquipmentSlot::Saddle).is_some();
    match mount.entity_type {
        EntityKind::Pig => saddled && held.contains(&Some(ItemKind::CarrotOnAStick)),
        EntityKind::Strider => saddled && held.contains(&Some(ItemKind::WarpedFungusOnAStick)),
        EntityKind::HappyGhast => {
            mount.equipment(EquipmentSlot::Body).is_some() && !mount.mount.stays_still
        }
        kind => saddled && (is_equine(&kind) || is_camel(kind) || is_nautilus(kind)),
    }
}

impl Mount {
    /// `onSyncedDataUpdated` for what the server says of the mount.
    /// `spawning` data comes before its first tick.
    pub fn sync(&mut self, kind: EntityKind, data: MountData, spawning: bool) {
        match data {
            MountData::Dash(dashing) => {
                self.dashing = dashing;
                if !spawning && self.dash_cooldown == 0 {
                    self.dash_cooldown = if is_camel(kind) {
                        CAMEL_DASH_COOLDOWN
                    } else {
                        NAUTILUS_DASH_COOLDOWN
                    };
                }
            }
            MountData::PoseChanged(tick) => self.pose_changed = tick,
            MountData::Boost(total) => {
                self.boost_total = total;
                self.boosting = true;
                self.boost_time = 0;
            }
            MountData::Cold(cold) => self.cold = cold,
            MountData::StaysStill(still) => self.stays_still = still,
        }
    }

    /// `Camel.isCamelSitting`.
    fn sits(&self) -> bool {
        self.pose_changed < 0
    }

    /// `Camel.getPoseTime`.
    fn pose_time(&self, game_time: i64) -> i64 {
        game_time - self.pose_changed.abs()
    }

    /// `Camel.isInPoseTransition`.
    fn changes_pose(&self, game_time: i64) -> bool {
        let takes = if self.sits() {
            CAMEL_SITS_DOWN
        } else {
            CAMEL_STANDS_UP
        };
        self.pose_time(game_time) < takes
    }

    /// `Camel.refuseToMove`.
    fn refuses(&self, game_time: i64) -> bool {
        self.sits() || self.changes_pose(game_time)
    }

    /// `ItemBasedSteering.tickBoost`.
    fn tick_boost(&mut self) {
        if self.boosting {
            if self.boost_time > self.boost_total {
                self.boosting = false;
            }
            self.boost_time += 1;
        }
    }

    /// `ItemBasedSteering.boostFactor`.
    fn boost_factor(&self) -> f32 {
        if self.boosting {
            let way = self.boost_time as f32 / self.boost_total as f32;
            1.0 + 1.15 * mth_sin(way * std::f32::consts::PI)
        } else {
            1.0
        }
    }
}

/// The end of `AbstractHorse.tick`, `Camel.tick` and
/// `AbstractNautilus.tick`: what counts down however the mount moves.
pub fn count_down(mount: &mut LivingEntity) {
    let kind = mount.entity_type;
    let state = &mut mount.mount;
    if state.stand_counter > 0 {
        state.stand_counter -= 1;
        // `clearStanding`.
        mount.is_standing &= state.stand_counter > 0;
    }
    state.allow_stand_sliding &= mount.is_standing;
    let settled = if is_camel(kind) {
        let wet = state.contact.in_water || state.contact.lava_height > 0.0;
        state.dash_cooldown < 50 && (mount.on_ground || wet || mount.vehicle.is_some())
    } else {
        state.dash_cooldown < 35
    };
    state.dashing &= !settled;
    state.dash_cooldown = (state.dash_cooldown - 1).max(0);
}

/// `jumpableVehicle() != null && getJumpCooldown() == 0`: whether the
/// mount's rider charges a jump with the jump key. The mount is known to
/// obey them.
pub fn charges_jump(mount: &LivingEntity, game_time: i64) -> bool {
    can_jump(mount, game_time) && mount.mount.dash_cooldown == 0
}

/// `PlayerRideableJumping.canJump` for a mount that obeys its rider: whether
/// the jump bar shows.
pub fn can_jump(mount: &LivingEntity, game_time: i64) -> bool {
    let kind = mount.entity_type;
    is_equine(&kind) || is_nautilus(kind) || is_camel(kind) && !mount.mount.refuses(game_time)
}

/// `onPlayerJump`: the rider let go of the jump key with the bar at
/// `amount`.
pub fn on_player_jump(mount: &mut LivingEntity, amount: i32) {
    let kind = mount.entity_type;
    let state = &mut mount.mount;
    if !is_equine(&kind) && state.dash_cooldown > 0 || is_camel(kind) && !mount.on_ground {
        return;
    }
    if amount >= 0 && is_equine(&kind) {
        state.allow_stand_sliding = true;
        // `standIfPossible`, which a mob without AI doesn't.
        if !mount.no_ai {
            mount.is_eating = false;
            mount.is_standing = true;
            state.stand_counter = REAR_TICKS;
        }
    }
    state.jump_pending = jump_pending_scale(amount);
}

/// An attribute's value, or what the mount's kind starts with.
fn attribute(mount: &LivingEntity, kind: AttributeKind) -> f64 {
    let default = match (kind, mount.entity_type) {
        (AttributeKind::MovementSpeed, EntityKind::Pig) => 0.25,
        (AttributeKind::MovementSpeed, EntityKind::Strider) => f64::from(0.175_f32),
        (AttributeKind::MovementSpeed, EntityKind::Nautilus) => 1.0,
        (AttributeKind::MovementSpeed, EntityKind::ZombieNautilus) => f64::from(1.1_f32),
        (AttributeKind::MovementSpeed, EntityKind::SkeletonHorse) => f64::from(0.2_f32),
        (AttributeKind::MovementSpeed, k) if is_camel(k) => f64::from(0.09_f32),
        (AttributeKind::MovementSpeed, _) => f64::from(0.225_f32),
        (AttributeKind::JumpStrength, k) if is_equine(&k) => 0.7,
        (AttributeKind::JumpStrength, _) => f64::from(0.42_f32),
        (AttributeKind::StepHeight, k) if is_camel(k) => 1.5,
        (AttributeKind::StepHeight, k) if is_equine(&k) => 1.0,
        (AttributeKind::StepHeight, _) => 0.6,
        (AttributeKind::FlyingSpeed, _) => 0.05,
        (AttributeKind::Gravity, _) => 0.08,
        _ => 0.0,
    };
    mount.attributes.value(kind).unwrap_or(default)
}

fn traits(mount: &LivingEntity) -> Traits {
    let kind = mount.entity_type;
    Traits {
        falls: if kind == EntityKind::HappyGhast {
            Falls::Never
        } else {
            Falls::Living
        },
        // `maxUpStep` under a player's hand.
        step: (attribute(mount, AttributeKind::StepHeight) as f32).max(1.0),
        drifts: !is_nautilus(kind),
        efficiency: attribute(mount, AttributeKind::MovementEfficiency) as f32,
        weaving: mount.mount.effects.has("weaving"),
        stands_on_lava: kind == EntityKind::Strider,
    }
}

/// One tick of the mount under its rider: `LivingEntity.tick` as far as it
/// moves the mount, then what the mount's own kind adds.
pub fn tick(mount: &mut LivingEntity, rider: &Rider, ride: Ride<'_>) {
    mount.prev_position = mount.position;
    mount.prev_look_dir = mount.look_dir;
    mount.prev_body_y_rot_deg = mount.body_y_rot_deg;
    mount.prev_head_y_rot_deg = mount.head_y_rot_deg;
    mount.mount.effects.tick();

    let kind = mount.entity_type;
    let place = ride.place;
    let world = place.world;
    let mut body = Body::new(
        *mount.position,
        mount.velocity,
        mount.on_ground,
        crate::entity::living_entity_dimensions(mount),
        traits(mount),
        std::mem::take(&mut mount.mount.contact),
    );
    if kind == EntityKind::Strider && !mount.no_ai {
        warm_up(mount, &body, ride);
    }

    body.touch_fluids(place, ride.afloat);
    body.position = glide(mount, &body, world);
    // `aiStep` drops what's too small to see.
    for v in [
        &mut body.velocity.x,
        &mut body.velocity.y,
        &mut body.velocity.z,
    ] {
        if v.abs() < 0.003 {
            *v = 0.0;
        }
    }
    if mount.health > 0.0 {
        let input = ridden_input(mount, rider, ride.game_time);
        tick_ridden(mount, &mut body, rider, input, place, ride.game_time);
        let speed = ridden_speed(mount, rider, &body);
        travel(mount, &mut body, input, speed, ride);
    } else if !mount.no_ai {
        travel(mount, &mut body, DVec3::ZERO, 0.0, ride);
    }
    body.apply_block_effects(world);

    if kind == EntityKind::Strider && body.in_lava() {
        float_strider(&mut body, place);
    }
    mount.position = body.position.into();
    mount.velocity = body.velocity;
    mount.on_ground = body.on_ground;
    mount.mount.contact = body.contact;
    count_down(mount);
    if is_camel(kind) && mount.mount.sits() && mount.mount.contact.in_water {
        // `standUpInstantly`.
        mount.pose = 0;
        mount.mount.pose_changed = (ride.game_time - CAMEL_STANDS_UP - 1).max(0);
    }
}

/// The head of `Strider.tick`: out of the lava it shivers, and is slower.
fn warm_up(mount: &mut LivingEntity, body: &Body, ride: Ride<'_>) {
    let world = ride.place.world;
    let warm = |state| {
        ride.tags.contains(
            "minecraft:strider_warm_blocks",
            world.block_state_table.block_state_data(state).id(),
        )
    };
    let at = body.block_position();
    let warm = warm(world.chunks.get_block_state(at.x, at.y, at.z))
        || warm(body.block_stood_on(world))
        || body.in_lava();
    mount.mount.cold = !warm;
    mount.attributes.set_modifier(
        AttributeKind::MovementSpeed,
        crate::attribute::AttributeModifier {
            id: "minecraft:suffocating".to_owned(),
            amount: f64::from(-0.34_f32),
            operation: crate::attribute::AttributeModifierOperation::MultipliedBase,
        },
        !warm,
    );
}

/// This client moves the mount from now on: it still gets to where the server
/// was moving it.
pub fn take_over(mount: &mut LivingEntity) {
    if let Some((position, look, steps)) = mount.take_interpolation() {
        let from = Pose {
            position: *mount.position,
            y_rot: mount.look_dir.y_rot_deg(),
            x_rot: mount.look_dir.x_rot_deg(),
        };
        let to = Pose {
            position,
            y_rot: look.y_rot_deg(),
            x_rot: look.x_rot_deg(),
        };
        mount.mount.glide.begin(from, to, steps);
    }
}

/// `HappyGhast.canBeCollidedWith`: whether the ghast is in the way of `mover`,
/// if that is a mob.
pub fn blocks_way(ghast: &LivingEntity, mover: Option<&LivingEntity>) -> bool {
    let kin = mover.is_some_and(|e| e.entity_type == EntityKind::HappyGhast);
    !ghast.is_baby && (kin && !ghast.passengers.is_empty() || ghast.mount.stays_still)
}

/// What is left of the way to where the server last put the mount.
fn glide(mount: &mut LivingEntity, body: &Body, world: CollisionWorld<'_>) -> DVec3 {
    let at = Pose {
        position: body.position,
        y_rot: mount.look_dir.y_rot_deg(),
        x_rot: mount.look_dir.x_rot_deg(),
    };
    let now = mount.mount.glide.step(at, body.dims, world);
    mount.look_dir = LookDirection::new(now.y_rot, now.x_rot);
    now.position
}

/// Each mount's `getRiddenInput`: what its rider's keys ask of it, as left,
/// up and forward.
fn ridden_input(mount: &LivingEntity, rider: &Rider, game_time: i64) -> DVec3 {
    let kind = mount.entity_type;
    match kind {
        EntityKind::Pig | EntityKind::Strider => DVec3::Z,
        EntityKind::HappyGhast => {
            let mut input = look_input(rider);
            if rider.jumping {
                input.y = f64::from(input.y as f32 + 0.5);
            }
            input * (f64::from(3.9_f32) * attribute(mount, AttributeKind::FlyingSpeed))
        }
        k if is_nautilus(k) => look_input(rider),
        k if is_camel(k) && mount.mount.refuses(game_time) => DVec3::ZERO,
        _ => {
            // `AbstractHorse`: held still while it rears of its own accord.
            if mount.on_ground
                && mount.mount.jump_pending == 0.0
                && mount.is_standing
                && !mount.mount.allow_stand_sliding
            {
                return DVec3::ZERO;
            }
            let back = if rider.forward <= 0.0 { 0.25 } else { 1.0 };
            DVec3::new(
                f64::from(rider.strafe * 0.5),
                0.0,
                f64::from(rider.forward * back),
            )
        }
    }
}

/// `HappyGhast.getRiddenInput` and `AbstractNautilus.getRiddenInput`:
/// forward is where the rider looks, back the other way at half the pace.
fn look_input(rider: &Rider) -> DVec3 {
    let (mut up, mut forward) = (0.0, 0.0);
    if rider.forward != 0.0 {
        let angle = rider.look.x_rot_deg() * DEG_TO_RAD;
        forward = mth_cos(angle);
        up = -mth_sin(angle);
        if rider.forward < 0.0 {
            forward *= -0.5;
            up *= -0.5;
        }
    }
    DVec3::new(f64::from(rider.strafe), f64::from(up), f64::from(forward))
}

/// Each mount's `tickRidden`: it turns with its rider, and jumps or dashes
/// if they let go of the jump key.
fn tick_ridden(
    mount: &mut LivingEntity,
    body: &mut Body,
    rider: &Rider,
    input: DVec3,
    place: Place<'_>,
    game_time: i64,
) {
    let kind = mount.entity_type;
    let (rider_y, rider_x) = (rider.look.y_rot_deg(), rider.look.x_rot_deg());
    let y_rot = mount.look_dir.y_rot_deg();
    let look = match kind {
        // They turn after their rider, not with them.
        EntityKind::HappyGhast => {
            LookDirection::new(y_rot + wrap_degrees(rider_y - y_rot) * 0.08, rider_x * 0.5)
        }
        k if is_nautilus(k) => {
            LookDirection::new(y_rot + wrap_degrees(rider_y - y_rot) * 0.5, rider_x * 0.5)
        }
        k if is_camel(k) && mount.mount.refuses(game_time) => mount.look_dir,
        _ => LookDirection::new(rider_y, rider_x * 0.5),
    };
    mount.look_dir = look;
    mount.body_y_rot_deg = look.y_rot_deg();
    mount.head_y_rot_deg = look.y_rot_deg();
    if matches!(kind, EntityKind::Pig | EntityKind::Strider) {
        mount.mount.tick_boost();
        return;
    }

    if is_nautilus(kind) || body.on_ground {
        let scale = std::mem::take(&mut mount.mount.jump_pending);
        if scale > 0.0 {
            jump(mount, body, rider, input, scale, place);
        }
    }
    if is_camel(kind)
        && rider.forward > 0.0
        && mount.mount.sits()
        && !mount.mount.changes_pose(game_time)
    {
        // `Camel.standUp`.
        mount.pose = 0;
        mount.mount.pose_changed = game_time;
        body.dims = crate::entity::living_entity_dimensions(mount);
    }
}

/// `LivingEntity.getJumpPower(scale)`.
fn jump_power(mount: &LivingEntity, body: &Body, scale: f32, place: Place<'_>) -> f32 {
    let boost = mount
        .mount
        .effects
        .amplifier(crate::mob_effect::JUMP_BOOST)
        .map_or(0.0, |level| 0.1 * (level as f32 + 1.0));
    attribute(mount, AttributeKind::JumpStrength) as f32 * scale * body.jump_factor(place.world)
        + boost
}

/// Each mount's `executeRidersJump`.
fn jump(
    mount: &mut LivingEntity,
    body: &mut Body,
    rider: &Rider,
    input: DVec3,
    scale: f32,
    place: Place<'_>,
) {
    let kind = mount.entity_type;
    let speed = attribute(mount, AttributeKind::MovementSpeed);
    let factor = f64::from(body.speed_factor(place.world));
    if is_nautilus(kind) {
        let push = if body.contact.in_water { 1.2 } else { 0.5 } * scale;
        let look = look_angle(rider.look.x_rot_deg(), rider.look.y_rot_deg());
        body.velocity += look * (f64::from(push) * speed * factor);
        mount.mount.dash_cooldown = NAUTILUS_DASH_COOLDOWN;
        mount.mount.dashing = true;
    } else if is_camel(kind) {
        let power = f64::from(jump_power(mount, body, 1.0, place));
        let look = look_angle(mount.look_dir.x_rot_deg(), mount.look_dir.y_rot_deg());
        let ahead = DVec3::new(look.x, 0.0, look.z);
        let length = ahead.length();
        let ahead = if length < f64::from(1.0e-5_f32) {
            DVec3::ZERO
        } else {
            ahead / length
        };
        let mut push = ahead * (f64::from(22.2222 * scale) * speed * factor);
        push.y += f64::from(1.4285 * scale) * power;
        body.velocity += push;
        mount.mount.dash_cooldown = CAMEL_DASH_COOLDOWN;
        mount.mount.dashing = true;
    } else {
        body.velocity.y = f64::from(jump_power(mount, body, scale, place));
        if input.z > 0.0 {
            let (sin, cos) = vanilla_yaw_sin_cos(mount.look_dir.y_rot_deg());
            body.velocity.x += f64::from(-0.4 * sin * scale);
            body.velocity.z += f64::from(0.4 * cos * scale);
        }
    }
}

/// Each mount's `getRiddenSpeed`.
fn ridden_speed(mount: &LivingEntity, rider: &Rider, body: &Body) -> f32 {
    let speed = attribute(mount, AttributeKind::MovementSpeed);
    let boost = f64::from(mount.mount.boost_factor());
    match mount.entity_type {
        EntityKind::Pig => (speed * 0.225 * boost) as f32,
        EntityKind::Strider => {
            let pace = if mount.mount.cold { 0.35_f32 } else { 0.55 };
            (speed * f64::from(pace) * boost) as f32
        }
        k if is_nautilus(k) => {
            let pace = if body.contact.in_water { 0.0325 } else { 0.02 };
            pace * speed as f32
        }
        k if is_camel(k) && rider.sprinting && mount.mount.dash_cooldown == 0 => speed as f32 + 0.1,
        _ => speed as f32,
    }
}

/// `LivingEntity.getEffectiveGravity`.
fn effective_gravity(mount: &LivingEntity, velocity_y: f64) -> f64 {
    let gravity = attribute(mount, AttributeKind::Gravity);
    if velocity_y <= 0.0 && mount.mount.effects.has("slow_falling") {
        gravity.min(0.01)
    } else {
        gravity
    }
}

/// `LivingEntity.travel`, or the mount's own.
fn travel(mount: &LivingEntity, body: &mut Body, input: DVec3, speed: f32, ride: Ride<'_>) {
    let kind = mount.entity_type;
    let place = ride.place;
    let y_rot = mount.look_dir.y_rot_deg();
    if kind == EntityKind::HappyGhast {
        let pace = attribute(mount, AttributeKind::FlyingSpeed) as f32 * 5.0 / 3.0;
        let drag = if body.contact.in_water {
            f64::from(0.8_f32)
        } else if body.in_lava() {
            0.5
        } else {
            f64::from(0.91_f32)
        };
        body.velocity += relative_push(input, pace, y_rot);
        body.move_by_speed(place);
        body.velocity *= drag;
        return;
    }
    let mut input = input;
    if is_camel(kind) && mount.mount.refuses(ride.game_time) && body.on_ground {
        body.velocity.x = 0.0;
        body.velocity.z = 0.0;
        input.x = 0.0;
        input.z = 0.0;
    }
    let at = body.block_position();
    let stands = kind == EntityKind::Strider
        && place
            .world
            .block_state_table
            .block_state_data(place.world.chunks.get_block_state(at.x, at.y, at.z))
            .fluid()
            .kind
            == FluidKind::Lava;
    if !stands && body.contact.in_water {
        travel_in_water(mount, body, input, speed, ride);
    } else if !stands && body.in_lava() {
        travel_in_lava(mount, body, input, ride);
    } else {
        travel_in_air(mount, body, input, speed, ride);
    }
}

/// `LivingEntity.onClimbable`: horses, camels and ghasts never climb.
fn on_climbable(mount: &LivingEntity, body: &Body, ride: Ride<'_>) -> bool {
    let kind = mount.entity_type;
    if is_equine(&kind) || is_llama(kind) || is_camel(kind) {
        return false;
    }
    let table = ride.place.world.block_state_table;
    let at = body.block_position();
    let block = |y| {
        let state = ride.place.world.chunks.get_block_state(at.x, y, at.z);
        table.block_state_data(state)
    };
    let here = block(at.y);
    if ride.tags.contains("minecraft:climbable", here.id()) {
        return true;
    }
    let below = block(at.y - 1);
    here.id().ends_with("_trapdoor")
        && here.properties().get("open") == Some("true")
        && below.id() == "ladder"
        && here.properties().get("facing") == below.properties().get("facing")
}

/// `LivingEntity.travelInAir`.
// TODO: 26.2's `friction_modifier` and `air_drag_modifier` attributes.
fn travel_in_air(mount: &LivingEntity, body: &mut Body, input: DVec3, speed: f32, ride: Ride<'_>) {
    let place = ride.place;
    let grip = body.ground_friction(place.world);
    let drag = f64::from(grip * 0.91);
    // `getFrictionInfluencedSpeed`; in the air a mount under a player's hand
    // has a tenth of its speed (`getFlyingSpeed`).
    let accel = if body.on_ground {
        speed * (0.216_000_02 / (grip * grip * grip))
    } else {
        speed * 0.1
    };
    body.velocity += relative_push(input, accel, mount.look_dir.y_rot_deg());
    if on_climbable(mount, body, ride) {
        // `handleOnClimbable`.
        let most = f64::from(0.15_f32);
        body.contact.fall_distance = 0.0;
        body.velocity.x = body.velocity.x.clamp(-most, most);
        body.velocity.z = body.velocity.z.clamp(-most, most);
        body.velocity.y = body.velocity.y.max(-most);
    }
    body.move_by_speed(place);
    let mut y = body.velocity.y;
    if body.horizontal_collision && on_climbable(mount, body, ride) {
        y = 0.2;
    }
    y = match mount.mount.effects.amplifier(crate::mob_effect::LEVITATION) {
        Some(level) => y + (0.05 * f64::from(level + 1) - y) * 0.2,
        None => y - effective_gravity(mount, body.velocity.y),
    };
    body.velocity = DVec3::new(
        body.velocity.x * drag,
        y * f64::from(0.98_f32),
        body.velocity.z * drag,
    );
}

/// `LivingEntity.getFluidFallingAdjustedMovement`.
fn sink(velocity_y: f64, gravity: f64, falling: bool) -> f64 {
    if gravity == 0.0 {
        return velocity_y;
    }
    let sunk = velocity_y - gravity / 16.0;
    if falling && (velocity_y - 0.005).abs() >= 0.003 && sunk.abs() < 0.003 {
        -0.003
    } else {
        sunk
    }
}

/// `LivingEntity.jumpOutOfFluid`: a push at a bank low enough climbs it.
fn jump_out(body: &mut Body, from_y: f64, place: Place<'_>) {
    let v = body.velocity;
    let rise = v.y + f64::from(0.6_f32) - body.position.y + from_y;
    if body.horizontal_collision && body.is_free(place, DVec3::new(v.x, rise, v.z)) {
        body.velocity.y = f64::from(0.3_f32);
    }
}

/// `LivingEntity.travelInWater` and `floatInWaterWhileRidden`, or
/// `AbstractNautilus.travelInWater`.
fn travel_in_water(
    mount: &LivingEntity,
    body: &mut Body,
    input: DVec3,
    speed: f32,
    ride: Ride<'_>,
) {
    let kind = mount.entity_type;
    let y_rot = mount.look_dir.y_rot_deg();
    let place = ride.place;
    if is_nautilus(kind) {
        body.velocity += relative_push(input, speed, y_rot);
        body.move_by_speed(place);
        body.velocity *= 0.9;
        return;
    }
    let falling = body.velocity.y <= 0.0;
    let from_y = body.position.y;
    let gravity = effective_gravity(mount, body.velocity.y);
    let mut slow = if kind == EntityKind::SkeletonHorse {
        0.96_f32
    } else {
        0.8
    };
    let mut accel = 0.02_f32;
    let mut efficiency = attribute(mount, AttributeKind::WaterMovementEfficiency) as f32;
    if !body.on_ground {
        efficiency *= 0.5;
    }
    if efficiency > 0.0 {
        slow += (0.546_000_06 - slow) * efficiency;
        accel += (speed - accel) * efficiency;
    }
    if mount.mount.effects.has("dolphins_grace") {
        slow = 0.96;
    }
    body.velocity += relative_push(input, accel, y_rot);
    body.move_by_speed(place);
    if body.horizontal_collision && on_climbable(mount, body, ride) {
        body.velocity.y = 0.2;
    }
    body.velocity *= DVec3::new(f64::from(slow), f64::from(0.8_f32), f64::from(slow));
    body.velocity.y = sink(body.velocity.y, gravity, falling);
    jump_out(body, from_y, place);
    if floats_while_ridden(kind) && body.contact.water_height > FLUID_JUMP_THRESHOLD {
        body.velocity.y += f64::from(0.04_f32);
    }
}

/// `LivingEntity.travelInLava`.
// TODO: 26.3 floats in lava too (`floatInLiquidWhileRidden`).
fn travel_in_lava(mount: &LivingEntity, body: &mut Body, input: DVec3, ride: Ride<'_>) {
    let falling = body.velocity.y <= 0.0;
    let from_y = body.position.y;
    let gravity = effective_gravity(mount, body.velocity.y);
    body.velocity += relative_push(input, 0.02, mount.look_dir.y_rot_deg());
    body.move_by_speed(ride.place);
    if body.contact.lava_height <= FLUID_JUMP_THRESHOLD {
        body.velocity *= DVec3::new(0.5, f64::from(0.8_f32), 0.5);
        body.velocity.y = sink(body.velocity.y, gravity, falling);
    } else {
        body.velocity *= 0.5;
    }
    body.velocity.y -= gravity / 4.0;
    jump_out(body, from_y, ride.place);
}

/// `Strider.floatStrider`: up through the lava, and on it at the top.
fn float_strider(body: &mut Body, place: Place<'_>) {
    let at = body.block_position();
    let above = place.world.chunks.get_block_state(at.x, at.y + 1, at.z);
    let above = place
        .world
        .block_state_table
        .block_state_data(above)
        .fluid();
    if body.position.y > f64::from(at.y) + 0.5 - f64::from(1.0e-5_f32)
        && above.kind != FluidKind::Lava
    {
        body.on_ground = true;
    } else {
        body.velocity = body.velocity * 0.5 + DVec3::new(0.0, 0.05, 0.0);
    }
}

/// `getPassengerAttachmentPoint`: how far from the mount's place its rider
/// `index` of `riders` sits, an `animal` in a camel's second seat a little
/// further forward.
pub fn seat(
    mount: &LivingEntity,
    index: usize,
    riders: usize,
    animal: bool,
    game_time: i64,
) -> DVec3 {
    let kind = mount.entity_type;
    let y_rot = mount.look_dir.y_rot_deg();
    let size = crate::entity::entity_scale(mount) * if mount.is_baby { 0.5 } else { 1.0 };
    let height = crate::entity::passenger_attachment_height(mount);
    let point = match kind {
        EntityKind::HappyGhast => {
            // Its four seats, the last for whoever is over.
            let (x, z) = [(0.0, 1.7), (-1.7, 0.0), (0.0, -1.7), (1.7, 0.0)][index.min(3)];
            DVec3::new(x * f64::from(size), height, z * f64::from(size))
        }
        k if is_llama(k) => DVec3::new(0.0, height, -0.3 * f64::from(size)),
        k if is_camel(k) => {
            let mut ahead = if riders > 1 && index > 0 {
                -0.7
            } else {
                0.5_f32
            };
            if riders > 1 && animal {
                ahead += 0.2;
            }
            let up = camel_seat_height(mount, index == 0, size, game_time);
            DVec3::new(0.0, f64::from(up as f32), f64::from(ahead * size))
        }
        EntityKind::Strider => {
            // It rocks as it walks.
            let pace = mount.walk_anim_speed.min(0.25);
            let bob = 0.12 * mth_cos(mount.walk_anim_pos * 1.5) * 2.0 * pace;
            DVec3::new(0.0, height + f64::from(bob * size), 0.0)
        }
        _ => DVec3::new(0.0, height, 0.0),
    };
    let mut seat = turned(point, y_rot);
    if is_equine(&kind) {
        // A rearing horse tips its rider up and back.
        let rear = f64::from(mount.prev_stand_anim);
        let size = f64::from(size);
        seat += turned(
            DVec3::new(0.0, 0.15 * rear * size, -0.7 * rear * size),
            y_rot,
        );
    }
    seat
}

/// `Camel.getBodyAnchorAnimationYOffset`: the height of a camel's saddle as
/// it sits down and gets up, the front seat before the back one.
fn camel_seat_height(mount: &LivingEntity, front: bool, size: f32, game_time: i64) -> f64 {
    let state = &mount.mount;
    let dims = crate::entity::living_entity_dimensions(mount);
    let mut seat = f64::from(dims.height - 0.375 * size);
    let drop = size * CAMEL_SITTING_DROP;
    let folded = drop - size * 0.2;
    let sunk = drop - folded;
    let sits = state.sits();
    if state.changes_pose(game_time) {
        let (whole, first, share) = match (sits, front) {
            (true, true) => (CAMEL_SITS_DOWN, 28, 0.5),
            (true, false) => (CAMEL_SITS_DOWN, 28, 0.1),
            (false, true) => (CAMEL_STANDS_UP, 24, 0.6),
            (false, false) => (CAMEL_STANDS_UP, 32, 0.35_f32),
        };
        let time = (state.pose_time(game_time) as f32).clamp(0.0, whole as f32);
        let early = time < first as f32;
        let way = if early {
            time / first as f32
        } else {
            (time - first as f32) / (whole as i32 - first) as f32
        };
        let halfway = drop - share * folded;
        let (from, to) = match (sits, early) {
            (true, true) => (drop, halfway),
            (true, false) => (halfway, sunk),
            (false, true) => (sunk - drop, sunk - halfway),
            (false, false) => (sunk - halfway, 0.0),
        };
        seat += f64::from(from + way * (to - from));
    } else if sits {
        seat += f64::from(sunk);
    }
    seat
}

#[cfg(test)]
mod tests {
    use azalea_inventory::ItemStack;
    use azalea_inventory::components::EquipmentSlot;

    use super::*;
    use crate::entity::components::Position;
    use crate::world::block::BlockStateTable;
    use crate::world::chunk::ChunkStore;

    /// Riding straight on, looking south.
    fn ahead() -> Rider {
        Rider {
            look: LookDirection::default(),
            forward: 1.0,
            strafe: 0.0,
            jumping: false,
            sprinting: false,
        }
    }

    fn mount(kind: EntityKind) -> LivingEntity {
        let mut mount = LivingEntity::new(
            kind,
            Position::new(0.5, 80.0, 0.5),
            LookDirection::default(),
            uuid::Uuid::nil(),
        );
        mount.set_equipment(EquipmentSlot::Saddle, ItemStack::new(ItemKind::Saddle, 1));
        mount
    }

    /// A tick in empty air at `game_time`.
    fn ride(mount: &mut LivingEntity, rider: &Rider, game_time: i64) {
        let chunks = ChunkStore::new(2);
        let ride = Ride {
            place: Place {
                world: CollisionWorld::new(&chunks, BlockStateTable::native()),
                fast_lava: false,
            },
            tags: &BlockTags::default(),
            game_time,
            afloat: false,
        };
        tick(mount, rider, ride);
    }

    #[test]
    fn the_jump_bar_scales_the_jump() {
        assert_eq!(jump_pending_scale(100), 1.0);
        assert_eq!(jump_pending_scale(90), 1.0);
        assert!((jump_pending_scale(45) - 0.6).abs() < 1.0e-6);
        assert!((jump_pending_scale(-5) - 0.4).abs() < 1.0e-6);
    }

    #[test]
    fn a_ridden_horse_goes_where_its_rider_looks() {
        let mut horse = mount(EntityKind::Horse);
        let rider = Rider {
            look: LookDirection::new(90.0, 20.0),
            ..ahead()
        };
        for _ in 0..5 {
            ride(&mut horse, &rider, 0);
        }
        // Facing west, in the air: it drifts -x and falls.
        assert!(horse.position.x < 0.5 && horse.position.y < 80.0);
        assert_eq!(horse.body_y_rot_deg, 90.0);
        assert_eq!(horse.look_dir.x_rot_deg(), 10.0);
    }

    #[test]
    fn a_pig_follows_a_carrot_and_a_strider_a_fungus() {
        let carrot = [Some(ItemKind::CarrotOnAStick), None];
        let fungus = [None, Some(ItemKind::WarpedFungusOnAStick)];
        assert!(obeys(&mount(EntityKind::Pig), carrot));
        assert!(!obeys(&mount(EntityKind::Pig), fungus));
        assert!(obeys(&mount(EntityKind::Strider), fungus));
        assert!(!obeys(&mount(EntityKind::Strider), [None, None]));
        assert!(obeys(&mount(EntityKind::SkeletonHorse), [None, None]));
        assert!(!obeys(&mount(EntityKind::Llama), [None, None]));
    }

    #[test]
    fn a_ghast_flies_in_harness_unless_it_stays() {
        let mut ghast = mount(EntityKind::HappyGhast);
        assert!(!obeys(&ghast, [None, None]));
        let harness = ItemStack::new(ItemKind::WhiteHarness, 1);
        ghast.set_equipment(EquipmentSlot::Body, harness);
        assert!(obeys(&ghast, [None, None]));
        for _ in 0..20 {
            ride(&mut ghast, &ahead(), 0);
        }
        assert!(ghast.position.z > 0.5 && ghast.position.y == 80.0);
        let data = MountData::StaysStill(true);
        ghast.mount.sync(EntityKind::HappyGhast, data, false);
        assert!(!obeys(&ghast, [None, None]));
    }

    #[test]
    fn a_boost_swells_and_ends() {
        let mut pig = mount(EntityKind::Pig);
        pig.mount
            .sync(EntityKind::Pig, MountData::Boost(140), false);
        assert_eq!(pig.mount.boost_factor(), 1.0);
        for _ in 0..70 {
            pig.mount.tick_boost();
        }
        assert!((pig.mount.boost_factor() - 2.15).abs() < 1.0e-3);
        for _ in 0..72 {
            pig.mount.tick_boost();
        }
        assert_eq!(pig.mount.boost_factor(), 1.0);
    }

    #[test]
    fn a_sitting_camel_gets_up_before_it_walks() {
        let mut camel = mount(EntityKind::Camel);
        camel.pose = POSE_SITTING;
        let sat = MountData::PoseChanged(-100);
        camel.mount.sync(EntityKind::Camel, sat, true);
        assert!(!can_jump(&camel, 1000));
        ride(&mut camel, &ahead(), 1000);
        assert_eq!((camel.pose, camel.mount.pose_changed), (0, 1000));
        assert_eq!(camel.position.z, 0.5);
        assert!(!can_jump(&camel, 1000 + CAMEL_STANDS_UP - 1));
        assert!(can_jump(&camel, 1000 + CAMEL_STANDS_UP));
        ride(&mut camel, &ahead(), 1000 + CAMEL_STANDS_UP);
        assert!(camel.position.z > 0.5);
    }

    #[test]
    fn a_dash_waits_out_its_cooldown() {
        let mut nautilus = mount(EntityKind::Nautilus);
        on_player_jump(&mut nautilus, 100);
        ride(&mut nautilus, &ahead(), 0);
        // A pace of half its speed, which the drag of the air has slowed.
        assert!(nautilus.velocity.z > 0.4);
        assert!(can_jump(&nautilus, 0) && !charges_jump(&nautilus, 0));
        on_player_jump(&mut nautilus, 100);
        assert_eq!(nautilus.mount.jump_pending, 0.0);
        for _ in 0..NAUTILUS_DASH_COOLDOWN {
            ride(&mut nautilus, &ahead(), 0);
        }
        assert!(charges_jump(&nautilus, 0));
    }

    #[test]
    fn a_camel_seats_two() {
        let camel = mount(EntityKind::Camel);
        let alone = seat(&camel, 0, 1, false, 1000);
        let front = seat(&camel, 0, 2, false, 1000);
        let back = seat(&camel, 1, 2, false, 1000);
        assert_eq!(alone, front);
        assert!(front.z > 0.4 && back.z < -0.6);
        assert_eq!(front.y, back.y);
    }
}
