//! The mounts. One driven by its rider's client, as vanilla's is, is
//! `isLocalInstanceAuthoritative` for the player in its saddle, so the server
//! stops moving it and waits for the client's `move_vehicle`.
//! `LivingEntity.travelRidden` and the travelling under it, with what each
//! mount makes of its rider's keys: the horse family, camels, pigs and
//! striders led by a stick, happy ghasts in harness and nautiluses.

use azalea_registry::builtin::{EntityKind, ItemKind};
use glam::DVec3;

use crate::attribute::AttributeKind;
use crate::entity::components::LookDirection;
use crate::entity::dimensions::baby_scale;
use crate::entity::{LivingEntity, is_abstract_horse, is_equine, wrap_degrees};
use crate::mob_effect::ActiveMobEffects;
use crate::physics::boat::Hull;
use crate::physics::movement::{
    DEG_TO_RAD, look_angle, modified_friction, mth_cos, mth_sin, vanilla_yaw_sin_cos,
};
use crate::physics::vehicle::{
    Body, Contact, Falls, PROTOCOL_26_1, PROTOCOL_26_2, PROTOCOL_26_3, Place, Traits,
    relative_push, turned,
};
use crate::player::entity_use::wears;
use crate::position::BlockPos;
use crate::version::session_protocol;
use crate::world::block::{BlockStateTable, BlockTags, FluidKind};
use crate::world::chunk::ChunkStore;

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
    /// `Entity.DATA_NO_GRAVITY`.
    no_gravity: bool,
    /// The effects the server tells the mount's riders of.
    pub effects: ActiveMobEffects,
}

/// The mount's own synched data, by what it sets.
#[derive(Clone, Copy, Debug)]
pub enum MountData {
    Dash(bool),
    PoseChanged(i64),
    Boost(i32),
    Cold(bool),
    StaysStill(bool),
    NoGravity(bool),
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
    /// Whether this client moves the mount.
    pub driven: bool,
    /// The boat it sits in.
    pub boat: Option<Hull>,
    /// Whether the strider it sits on is cold, if it sits on one.
    pub strider: Option<bool>,
}

pub fn is_camel(kind: EntityKind) -> bool {
    matches!(kind, EntityKind::Camel | EntityKind::CamelHusk)
}

pub fn is_nautilus(kind: EntityKind) -> bool {
    matches!(kind, EntityKind::Nautilus | EntityKind::ZombieNautilus)
}

/// The mobs a player can drive.
pub fn is_mount(kind: EntityKind) -> bool {
    is_abstract_horse(kind)
        || is_nautilus(kind)
        || matches!(
            kind,
            EntityKind::Pig | EntityKind::Strider | EntityKind::HappyGhast
        )
}

/// `EntityTypeTags.CAN_FLOAT_WHILE_RIDDEN`.
fn floats_while_ridden(kind: EntityKind) -> bool {
    is_camel(kind)
        || matches!(
            kind,
            EntityKind::Horse | EntityKind::ZombieHorse | EntityKind::Mule | EntityKind::Donkey
        )
}

/// `PlayerRideableJumping.getPlayerJumpPendingScale`: the jump bar's charge, up
/// to 100, as the jump's strength.
fn jump_pending_scale(amount: i32) -> f32 {
    if amount >= 90 {
        1.0
    } else {
        0.4 + 0.4 * amount as f32 / 90.0
    }
}

/// `getControllingPassenger` for a player who sits first on `mount` and
/// holds `held`: whether the mount goes where they want.
pub fn obeys(mount: &LivingEntity, held: [Option<ItemKind>; 2]) -> bool {
    use azalea_inventory::components::EquipmentSlot;
    let saddled = || wears(mount, EquipmentSlot::Saddle);
    match mount.entity_type {
        EntityKind::Pig => held.contains(&Some(ItemKind::CarrotOnAStick)) && saddled(),
        EntityKind::Strider => held.contains(&Some(ItemKind::WarpedFungusOnAStick)) && saddled(),
        EntityKind::HappyGhast => !mount.mount.stays_still && wears(mount, EquipmentSlot::Body),
        kind => (is_abstract_horse(kind) || is_nautilus(kind)) && saddled(),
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
            MountData::NoGravity(floats) => self.no_gravity = floats,
        }
    }

    /// `resetFallDistance`.
    pub fn land(&mut self) {
        self.contact.fall_distance = 0.0;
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
    pub fn refuses(&self, game_time: i64) -> bool {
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

/// The part of `AbstractHorse.doPlayerRide` the client does as well.
pub fn calm(mount: &mut LivingEntity) {
    mount.is_eating = false;
    mount.is_standing = false;
    mount.mount.stand_counter = 0;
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
/// `amount`, which is below zero if they held it since before the mount had
/// its breath back.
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
    // Horses and camels take that for nothing, a nautilus for even less.
    let amount = if is_nautilus(kind) {
        amount
    } else {
        amount.max(0)
    };
    state.jump_pending = jump_pending_scale(amount);
}

/// What an attribute of a mob of the kind `mob` starts with
/// (`DefaultAttributes`): the server only tells of those it has looked at,
/// never of the jump of a donkey nobody bred.
fn base_value(mob: EntityKind, kind: AttributeKind) -> f64 {
    use EntityKind::*;
    match (kind, mob) {
        (AttributeKind::MovementSpeed, Donkey | Mule | Llama | TraderLlama | Strider) => {
            f64::from(0.175_f32)
        }
        (AttributeKind::MovementSpeed, SkeletonHorse) => f64::from(0.2_f32),
        (AttributeKind::MovementSpeed, Camel | CamelHusk) => f64::from(0.09_f32),
        (AttributeKind::MovementSpeed, Pig) => 0.25,
        (AttributeKind::MovementSpeed, Nautilus) => 1.0,
        (AttributeKind::MovementSpeed, ZombieNautilus) => f64::from(1.1_f32),
        (AttributeKind::MovementSpeed | AttributeKind::FlyingSpeed, HappyGhast) => 0.05,
        (AttributeKind::MovementSpeed, _) => f64::from(0.225_f32),
        (AttributeKind::JumpStrength, Horse | SkeletonHorse | ZombieHorse) => 0.7,
        (AttributeKind::JumpStrength, Donkey | Mule | Llama | TraderLlama) => 0.5,
        (AttributeKind::JumpStrength, _) => f64::from(0.42_f32),
        (AttributeKind::StepHeight, Camel | CamelHusk) => 1.5,
        (AttributeKind::StepHeight, Creaking) => 1.0625,
        (AttributeKind::StepHeight, ArmorStand) => 0.0,
        (
            AttributeKind::StepHeight,
            Axolotl | CopperGolem | Donkey | Drowned | Enderman | Frog | Horse | IronGolem | Llama
            | Mule | Ravager | SkeletonHorse | TraderLlama | Turtle | ZombieHorse,
        ) => 1.0,
        (AttributeKind::StepHeight, _) => 0.6,
        (AttributeKind::Gravity, _) => 0.08,
        (AttributeKind::FrictionModifier | AttributeKind::AirDragModifier, _) => 1.0,
        _ => 0.0,
    }
}

/// An attribute's value.
fn attribute(mount: &LivingEntity, kind: AttributeKind) -> f64 {
    let value = mount.attributes.value(kind);
    value.unwrap_or_else(|| base_value(mount.entity_type, kind))
}

/// `friction` under the mount's attribute `modifier`, which came with 26.2.
fn friction_under(mount: &LivingEntity, friction: f32, modifier: AttributeKind) -> f32 {
    modified_friction(friction, attribute(mount, modifier))
}

/// `steered`: a player has the reins.
fn traits(mount: &LivingEntity, steered: bool) -> Traits {
    let kind = mount.entity_type;
    let step = attribute(mount, AttributeKind::StepHeight) as f32;
    Traits {
        falls: if kind == EntityKind::HappyGhast {
            Falls::Never
        } else {
            Falls::Living
        },
        // `LivingEntity.maxUpStep`.
        step: if steered { step.max(1.0) } else { step },
        drifts: drifts(mount),
        efficiency: attribute(mount, AttributeKind::MovementEfficiency) as f32,
        weaving: mount.mount.effects.has("weaving"),
        stands_on_lava: kind == EntityKind::Strider,
        gravity: if mount.mount.no_gravity {
            0.0
        } else {
            attribute(mount, AttributeKind::Gravity)
        },
        slow_falling: mount.mount.effects.has("slow_falling"),
        air_drag: friction_under(mount, 0.98, AttributeKind::AirDragModifier),
        bounciness: attribute(mount, AttributeKind::Bounciness),
    }
}

/// `Entity.isPushedByFluid`: whoever is at home in the water isn't.
fn drifts(mob: &LivingEntity) -> bool {
    match mob.entity_type {
        EntityKind::Drowned => !mob.is_swimming,
        EntityKind::Axolotl
        | EntityKind::Cod
        | EntityKind::Dolphin
        | EntityKind::Frog
        | EntityKind::GlowSquid
        | EntityKind::Nautilus
        | EntityKind::Pufferfish
        | EntityKind::Salmon
        | EntityKind::Squid
        | EntityKind::Tadpole
        | EntityKind::TropicalFish
        | EntityKind::Turtle
        | EntityKind::ZombieNautilus => false,
        _ => true,
    }
}

/// The mount as a body to be moved, until it is `put_back`.
fn body(mount: &mut LivingEntity, steered: bool, boat: Option<Hull>) -> Body {
    let mut body = Body::new(
        *mount.position,
        mount.velocity,
        mount.on_ground,
        crate::entity::living_entity_dimensions(mount),
        traits(mount, steered),
        std::mem::take(&mut mount.mount.contact),
    );
    body.hull = boat;
    body
}

fn put_back(mount: &mut LivingEntity, body: Body) {
    mount.position = body.position.into();
    mount.velocity = body.velocity;
    mount.on_ground = body.on_ground;
    mount.mount.contact = body.contact;
}

/// Something beside its own tick moves the mount, which sits in `boat`.
pub fn moved_by(
    mount: &mut LivingEntity,
    steered: bool,
    boat: Option<Hull>,
    act: impl FnOnce(&mut Body),
) {
    let mut body = body(mount, steered, boat);
    act(&mut body);
    put_back(mount, body);
}

/// One tick of a mount: `LivingEntity.tick` as far as it moves it, then what
/// the mount's own kind adds. It goes on toward where the server put it and
/// turns with the player at its reins, `rider`; if this client moves it, it
/// goes where they want.
pub fn tick(mount: &mut LivingEntity, rider: Option<&Rider>, ride: Ride<'_>) {
    mount.begin_tick();
    mount.mount.effects.tick();

    let kind = mount.entity_type;
    let place = ride.place;
    let world = place.world;
    let mut body = body(mount, rider.is_some(), ride.boat);
    let glide = |mount: &mut LivingEntity, body: &mut Body| {
        let glides = mount.tick_glide(world);
        body.position = *mount.position;
        glides
    };
    // From 26.3 on (`Entity.commonTick`) before anything else in the tick.
    let first = (session_protocol() >= PROTOCOL_26_3).then(|| glide(mount, &mut body));
    if kind == EntityKind::Strider && !mount.no_ai {
        warm_up(mount, &body, ride);
    }

    body.base_tick(place);
    let glides = first.unwrap_or_else(|| glide(mount, &mut body));
    if !ride.driven && !glides {
        body.velocity *= 0.98;
    }
    mount.turn_head();
    if body.traits.slow_falling || mount.mount.effects.has("levitation") {
        body.contact.fall_distance = 0.0;
    }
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
    if let Some(rider) = rider.filter(|_| mount.health > 0.0) {
        // `LivingEntity.travelRidden`.
        let input = ridden_input(mount, rider, ride.game_time);
        tick_ridden(mount, &mut body, rider, input, ride);
        if ride.driven {
            let speed = ridden_speed(mount, rider, &body);
            travel(mount, &mut body, input, speed, ride);
        } else {
            body.velocity = DVec3::ZERO;
        }
    } else if ride.driven && !mount.no_ai {
        // TODO: the `travel` of what flies or swims, under a mount the player
        // steers.
        travel(mount, &mut body, DVec3::ZERO, 0.0, ride);
    }
    if ride.driven {
        body.apply_block_effects(world);
    }

    if kind == EntityKind::Strider && body.in_lava() {
        float_strider(&mut body, place);
    }
    put_back(mount, body);
    count_down(mount);
    if is_camel(kind) && mount.mount.sits() && mount.mount.contact.in_water {
        // `standUpInstantly`.
        mount.take_pose(0);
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
    set_cold(mount, shivers(warm, ride.strider, session_protocol()));
}

/// `Strider.setSuffocating`.
fn set_cold(mount: &mut LivingEntity, cold: bool) {
    mount.mount.cold = cold;
    let speed = AttributeKind::MovementSpeed;
    let base = base_value(mount.entity_type, speed);
    mount.attributes.start_from(speed, base);
    mount.attributes.set_modifier(
        speed,
        crate::attribute::AttributeModifier {
            id: "minecraft:suffocating".to_owned(),
            amount: f64::from(-0.34_f32),
            operation: crate::attribute::AttributeModifierOperation::MultipliedBase,
        },
        cold,
    );
}

/// Whether a strider is cold that is `warm` by itself or not, and that sits on
/// one that is cold or isn't, if on any (`Strider.tick`): from 26.1 on it
/// shares the warmth of that one, before it caught its cold.
fn shivers(warm: bool, below: Option<bool>, protocol: i32) -> bool {
    if protocol >= PROTOCOL_26_1 {
        !warm && below != Some(false)
    } else {
        !warm || below == Some(true)
    }
}

/// Whether `mount` is cold (`Strider.isSuffocating`), if it is a strider.
pub fn strider_is_cold(mount: &LivingEntity) -> Option<bool> {
    (mount.entity_type == EntityKind::Strider).then_some(mount.mount.cold)
}

/// `HappyGhast.canBeCollidedWith`: whether the ghast is in the way of `mover`,
/// if that is a mob.
pub fn blocks_way(ghast: &LivingEntity, mover: Option<&LivingEntity>) -> bool {
    let kin = mover.is_some_and(|e| e.entity_type == EntityKind::HappyGhast);
    !ghast.is_baby && (kin && !ghast.passengers.is_empty() || ghast.mount.stays_still)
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
    ride: Ride<'_>,
) {
    let kind = mount.entity_type;
    let game_time = ride.game_time;
    let (rider_y, rider_x) = (rider.look.y_rot_deg(), rider.look.x_rot_deg() * 0.5);
    let y_rot = mount.look_dir.y_rot_deg();
    let after = |share| y_rot + wrap_degrees(rider_y - y_rot) * share;
    let (y_rot, x_rot) = match kind {
        // They turn after their rider, not with them.
        EntityKind::HappyGhast => (after(0.08), rider_x),
        k if is_nautilus(k) => (after(0.5), rider_x),
        k if is_camel(k) && mount.mount.refuses(game_time) => (y_rot, mount.look_dir.x_rot_deg()),
        _ => (rider_y % 360.0, rider_x),
    };
    // It faces there for the whole tick (`yRotO`).
    mount.look_dir = LookDirection::new(y_rot % 360.0, x_rot);
    mount.prev_look_dir = LookDirection::new(y_rot, mount.prev_look_dir.x_rot_deg());
    mount.body_y_rot_deg = y_rot;
    mount.head_y_rot_deg = y_rot;
    if matches!(kind, EntityKind::Pig | EntityKind::Strider) {
        mount.mount.tick_boost();
        return;
    }

    if ride.driven && (is_nautilus(kind) || body.on_ground) {
        let scale = std::mem::take(&mut mount.mount.jump_pending);
        if scale > 0.0 {
            jump(mount, body, rider, input, scale, ride.place);
        }
    }
    if is_camel(kind)
        && rider.forward > 0.0
        && mount.mount.sits()
        && !mount.mount.changes_pose(game_time)
    {
        // `Camel.standUp`.
        mount.take_pose(0);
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

/// `LivingEntity.onClimbable` of a `kind` of mob at `at`: horses, camels,
/// ghasts and phantoms never climb, spiders only walls.
pub fn on_climbable(
    kind: EntityKind,
    at: BlockPos,
    chunks: &ChunkStore,
    table: BlockStateTable,
    tags: &BlockTags,
) -> bool {
    let never = matches!(
        kind,
        EntityKind::Ghast
            | EntityKind::HappyGhast
            | EntityKind::Phantom
            | EntityKind::Spider
            | EntityKind::CaveSpider
    );
    if never || is_abstract_horse(kind) {
        return false;
    }
    let block = |y| table.block_state_data(chunks.get_block_state(at.x, y, at.z));
    let here = block(at.y);
    if tags.contains("minecraft:climbable", here.id()) {
        return true;
    }
    let below = block(at.y - 1);
    here.id().ends_with("_trapdoor")
        && here.properties().get("open") == Some("true")
        && below.id() == "ladder"
        && here.properties().get("facing") == below.properties().get("facing")
}

fn climbs(mount: &LivingEntity, body: &Body, ride: Ride<'_>) -> bool {
    let (world, at) = (ride.place.world, body.block_position());
    let table = world.block_state_table;
    on_climbable(mount.entity_type, at, world.chunks, table, ride.tags)
}

/// `LivingEntity.travelInAir`.
fn travel_in_air(mount: &LivingEntity, body: &mut Body, input: DVec3, speed: f32, ride: Ride<'_>) {
    let place = ride.place;
    let mut grip = 1.0;
    if body.on_ground {
        grip = body.ground_friction(place.world);
        grip = friction_under(mount, grip, AttributeKind::FrictionModifier);
    }
    let drag = f64::from(grip * friction_under(mount, 0.91, AttributeKind::AirDragModifier));
    // `getFrictionInfluencedSpeed`: only 26.2's attribute makes ground grippier
    // than 0.6. In the air a mount under a player's hand has a tenth of its
    // speed (`getFlyingSpeed`).
    let accel = if !body.on_ground {
        speed * 0.1
    } else if f64::from(grip) > 0.6 {
        speed * (0.216_000_02 / (grip * grip * grip))
    } else {
        speed
    };
    body.velocity += relative_push(input, accel, mount.look_dir.y_rot_deg());
    if climbs(mount, body, ride) {
        // `handleOnClimbable`.
        let most = f64::from(0.15_f32);
        body.contact.fall_distance = 0.0;
        body.velocity.x = body.velocity.x.clamp(-most, most);
        body.velocity.z = body.velocity.z.clamp(-most, most);
        body.velocity.y = body.velocity.y.max(-most);
    }
    body.move_by_speed(place);
    let mut y = body.velocity.y;
    if body.horizontal_collision && climbs(mount, body, ride) {
        y = 0.2;
    }
    y = match mount.mount.effects.amplifier(crate::mob_effect::LEVITATION) {
        Some(level) => y + (0.05 * f64::from(level + 1) - y) * 0.2,
        None => y - body.gravity(),
    };
    body.velocity = DVec3::new(
        body.velocity.x * drag,
        y * f64::from(body.traits.air_drag),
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
    let gravity = body.gravity();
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
    if body.horizontal_collision && climbs(mount, body, ride) {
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
fn travel_in_lava(mount: &LivingEntity, body: &mut Body, input: DVec3, ride: Ride<'_>) {
    let falling = body.velocity.y <= 0.0;
    let from_y = body.position.y;
    let gravity = body.gravity();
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
    let age = if mount.is_baby { baby_scale(kind) } else { 1.0 };
    let scale = crate::entity::entity_scale(mount);
    let size = scale * age;
    let on_top = crate::entity::passenger_attachment(mount);
    let point = match kind {
        EntityKind::HappyGhast => {
            // Its four seats, the last for whoever is over.
            let (x, z) = [(0.0, 1.7), (-1.7, 0.0), (0.0, -1.7), (1.7, 0.0)][index.min(3)];
            on_top + DVec3::new(x, 0.0, z) * f64::from(age) * f64::from(scale)
        }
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
            on_top + DVec3::new(0.0, f64::from(bob * size), 0.0)
        }
        _ => on_top,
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
    let height = crate::entity::posed_dimensions(mount).height;
    // From 26.2 on as far under its back whatever its size.
    let mut seat = if session_protocol() >= PROTOCOL_26_2 {
        f64::from(height) - if mount.is_baby { 0.09375 } else { 0.375 }
    } else {
        f64::from(height - 0.375 * size)
    };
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
    use crate::physics::collision::CollisionWorld;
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

    /// What the server never tells of a mount it hasn't changed.
    #[test]
    fn a_donkey_isnt_a_horse_by_default() {
        let value = |mob, kind| attribute(&mount(mob), kind);
        use AttributeKind::*;
        assert_eq!(value(EntityKind::Horse, JumpStrength), 0.7);
        assert_eq!(value(EntityKind::Donkey, JumpStrength), 0.5);
        assert_eq!(value(EntityKind::Mule, MovementSpeed), f64::from(0.175_f32));
        assert_eq!(value(EntityKind::Camel, StepHeight), 1.5);
        assert_eq!(value(EntityKind::Donkey, StepHeight), 1.0);
        assert_eq!(value(EntityKind::Pig, StepHeight), 0.6);
    }

    /// Whoever climbs a rearing horse has it on its feet at once, not when
    /// its time is up.
    #[test]
    fn climbing_a_rearing_horse_calms_it() {
        let mut horse = mount(EntityKind::Horse);
        on_player_jump(&mut horse, 100);
        assert!(horse.is_standing && horse.mount.stand_counter > 0);
        calm(&mut horse);
        assert!(!horse.is_standing);
        assert_eq!(horse.mount.stand_counter, 0);
    }

    /// A tick in empty air at `game_time` under `rider`'s hand, which is this
    /// client's if it is `driven`.
    fn tick_under(mount: &mut LivingEntity, rider: Option<&Rider>, game_time: i64, driven: bool) {
        let chunks = ChunkStore::new(2);
        let ride = Ride {
            place: Place {
                world: CollisionWorld::new(&chunks, BlockStateTable::native()),
                fast_lava: false,
            },
            tags: &BlockTags::default(),
            game_time,
            driven,
            boat: None,
            strider: None,
        };
        tick(mount, rider, ride);
    }

    fn ride(mount: &mut LivingEntity, rider: &Rider, game_time: i64) {
        tick_under(mount, Some(rider), game_time, true);
    }

    /// A mount that isn't this client's stays where the server has it. It
    /// turns with the player who rides it, whose client knows its speed.
    #[test]
    fn another_players_horse_only_turns() {
        let mut horse = mount(EntityKind::Horse);
        horse.velocity = DVec3::new(0.0, -1.0, 0.5);
        tick_under(&mut horse, None, 0, false);
        assert_eq!(horse.velocity, DVec3::new(0.0, -0.98, 0.49));
        let rider = Rider {
            look: LookDirection::new(400.0, 20.0),
            ..ahead()
        };
        tick_under(&mut horse, Some(&rider), 0, false);
        assert_eq!((horse.position.y, horse.velocity), (80.0, DVec3::ZERO));
        assert_eq!(horse.look_dir, LookDirection::new(40.0, 10.0));
        assert_eq!(horse.prev_look_dir, LookDirection::new(40.0, 0.0));
    }

    /// A ghast looks where it turned to, a full turn less if it turned that
    /// far, which the model doesn't.
    #[test]
    fn a_ghast_turns_after_its_rider() {
        let mut ghast = mount(EntityKind::HappyGhast);
        ghast.look_dir = LookDirection::new(359.0, 0.0);
        let rider = Rider {
            look: LookDirection::new(29.0, 0.0),
            ..ahead()
        };
        ride(&mut ghast, &rider, 0);
        assert!((ghast.head_y_rot_deg - 361.4).abs() < 1.0e-3);
        assert!((ghast.look_dir.y_rot_deg() - 1.4).abs() < 1.0e-3);
        assert_eq!(ghast.prev_look_dir.y_rot_deg(), ghast.body_y_rot_deg);
    }

    /// A strider that catches a cold is a third slower at once, whether or not
    /// the server has said how fast it is.
    #[test]
    fn a_cold_strider_is_slower_at_once() {
        let mut strider = mount(EntityKind::Strider);
        let speed = |strider: &LivingEntity| attribute(strider, AttributeKind::MovementSpeed);
        let warm = f64::from(0.175_f32);
        set_cold(&mut strider, true);
        assert_eq!(speed(&strider), warm + warm * f64::from(-0.34_f32));
        set_cold(&mut strider, false);
        assert_eq!(speed(&strider), warm);
    }

    #[test]
    fn the_jump_bar_scales_the_jump() {
        assert_eq!(jump_pending_scale(100), 1.0);
        assert_eq!(jump_pending_scale(90), 1.0);
        assert!((jump_pending_scale(45) - 0.6).abs() < 1.0e-6);
    }

    /// Who holds the jump key from before a dash's cooldown is over lets go
    /// with the bar below zero: a horse jumps as for a tap, a nautilus barely
    /// moves.
    #[test]
    fn a_nautilus_takes_a_jump_below_zero_at_its_word() {
        let pending = |kind| {
            let mut mount = mount(kind);
            on_player_jump(&mut mount, -80);
            mount.mount.jump_pending
        };
        assert_eq!(pending(EntityKind::Horse), 0.4);
        assert!((pending(EntityKind::Nautilus) - 0.4 / 9.0).abs() < 1.0e-6);
    }

    /// `isSaddled` goes with the mount's life where `canUseSlot` does: the
    /// server moves a dead camel, but not a dead horse.
    #[test]
    fn a_dead_camel_obeys_nobody() {
        let obeyed = |kind, health| {
            let mut mount = mount(kind);
            mount.health = health;
            obeys(&mount, [Some(ItemKind::CarrotOnAStick), None])
        };
        for (kind, dead) in [
            (EntityKind::Camel, false),
            (EntityKind::Pig, false),
            (EntityKind::Horse, true),
        ] {
            assert!(obeyed(kind, 1.0), "{kind:?}");
            assert_eq!(obeyed(kind, 0.0), dead, "{kind:?}");
        }
        // Nor does one nobody tamed, or that has no saddle on.
        assert!(!obeyed(EntityKind::Donkey, 1.0));
        let mut bare = mount(EntityKind::Horse);
        bare.set_equipment(EquipmentSlot::Saddle, ItemStack::Empty);
        assert!(!obeys(&bare, [None, None]));
    }

    /// `refreshDirtyAttributes` ends a tick, so a mount has the box it had for
    /// one tick more.
    #[test]
    fn a_new_scale_waits_for_the_end_of_the_tick() {
        let mut horse = mount(EntityKind::Horse);
        let width = |horse: &LivingEntity| crate::entity::living_entity_dimensions(horse).width;
        let before = width(&horse);
        horse.attributes.start_from(AttributeKind::Scale, 0.5);
        assert_eq!(width(&horse), before);
        assert_eq!(crate::entity::posed_dimensions(&horse).width, before * 0.5);
        horse.refresh_dimensions();
        assert_eq!(width(&horse), before * 0.5);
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
        nautilus.on_ground = false;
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

    /// A strider under another shares its warmth from 26.1 on, and only its
    /// cold before.
    #[test]
    fn a_strider_feels_the_one_under_it() {
        for protocol in [774, PROTOCOL_26_1, PROTOCOL_26_3] {
            assert!(!shivers(true, None, protocol) && shivers(false, None, protocol));
            assert!(!shivers(true, Some(false), protocol));
            assert!(shivers(false, Some(true), protocol));
        }
        let (above_warm, above_cold) = (Some(false), Some(true));
        assert!(shivers(false, above_warm, 774) && shivers(true, above_cold, 774));
        assert!(!shivers(false, above_warm, PROTOCOL_26_1));
        assert!(!shivers(true, above_cold, PROTOCOL_26_1));
    }

    #[test]
    fn a_mount_without_gravity_stays_up() {
        let mut horse = mount(EntityKind::Horse);
        horse
            .mount
            .sync(EntityKind::Horse, MountData::NoGravity(true), true);
        for _ in 0..5 {
            ride(&mut horse, &ahead(), 0);
        }
        assert!(horse.position.y == 80.0 && horse.position.z > 0.5);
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
