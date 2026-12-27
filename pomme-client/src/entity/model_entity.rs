//! Entities drawn as a model of their own that are neither mobs nor items:
//! shulker bullets, wither skulls, llama spit, evoker fangs, lead knots,
//! minecarts and boats. The projectiles fly on the client between the
//! server's position updates, as vanilla's do, and leave their trails; the
//! vehicles glide to where the server last put them.
// A boat the local player rows is the exception: this client moves it
// (`crate::physics::boat`) and the server's moves for it are only noted.

use std::collections::HashMap;

use azalea_registry::builtin::EntityKind;
use glam::DVec3;

use crate::entity::components::Position;
use crate::entity::dimensions::EntityDimensions;
use crate::entity::glide::{Gait, Glide, Guided, Pose};
use crate::physics::boat::Boat;
use crate::physics::vehicle::{Body, Place};
use crate::player::entity_use::Thing;

/// How far a paddle's stroke moves on a tick (`AbstractBoat.tick`).
const PADDLE_STEP: f32 = std::f32::consts::FRAC_PI_8;

/// The dragon's fireball, a sprite facing the viewer.
pub const DRAGON_FIREBALL_TEXTURE: &str = "entity/enderdragon/dragon_fireball";

/// `EvokerFangs.lifeTicks` when the bite starts.
const FANGS_LIFE_TICKS: i32 = 22;
/// `AbstractHurtingProjectile.accelerationPower`'s default, which the spawn
/// packet doesn't carry.
const SKULL_ACCELERATION: f64 = 0.1;

pub struct ModelEntity {
    pub kind: EntityKind,
    pub position: Position,
    pub prev_position: Position,
    /// A vehicle's way to where the server put it.
    pub glide: Glide,
    pub velocity: DVec3,
    /// The speed the server last gave it
    /// (`OldMinecartBehavior.targetDeltaMovement`).
    sent_velocity: DVec3,
    pub y_rot: f32,
    pub x_rot: f32,
    pub prev_y_rot: f32,
    pub prev_x_rot: f32,
    /// Ticks since it spawned (vanilla `tickCount`).
    pub age: u32,
    /// `WitherSkull.DATA_DANGEROUS`: a blue skull.
    pub dangerous: bool,
    /// `AbstractHurtingProjectile.accelerationPower`: how much speed a skull
    /// or a fireball gains each tick, which a deflection changes.
    acceleration_power: f64,
    /// Evoker fangs: ticks of the bite left, once entity event 4 starts it.
    fangs_life: Option<i32>,
    /// A boat's paddles, left then right: whether each is rowing
    /// (`AbstractBoat.DATA_ID_PADDLE_*`) and how far through its stroke.
    paddling: [bool; 2],
    paddle: [f32; 2],
    /// What a boat keeps between ticks for being rowed, `on_ground` a
    /// minecart's too.
    pub drive: crate::physics::boat::Drive,
    /// What it rides.
    pub vehicle: Option<i32>,
    /// Who rides it, the first at the oars.
    pub passengers: Vec<i32>,
    /// A vehicle just hit (`VehicleEntity`): ticks of its wobble left,
    /// which way it tips, and how hard it has been hit.
    hurt_time: i32,
    hurt_dir: i32,
    damage: f32,
    /// A minecart set to show another block than its own, and how high,
    /// in sixteenths (`AbstractMinecart.DATA_ID_DISPLAY_OFFSET`).
    pub display_block: Option<u32>,
    pub display_offset: Option<i32>,
    /// Before 1.21.5 a minecart synced a block id, an offset and whether
    /// to show them, each on its own.
    legacy_display: (u32, i32, bool),
    /// A boat over a bubble column: the ticks the server counts
    /// (`DATA_ID_BUBBLE_TIME`), how far the rocking has built up, and the
    /// angle it rocks to, last tick's and this one's, in degrees.
    bubble_time: i32,
    bubble_multiplier: f32,
    bubble_angle: [f32; 2],
    /// A cushion's `DyeColor` id.
    pub color: u8,
}

impl ModelEntity {
    /// `EvokerFangs.getAnimationProgress`: 0 until the bite starts, 1 once
    /// it is done.
    pub fn bite_progress(&self, partial_tick: f32) -> f32 {
        match self.fangs_life {
            None => 0.0,
            Some(life) if life - 2 <= 0 => 1.0,
            Some(life) => 1.0 - ((life - 2) as f32 - partial_tick) / 20.0,
        }
    }

    /// How far a vehicle just hit tips to its side, in degrees
    /// (`AbstractBoatRenderer` and `AbstractMinecartRenderer`): a swing
    /// that dies away with the wobble's ticks and the damage taken.
    pub fn hurt_wobble_deg(&self, partial_tick: f32) -> f32 {
        let time = self.hurt_time as f32 - partial_tick;
        if time <= 0.0 {
            return 0.0;
        }
        let damage = (self.damage - partial_tick).max(0.0);
        time.sin() * time * damage / 10.0 * self.hurt_dir as f32
    }

    /// How far a boat over a bubble column rocks, in degrees
    /// (`AbstractBoat.getBubbleAngle`).
    pub fn bubble_angle(&self, partial_tick: f32) -> f32 {
        self.bubble_angle[0] + (self.bubble_angle[1] - self.bubble_angle[0]) * partial_tick
    }

    /// `AbstractBoat.getRowingTime` for the left and right paddles: 0 for
    /// one at rest.
    pub fn rowing_time(&self, partial_tick: f32) -> [f32; 2] {
        std::array::from_fn(|side| {
            if self.paddling[side] {
                self.paddle[side] - (1.0 - partial_tick) * PADDLE_STEP
            } else {
                0.0
            }
        })
    }
}

/// A boat's wood (its texture's name), whether it carries a chest and
/// whether it is a bamboo raft.
pub fn boat(kind: EntityKind) -> Option<(&'static str, bool, bool)> {
    Some(match kind {
        EntityKind::AcaciaBoat => ("acacia", false, false),
        EntityKind::AcaciaChestBoat => ("acacia", true, false),
        EntityKind::BirchBoat => ("birch", false, false),
        EntityKind::BirchChestBoat => ("birch", true, false),
        EntityKind::CherryBoat => ("cherry", false, false),
        EntityKind::CherryChestBoat => ("cherry", true, false),
        EntityKind::DarkOakBoat => ("dark_oak", false, false),
        EntityKind::DarkOakChestBoat => ("dark_oak", true, false),
        EntityKind::JungleBoat => ("jungle", false, false),
        EntityKind::JungleChestBoat => ("jungle", true, false),
        EntityKind::MangroveBoat => ("mangrove", false, false),
        EntityKind::MangroveChestBoat => ("mangrove", true, false),
        EntityKind::OakBoat => ("oak", false, false),
        EntityKind::OakChestBoat => ("oak", true, false),
        EntityKind::PaleOakBoat => ("pale_oak", false, false),
        EntityKind::PaleOakChestBoat => ("pale_oak", true, false),
        EntityKind::PoplarBoat => ("poplar", false, false),
        EntityKind::PoplarChestBoat => ("poplar", true, false),
        EntityKind::SpruceBoat => ("spruce", false, false),
        EntityKind::SpruceChestBoat => ("spruce", true, false),
        EntityKind::BambooRaft => ("bamboo", false, true),
        EntityKind::BambooChestRaft => ("bamboo", true, true),
        _ => return None,
    })
}

/// A minecart's kind: the block it carries with the properties it shows
/// (`getDefaultDisplayBlockState`) and how high that sits
/// (`getDefaultDisplayOffset`), or neither for a plain cart.
pub fn minecart(kind: EntityKind) -> Option<Option<MinecartContents>> {
    let contents = |block, props, offset| {
        Some(Some(MinecartContents {
            block,
            props,
            offset,
        }))
    };
    match kind {
        EntityKind::Minecart => Some(None),
        EntityKind::ChestMinecart => contents("chest", &[("facing", "north")], 8),
        EntityKind::FurnaceMinecart => contents("furnace", &[("facing", "north")], 6),
        EntityKind::TntMinecart => contents("tnt", &[], 6),
        EntityKind::HopperMinecart => contents("hopper", &[], 1),
        EntityKind::SpawnerMinecart => contents("spawner", &[], 6),
        EntityKind::CommandBlockMinecart => contents("command_block", &[], 6),
        _ => None,
    }
}

/// What a minecart carries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MinecartContents {
    pub block: &'static str,
    pub props: &'static [(&'static str, &'static str)],
    /// `getDisplayOffset`, in sixteenths of a block.
    pub offset: i32,
}

pub fn is_vehicle(kind: EntityKind) -> bool {
    boat(kind).is_some() || minecart(kind).is_some()
}

/// `getPassengerAttachmentPoint`'s height for a vehicle: a third of a
/// boat's box, eight ninths of a raft's, a minecart's 0.1875, and the top of
/// a cushion.
fn passenger_attachment(kind: EntityKind) -> f64 {
    match boat(kind) {
        Some((.., true)) => f64::from(0.5625_f32 * 0.888_888_9),
        Some(_) => 0.1875,
        None if kind == EntityKind::Cushion => 0.25,
        None => 0.1875,
    }
}

/// The kinds [`ModelEntityStore`] tracks.
pub fn is_model_entity(kind: EntityKind) -> bool {
    matches!(
        kind,
        EntityKind::ShulkerBullet
            | EntityKind::WitherSkull
            | EntityKind::LlamaSpit
            | EntityKind::EvokerFangs
            | EntityKind::LeashKnot
            | EntityKind::DragonFireball
            | EntityKind::Cushion
    ) || is_vehicle(kind)
}

impl Guided for ModelEntity {
    fn at(&self) -> Pose {
        Pose {
            position: *self.position,
            y_rot: self.y_rot,
            x_rot: self.x_rot,
        }
    }

    fn set_at(&mut self, to: Pose) {
        self.position = settled(self.kind, to.position.into());
        (self.y_rot, self.x_rot) = (to.y_rot, to.x_rot);
    }

    fn was_at(&self) -> Pose {
        Pose {
            position: *self.prev_position,
            y_rot: self.prev_y_rot,
            x_rot: self.prev_x_rot,
        }
    }

    fn set_was_at(&mut self, to: Pose) {
        self.prev_position = to.position.into();
        (self.prev_y_rot, self.prev_x_rot) = (to.y_rot, to.x_rot);
    }

    fn velocity(&mut self) -> &mut DVec3 {
        &mut self.velocity
    }

    fn on_ground(&self) -> bool {
        self.drive.on_ground
    }

    fn set_on_ground(&mut self, on_ground: bool) {
        self.drive.on_ground = on_ground;
    }

    fn glide(&self) -> &Glide {
        &self.glide
    }

    fn glide_mut(&mut self) -> &mut Glide {
        &mut self.glide
    }

    fn gait(&self) -> Gait {
        if is_vehicle(self.kind) {
            Gait::even()
        } else {
            Gait::Jump
        }
    }

    /// `OldMinecartBehavior.onInterpolationStart`: a cart is as fast again as
    /// the server last said.
    // TODO: not with the minecart improvements experiment on, where it doesn't
    // glide this way at all (`NewMinecartBehavior`).
    fn sent_on(&mut self) {
        if minecart(self.kind).is_some() {
            self.velocity = self.sent_velocity;
        }
    }
}

impl ModelEntity {
    /// The box of a boat or raft, which entities bump into and stand on.
    pub fn boat_box(&self) -> Option<crate::physics::aabb::Aabb> {
        use crate::physics::boat::{HEIGHT, WIDTH};
        boat(self.kind)?;
        Some(crate::physics::aabb::Aabb::from_center(
            *self.position,
            WIDTH * 0.5,
            HEIGHT * 0.5,
        ))
    }

    /// What a boat's own tick pushes the local player by, who is at
    /// `player` with the box `local` (`AbstractBoat.tick` and `push`): one
    /// that isn't above the boat's floor and comes near it. A boat nobody
    /// rides is pushed the other way.
    pub fn push_player(
        &mut self,
        player: Position,
        local: &crate::physics::aabb::Aabb,
    ) -> Option<DVec3> {
        let boat = self.boat_box()?;
        let mut near = boat;
        let reach = DVec3::new(f64::from(0.2_f32), f64::from(-0.01_f32), f64::from(0.2_f32));
        near.min -= reach;
        near.max += reach;
        if !near.intersects(local) || local.min.y > boat.min.y {
            return None;
        }
        let (push, back) = super::living_push_impulses(player, self.position)?;
        if self.passengers.is_empty() {
            self.velocity += back;
        }
        Some(push)
    }

    /// The box the crosshair picks a vehicle by (its `EntityType`'s size),
    /// and what a click on it does.
    pub fn pick_box(&self) -> Option<(crate::physics::aabb::Aabb, Thing)> {
        use crate::physics::aabb::Aabb;
        use crate::physics::boat::{HEIGHT, WIDTH};
        if let Some((_, chest, _)) = boat(self.kind) {
            return Some((
                Aabb::from_center(*self.position, WIDTH * 0.5, HEIGHT * 0.5),
                Thing::Boat { chest },
            ));
        }
        match self.kind {
            EntityKind::LeashKnot => {
                let aabb = Aabb::from_center(*self.position, 0.1875, 0.25);
                return Some((aabb, Thing::LeashKnot));
            }
            EntityKind::ShulkerBullet => {
                let aabb = Aabb::from_center(*self.position, 0.15625, 0.15625);
                return Some((aabb, Thing::Inert));
            }
            EntityKind::Cushion => {
                let ridden = !self.passengers.is_empty();
                let aabb = Aabb::from_center(*self.position, 0.5, 0.125);
                return Some((aabb, Thing::Cushion { ridden }));
            }
            _ => {}
        }
        minecart(self.kind)?;
        let thing = match self.kind {
            EntityKind::Minecart => Thing::Minecart {
                ridden: !self.passengers.is_empty(),
            },
            EntityKind::ChestMinecart
            | EntityKind::HopperMinecart
            | EntityKind::FurnaceMinecart => Thing::WorkingCart,
            EntityKind::CommandBlockMinecart => Thing::CommandCart,
            _ => Thing::Inert,
        };
        Some((Aabb::from_center(*self.position, 0.49, 0.35), thing))
    }

    /// `AbstractBoat.tick` and `AbstractMinecart.tick`: the paddles that row,
    /// left then right, if this is a boat and `rowed` by this client.
    pub fn tick_vehicle(&mut self, place: Place<'_>, rowed: bool) -> Option<[bool; 2]> {
        self.set_was_at(self.at());
        self.age = self.age.saturating_add(1);
        // `VehicleEntity`'s wobble and damage wear off.
        self.hurt_time = (self.hurt_time - 1).max(0);
        self.damage = (self.damage - 1.0).max(0.0);
        if boat(self.kind).is_none() {
            let dims = EntityDimensions::of(self.kind);
            let at = self.glide.step(self.at(), || dims, place.world);
            self.set_at(at);
            // Only the server moves a cart, but a current here speeds it up.
            let (at, speed) = (*self.position, self.velocity);
            let drift = |body: &mut Body| body.base_tick(place);
            (_, self.velocity) = self.drive.moved_by(dims, at, speed, drift);
            return None;
        }
        let mut boat = Boat {
            position: *self.position,
            velocity: self.velocity,
            y_rot: self.y_rot,
            x_rot: self.x_rot,
        };
        let (drive, glide) = (&mut self.drive, &mut self.glide);
        let paddling = crate::physics::boat::tick(&mut boat, drive, glide, place, rowed);
        self.position = boat.position.into();
        self.velocity = boat.velocity;
        (self.y_rot, self.x_rot) = (boat.y_rot, boat.x_rot);
        // `AbstractBoat.tickBubbleColumn`: over a column the rocking builds,
        // and off it dies away faster.
        let build = if self.bubble_time > 0 { 0.05 } else { -0.1 };
        self.bubble_multiplier = (self.bubble_multiplier + build).clamp(0.0, 1.0);
        self.bubble_angle = [
            self.bubble_angle[1],
            10.0 * (0.5 * self.age as f32).sin() * self.bubble_multiplier,
        ];
        self.paddling = paddling.unwrap_or(self.paddling);
        for (stroke, rows) in self.paddle.iter_mut().zip(self.paddling) {
            *stroke = if rows { *stroke + PADDLE_STEP } else { 0.0 };
        }
        paddling
    }
}

/// The two ends of a rail of `shape` from its block's middle, in half
/// blocks (vanilla `AbstractMinecart.exits`): a slope's lower end is a
/// block down.
pub fn rail_exits(shape: &str) -> Option<Exits> {
    const NORTH: [i32; 3] = [0, 0, -1];
    const SOUTH: [i32; 3] = [0, 0, 1];
    const WEST: [i32; 3] = [-1, 0, 0];
    const EAST: [i32; 3] = [1, 0, 0];
    let below = |[x, _, z]: [i32; 3]| [x, -1, z];
    Some(match shape {
        "north_south" => (NORTH, SOUTH),
        "east_west" => (WEST, EAST),
        "ascending_east" => (below(WEST), EAST),
        "ascending_west" => (WEST, below(EAST)),
        "ascending_north" => (NORTH, below(SOUTH)),
        "ascending_south" => (below(NORTH), SOUTH),
        "south_east" => (SOUTH, EAST),
        "south_west" => (SOUTH, WEST),
        "north_west" => (NORTH, WEST),
        "north_east" => (NORTH, EAST),
        _ => return None,
    })
}

/// A rail's two ends from its block's middle, in half blocks.
pub type Exits = ([i32; 3], [i32; 3]);

/// A rail's shape at a block, for [`pos_on_rail`]: its two ends, if a rail
/// is there.
pub type Rails<'a> = &'a dyn Fn([i32; 3]) -> Option<Exits>;

/// The rail block a cart at `at` rides: its own block, or the one below.
fn rail_under(rails: Rails, at: DVec3) -> Option<([i32; 3], Exits)> {
    let [x, y, z] = at.floor().as_ivec3().to_array();
    let block = if rails([x, y - 1, z]).is_some() {
        [x, y - 1, z]
    } else {
        [x, y, z]
    };
    Some((block, rails(block)?))
}

/// `OldMinecartBehavior.getPos`: the point of the rail under `at` nearest
/// it, or `None` off the rails.
pub fn pos_on_rail(rails: Rails, at: DVec3) -> Option<DVec3> {
    let ([i, j, k], (a, b)) = rail_under(rails, at)?;
    let end = |e: [i32; 3]| {
        DVec3::new(
            f64::from(i) + 0.5 + f64::from(e[0]) * 0.5,
            f64::from(j) + 0.0625 + f64::from(e[1]) * 0.5,
            f64::from(k) + 0.5 + f64::from(e[2]) * 0.5,
        )
    };
    let (from, to) = (end(a), end(b));
    let (dx, dy, dz) = (to.x - from.x, (to.y - from.y) * 2.0, to.z - from.z);
    let along = if dx == 0.0 {
        at.z - f64::from(k)
    } else if dz == 0.0 {
        at.x - f64::from(i)
    } else {
        ((at.x - from.x) * dx + (at.z - from.z) * dz) * 2.0
    };
    let mut on = DVec3::new(
        from.x + dx * along,
        from.y + dy * along,
        from.z + dz * along,
    );
    if dy < 0.0 {
        on.y += 1.0;
    } else if dy > 0.0 {
        on.y += 0.5;
    }
    Some(on)
}

/// `OldMinecartBehavior.getPosOffs`: the point on the rails `offset` along
/// them from `at`, onto the next block's rail when it leaves this one.
pub fn pos_on_rail_offset(rails: Rails, at: DVec3, offset: f64) -> Option<DVec3> {
    let ([i, j, k], (a, b)) = rail_under(rails, at)?;
    let slope = a[1] != 0 || b[1] != 0;
    let mut y = f64::from(if slope { j + 1 } else { j });
    let (dx, dz) = (f64::from(b[0] - a[0]), f64::from(b[2] - a[2]));
    let length = (dx * dx + dz * dz).sqrt();
    let x = at.x + dx / length * offset;
    let z = at.z + dz / length * offset;
    let (bx, bz) = (x.floor() as i32 - i, z.floor() as i32 - k);
    if a[1] != 0 && bx == a[0] && bz == a[2] {
        y += f64::from(a[1]);
    } else if b[1] != 0 && bx == b[0] && bz == b[2] {
        y += f64::from(b[1]);
    }
    pos_on_rail(rails, DVec3::new(x, y, z))
}

/// Where an entity put at `position` is: a lead knot is sent as the block
/// it is tied in, and sits in the middle of it, three eighths up
/// (`LeashFenceKnotEntity.recalculateBoundingBox`).
fn settled(kind: EntityKind, position: Position) -> Position {
    if kind == EntityKind::LeashKnot {
        (position.floor() + DVec3::new(0.5, 0.375, 0.5)).into()
    } else {
        position
    }
}

/// What a tick asks the particle engine for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trail {
    /// A shulker bullet's end rod sparkle.
    EndRod(DVec3),
    /// A wither skull's smoke.
    Smoke(DVec3),
    /// A dragon fireball's breath.
    DragonBreath(DVec3),
    /// One of the crits a pair of fangs throws as it snaps shut.
    Crit(DVec3, DVec3),
}

#[derive(Default)]
pub struct ModelEntityStore {
    pub entities: HashMap<i32, ModelEntity>,
}

impl ModelEntityStore {
    pub fn spawn(
        &mut self,
        id: i32,
        kind: EntityKind,
        position: Position,
        velocity: DVec3,
        y_rot: f32,
        x_rot: f32,
    ) {
        let glide = Glide::at(*position);
        let position = settled(kind, position);
        self.entities.insert(
            id,
            ModelEntity {
                kind,
                position,
                prev_position: position,
                glide,
                velocity,
                sent_velocity: velocity,
                y_rot,
                x_rot,
                prev_y_rot: y_rot,
                prev_x_rot: x_rot,
                age: 0,
                dangerous: false,
                acceleration_power: SKULL_ACCELERATION,
                fangs_life: None,
                paddling: [false; 2],
                drive: Default::default(),
                vehicle: None,
                passengers: Vec::new(),
                hurt_time: 0,
                hurt_dir: 1,
                damage: 0.0,
                display_block: None,
                display_offset: None,
                legacy_display: (0, 6, false),
                bubble_time: 0,
                bubble_multiplier: 0.0,
                bubble_angle: [0.0; 2],
                paddle: [0.0; 2],
                color: 0,
            },
        );
    }

    /// The block a minecart shows in place of its own, if any.
    pub fn set_display_block(&mut self, id: i32, state: Option<u32>) {
        if let Some(entity) = self.entities.get_mut(&id)
            && minecart(entity.kind).is_some()
        {
            entity.display_block = state;
        }
    }

    /// Who rides vehicle `vehicle`.
    pub fn passengers(&self, vehicle: i32) -> &[i32] {
        self.entities
            .get(&vehicle)
            .map_or(&[], |entity| &entity.passengers)
    }

    /// Who rides vehicle `vehicle`, in the server's order, and nothing else
    /// any more.
    pub fn set_passengers(&mut self, vehicle: i32, passengers: &[i32]) {
        for (id, entity) in &mut self.entities {
            if *id == vehicle {
                entity.passengers = passengers.to_vec();
            } else {
                entity
                    .passengers
                    .retain(|rider| !passengers.contains(rider));
            }
            if passengers.contains(id) {
                entity.vehicle = Some(vehicle);
            } else if entity.vehicle == Some(vehicle) {
                entity.vehicle = None;
            }
        }
    }

    /// Where `rider`, a mob of the kind `mob` or the player, rides vehicle
    /// `id` (`Entity.getPassengerRidingPosition`): in the middle, but in a
    /// boat (`AbstractBoat.getPassengerAttachmentPoint`), where two sit
    /// fore and aft, an animal a little further forward, and a chest
    /// boat's one rider sits forward of its chest.
    pub fn seat(&self, id: i32, rider: i32, mob: Option<EntityKind>) -> Option<DVec3> {
        let vehicle = self.entities.get(&id)?;
        if !is_vehicle(vehicle.kind) && vehicle.kind != EntityKind::Cushion {
            return None;
        }
        let forward = match boat(vehicle.kind) {
            Some(_) if vehicle.passengers.len() > 1 => {
                let seat = if vehicle.passengers.first() == Some(&rider) {
                    0.2
                } else {
                    -0.6
                };
                if mob.is_some_and(super::is_animal) {
                    seat + 0.2
                } else {
                    seat
                }
            }
            Some((_, true, _)) => 0.15_f32,
            _ => 0.0,
        };
        let up = match mob {
            // `AbstractMinecart.LOWERED_PASSENGER_ATTACHMENT`.
            Some(EntityKind::Villager | EntityKind::WanderingTrader)
                if boat(vehicle.kind).is_none() =>
            {
                0.0
            }
            _ => passenger_attachment(vehicle.kind),
        };
        let seat = DVec3::new(0.0, up, f64::from(forward));
        Some(*vehicle.position + crate::physics::vehicle::turned(seat, vehicle.y_rot))
    }

    /// `Entity.lerpMotion`.
    pub fn set_motion(&mut self, id: i32, velocity: DVec3) {
        if let Some(entity) = self.entities.get_mut(&id) {
            entity.velocity = velocity;
            entity.sent_velocity = velocity;
        }
    }

    /// `ClientPacketListener.handleProjectilePowerPacket`.
    pub fn set_acceleration_power(&mut self, id: i32, power: f64) {
        if let Some(entity) = self.entities.get_mut(&id) {
            entity.acceleration_power = power;
        }
    }

    /// `WitherSkull.DATA_DANGEROUS` (index 8), and a boat's paddles: 11 and
    /// 12 since 1.21.2 (protocol 768) gave each wood its own entity type,
    /// one later while the wood was synced ahead of them.
    pub fn apply_entity_data(&mut self, id: i32, index: u8, value: super::MetaValue) {
        let Some(entity) = self.entities.get_mut(&id) else {
            return;
        };
        // `Cushion.DATA_COLOR`.
        if entity.kind == EntityKind::Cushion
            && let (8, super::MetaValue::Int(color)) = (index, value)
        {
            entity.color = color.clamp(0, 15) as u8;
        }
        // `VehicleEntity.DATA_ID_HURT`, `_HURTDIR` and `_DAMAGE`, and a
        // minecart's display offset.
        if is_vehicle(entity.kind) {
            match (index, value) {
                (5, super::MetaValue::Bool(floats)) => entity.drive.no_gravity = floats,
                (8, super::MetaValue::Int(time)) => entity.hurt_time = time,
                (9, super::MetaValue::Int(dir)) => entity.hurt_dir = dir,
                (10, super::MetaValue::Float(damage)) => entity.damage = damage,
                _ => {}
            }
        }
        // A minecart's display: since 1.21.5 (protocol 770) an optional
        // block state (`set_display_block`) and its offset; before, a
        // block id, an offset and a flag to show them.
        if minecart(entity.kind).is_some() {
            if crate::version::session_protocol() >= 770 {
                if let (12, super::MetaValue::Int(offset)) = (index, value) {
                    entity.display_offset = Some(offset);
                }
            } else {
                match (index, value) {
                    (11, super::MetaValue::Int(state)) => entity.legacy_display.0 = state as u32,
                    (12, super::MetaValue::Int(offset)) => entity.legacy_display.1 = offset,
                    (13, super::MetaValue::Bool(shown)) => entity.legacy_display.2 = shown,
                    _ => {}
                }
                let (state, offset, shown) = entity.legacy_display;
                entity.display_block = shown.then_some(state);
                entity.display_offset = shown.then_some(offset);
            }
        }
        // `AbstractBoat.DATA_ID_BUBBLE_TIME`, after the paddles.
        if boat(entity.kind).is_some() {
            let after_paddles = if crate::version::session_protocol() >= 768 {
                13
            } else {
                14
            };
            if let (true, super::MetaValue::Int(time)) = (index == after_paddles, value) {
                entity.bubble_time = time;
            }
        }
        let super::MetaValue::Bool(flag) = value else {
            return;
        };
        if entity.kind == EntityKind::WitherSkull && index == 8 {
            entity.dangerous = flag;
        }
        if boat(entity.kind).is_some() {
            let first = if crate::version::session_protocol() >= 768 {
                11
            } else {
                12
            };
            if let Some(side) = index.checked_sub(first).filter(|side| *side < 2) {
                entity.paddling[usize::from(side)] = flag;
            }
        }
    }

    /// Entity event 4 on a pair of evoker fangs
    /// (`EvokerFangs.handleEntityEvent`): the bite starts. Where they are,
    /// for the snap's sound.
    pub fn start_bite(&mut self, id: i32) -> Option<Position> {
        let fangs = self.entities.get_mut(&id)?;
        if fangs.kind != EntityKind::EvokerFangs {
            return None;
        }
        fangs.fangs_life = Some(FANGS_LIFE_TICKS);
        Some(fangs.position)
    }

    /// The client `tick` of each that isn't a vehicle; the particles they
    /// leave this tick.
    pub fn tick(&mut self) -> Vec<Trail> {
        let mut trails = Vec::new();
        for entity in self.entities.values_mut() {
            if is_vehicle(entity.kind) {
                continue;
            }
            entity.set_was_at(entity.at());
            entity.age = entity.age.saturating_add(1);
            match entity.kind {
                // `ShulkerBullet.tick`: straight on, sparkling behind.
                EntityKind::ShulkerBullet => {
                    entity.position = (*entity.position + entity.velocity).into();
                    rotate_towards_movement(entity, 0.5);
                    trails.push(Trail::EndRod(
                        *entity.position - entity.velocity + DVec3::new(0.0, 0.15, 0.0),
                    ));
                }
                // `AbstractHurtingProjectile.tick`: it speeds up along its
                // flight and sheds some of that speed, then moves.
                EntityKind::WitherSkull | EntityKind::DragonFireball => {
                    let inertia = if entity.dangerous { 0.73f32 } else { 0.95f32 };
                    let v = entity.velocity;
                    entity.velocity = (v + v.normalize_or_zero() * entity.acceleration_power)
                        * f64::from(inertia);
                    entity.position = (*entity.position + entity.velocity).into();
                    rotate_towards_movement(entity, 0.2);
                    let behind = *entity.position + DVec3::new(0.0, 0.5, 0.0);
                    trails.push(if entity.kind == EntityKind::DragonFireball {
                        Trail::DragonBreath(behind)
                    } else {
                        Trail::Smoke(behind)
                    });
                }
                // `LlamaSpit.tick`: an arc, turning to face it.
                EntityKind::LlamaSpit => {
                    let v = entity.velocity;
                    let flat = (v.x * v.x + v.z * v.z).sqrt();
                    let target_y = v.x.atan2(v.z).to_degrees() as f32;
                    let target_x = v.y.atan2(flat).to_degrees() as f32;
                    entity.y_rot = super::lerp_angle(entity.y_rot, target_y, 0.2);
                    entity.x_rot = super::lerp_angle(entity.x_rot, target_x, 0.2);
                    entity.position = (*entity.position + v).into();
                    entity.velocity = v * f64::from(0.99f32);
                    entity.velocity.y -= 0.06;
                }
                // `EvokerFangs.tick`: twelve crits as the jaws meet.
                EntityKind::EvokerFangs => {
                    if let Some(life) = &mut entity.fangs_life {
                        *life -= 1;
                        if *life == 14 {
                            let spread = || fastrand::f64() * 2.0 - 1.0;
                            for _ in 0..12 {
                                let at = *entity.position
                                    + DVec3::new(
                                        spread() * 0.25,
                                        0.05 + fastrand::f64(),
                                        spread() * 0.25,
                                    );
                                let speed = DVec3::new(
                                    spread() * 0.3,
                                    0.3 + fastrand::f64() * 0.3,
                                    spread() * 0.3,
                                );
                                trails.push(Trail::Crit(at, speed));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        trails
    }

    pub fn remove(&mut self, ids: &[i32]) {
        for id in ids {
            self.entities.remove(id);
        }
    }

    pub fn clear(&mut self) {
        self.entities.clear();
    }
}

/// `ProjectileUtil.rotateTowardsMovement`: `share` of the way from where it
/// faced to where it flies.
fn rotate_towards_movement(entity: &mut ModelEntity, share: f32) {
    let v = entity.velocity;
    if v.length_squared() == 0.0 {
        return;
    }
    let flat = (v.x * v.x + v.z * v.z).sqrt();
    let target_y = v.z.atan2(v.x).to_degrees() as f32 + 90.0;
    let target_x = flat.atan2(v.y).to_degrees() as f32 - 90.0;
    entity.y_rot = super::lerp_angle(entity.prev_y_rot, target_y, share);
    entity.x_rot = super::lerp_angle(entity.prev_x_rot, target_x, share);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A boat glides to where the server moves it over three ticks, turns
    /// the short way, rows the paddle it is told to, and seats its rider a
    /// third of the way up its box.
    #[test]
    fn vehicles_glide_and_boats_row() {
        let mut store = store_with(EntityKind::OakBoat, DVec3::ZERO);
        let boat = store.entities.get_mut(&1).unwrap();
        boat.moved(Some(DVec3::X * 3.0), Some((270.0, 0.0)), &[], false, false);
        store.apply_entity_data(1, 11, crate::entity::MetaValue::Bool(true));
        tick_boat(&mut store);
        let boat = &store.entities[&1];
        assert_eq!(boat.position.x, 1.0);
        assert_eq!(boat.y_rot, -30.0);
        assert_eq!(boat.rowing_time(1.0), [PADDLE_STEP, 0.0]);
        assert_eq!(boat.rowing_time(0.0), [0.0, 0.0]);
        tick_boat(&mut store);
        tick_boat(&mut store);
        let boat = &store.entities[&1];
        assert!((boat.position.x - 3.0).abs() < 1e-9 && (boat.y_rot + 90.0).abs() < 1e-4);
        assert_eq!(
            store.seat(1, 7, None),
            Some(DVec3::new(boat.position.x, 64.1875, 0.0))
        );
        // Hit, it tips: ten ticks of wobble, the first of them gone by the
        // time it is drawn, and none once they are spent.
        store.apply_entity_data(1, 8, crate::entity::MetaValue::Int(10));
        store.apply_entity_data(1, 9, crate::entity::MetaValue::Int(-1));
        store.apply_entity_data(1, 10, crate::entity::MetaValue::Float(20.0));
        let tip = store.entities[&1].hurt_wobble_deg(0.0);
        assert!((tip + 10.0_f32.sin() * 10.0 * 20.0 / 10.0).abs() < 1.0e-4);
        for _ in 0..10 {
            tick_boat(&mut store);
        }
        assert_eq!(store.entities[&1].hurt_wobble_deg(0.0), 0.0);
        // Over a bubble column it rocks, more with each tick, and settles
        // once it is off it.
        store.apply_entity_data(1, 13, crate::entity::MetaValue::Int(60));
        for _ in 0..3 {
            tick_boat(&mut store);
        }
        assert!(store.entities[&1].bubble_angle(1.0).abs() > 0.1);
        store.apply_entity_data(1, 13, crate::entity::MetaValue::Int(0));
        for _ in 0..3 {
            tick_boat(&mut store);
        }
        assert_eq!(store.entities[&1].bubble_angle(1.0), 0.0);
        // Two aboard: the rower forward of the middle, the other aft (the
        // boat faces west here, so forward is along -x... east is +x).
        store.set_passengers(1, &[7, 8]);
        let (rower, other) = (
            store.seat(1, 7, None).unwrap(),
            store.seat(1, 8, Some(EntityKind::Cow)).unwrap(),
        );
        let boat = &store.entities[&1];
        let bow = DVec3::new(
            -f64::from(boat.y_rot).to_radians().sin(),
            0.0,
            f64::from(boat.y_rot).to_radians().cos(),
        );
        assert!((rower - *boat.position).dot(bow) > 0.19);
        assert!(((other - *boat.position).dot(bow) + 0.4).abs() < 1.0e-6);
        store.set_passengers(1, &[7]);
        store.apply_entity_data(1, 11, crate::entity::MetaValue::Bool(false));
        tick_boat(&mut store);
        assert_eq!(store.entities[&1].rowing_time(0.5), [0.0, 0.0]);

        assert_eq!(
            boat_of(EntityKind::DarkOakChestBoat),
            ("dark_oak", true, false)
        );
        assert_eq!(boat_of(EntityKind::BambooRaft), ("bamboo", false, true));
        assert_eq!(minecart(EntityKind::Minecart), Some(None));
        assert_eq!(
            minecart(EntityKind::HopperMinecart)
                .unwrap()
                .unwrap()
                .offset,
            1
        );
        assert!(minecart(EntityKind::OakBoat).is_none());

        fn boat_of(kind: EntityKind) -> (&'static str, bool, bool) {
            super::boat(kind).unwrap()
        }
    }

    /// A cart on flat rails sits a sixteenth above the block's floor on
    /// the rail's line, on a slope climbs with it, and off the rails has
    /// no place.
    #[test]
    fn a_cushion_seats_one_on_its_top() {
        use crate::player::entity_use::Thing;

        let mut store = ModelEntityStore::default();
        store.spawn(
            1,
            EntityKind::Cushion,
            DVec3::new(0.5, 64.5, 0.5).into(),
            DVec3::ZERO,
            90.0,
            0.0,
        );
        store.apply_entity_data(1, 8, super::super::MetaValue::Int(14));
        assert_eq!(store.entities[&1].color, 14);
        assert_eq!(store.seat(1, 7, None), Some(DVec3::new(0.5, 64.75, 0.5)));
        let (aabb, thing) = store.entities[&1].pick_box().unwrap();
        assert_eq!(aabb.min, DVec3::new(0.0, 64.5, 0.0));
        assert_eq!(aabb.max, DVec3::new(1.0, 64.75, 1.0));
        assert_eq!(thing, Thing::Cushion { ridden: false });
        store.set_passengers(1, &[7]);
        let (_, thing) = store.entities[&1].pick_box().unwrap();
        assert_eq!(thing, Thing::Cushion { ridden: true });
        assert!(store.entities[&1].boat_box().is_none());
    }

    #[test]
    fn carts_find_their_place_on_the_rails() {
        let rails = |[x, y, z]: [i32; 3]| match (x, y, z) {
            (0, 64, 0) => rail_exits("north_south"),
            (0, 64, 1) => rail_exits("ascending_south"),
            (5, 64, 5) => rail_exits("south_east"),
            _ => None,
        };
        let on = pos_on_rail(&rails, DVec3::new(0.3, 64.2, 0.25)).unwrap();
        assert_eq!(on, DVec3::new(0.5, 64.0625, 0.25));
        // Half way up the slope to the south, half a block higher.
        let slope = pos_on_rail(&rails, DVec3::new(0.5, 64.5, 1.5)).unwrap();
        assert!((slope - DVec3::new(0.5, 64.5625, 1.5)).length() < 1e-9);
        // A curve cuts the corner: its middle is a quarter in from both.
        let curve = pos_on_rail(&rails, DVec3::new(5.75, 64.0, 5.75)).unwrap();
        assert!((curve - DVec3::new(5.75, 64.0625, 5.75)).length() < 1e-9);
        assert!(pos_on_rail(&rails, DVec3::new(9.0, 64.0, 9.0)).is_none());

        // Ahead of a cart at the flat rail's south end is the slope.
        let ahead = pos_on_rail_offset(&rails, DVec3::new(0.5, 64.0, 0.9), 0.3).unwrap();
        assert!(ahead.z > 1.0 && ahead.y > 64.0625);
        let behind = pos_on_rail_offset(&rails, DVec3::new(0.5, 64.0, 0.9), -0.3).unwrap();
        assert!((behind - DVec3::new(0.5, 64.0625, 0.6)).length() < 1e-9);
    }

    /// Villagers sit on the floor of a minecart, everybody else on its seat,
    /// and nobody lower than another in a boat.
    #[test]
    fn villagers_sit_lower_in_a_minecart() {
        let up = |kind, mob| store_with(kind, DVec3::ZERO).seat(1, 7, mob).unwrap().y;
        for trader in [EntityKind::Villager, EntityKind::WanderingTrader] {
            assert_eq!(up(EntityKind::Minecart, Some(trader)), 64.0);
            assert_eq!(up(EntityKind::OakBoat, Some(trader)), 64.1875);
        }
        assert_eq!(up(EntityKind::Minecart, Some(EntityKind::Pig)), 64.1875);
        assert_eq!(up(EntityKind::Minecart, None), 64.1875);
    }

    fn store_with(kind: EntityKind, velocity: DVec3) -> ModelEntityStore {
        let mut store = ModelEntityStore::default();
        store.spawn(1, kind, Position::new(0.0, 64.0, 0.0), velocity, 0.0, 0.0);
        store
    }

    /// A tick of vehicle 1, which the server moves, in an empty world.
    fn tick_boat(store: &mut ModelEntityStore) {
        let chunks = crate::world::chunk::ChunkStore::new(2);
        let table = crate::world::block::BlockStateTable::native();
        let place = Place {
            world: crate::physics::collision::CollisionWorld::new(&chunks, table),
            fast_lava: false,
        };
        let vehicle = store.entities.get_mut(&1).unwrap();
        assert_eq!(vehicle.tick_vehicle(place, false), None);
    }

    /// A boat the server moves is at rest whatever speed it has, and stands
    /// where the server says it does; a projectile is there at once.
    #[test]
    fn the_server_moves_what_nobody_rows() {
        let mut store = store_with(EntityKind::OakBoat, DVec3::X);
        let boat = store.entities.get_mut(&1).unwrap();
        boat.moved(None, None, &[], true, false);
        tick_boat(&mut store);
        let boat = &store.entities[&1];
        assert_eq!((boat.velocity, boat.drive.on_ground), (DVec3::ZERO, true));

        let mut store = store_with(EntityKind::ShulkerBullet, DVec3::X);
        let bullet = store.entities.get_mut(&1).unwrap();
        bullet.moved(Some(DVec3::X), Some((90.0, 0.0)), &[], false, false);
        assert_eq!((bullet.position.x, bullet.y_rot), (1.0, 90.0));
    }

    /// A cart takes up the speed it was last told whenever it is sent on, but
    /// not when it is sent where it is going, and a teleport gives it another
    /// for once.
    #[test]
    fn a_cart_sent_on_is_as_fast_as_it_was_told() {
        let mut store = store_with(EntityKind::Minecart, DVec3::X);
        store.set_motion(1, DVec3::Z);
        let cart = store.entities.get_mut(&1).unwrap();
        cart.velocity = DVec3::ZERO;
        cart.moved(Some(DVec3::X), None, &[], true, false);
        assert_eq!(cart.velocity, DVec3::Z);
        cart.velocity = DVec3::ZERO;
        cart.moved(Some(DVec3::ZERO), None, &[], true, false);
        assert_eq!(cart.velocity, DVec3::ZERO);
        let (at, to) = (cart.at(), cart.goal());
        cart.teleported(at, DVec3::Y, at, true);
        assert_eq!(cart.velocity, DVec3::Y);
        cart.teleported(to, DVec3::Y, at, true);
        cart.moved(Some(DVec3::X), None, &[], true, false);
        assert_eq!(cart.velocity, DVec3::Z);
        tick_boat(&mut store);
        assert_eq!(store.entities[&1].velocity, DVec3::Z);
    }

    #[test]
    fn bullets_fly_straight_and_sparkle_behind() {
        let mut store = store_with(EntityKind::ShulkerBullet, DVec3::new(0.15, 0.0, 0.0));
        let trails = store.tick();
        let bullet = &store.entities[&1];
        assert_eq!(*bullet.position, DVec3::new(0.15, 64.0, 0.0));
        assert_eq!(trails, [Trail::EndRod(DVec3::new(0.0, 64.15, 0.0))]);
        // Flying +x is facing yaw 90 in a projectile's terms; it turns
        // half the way there each tick.
        assert_eq!(bullet.y_rot, 45.0);
        assert!(is_model_entity(bullet.kind) && !is_model_entity(EntityKind::Arrow));
    }

    #[test]
    fn skulls_speed_up_and_a_blue_one_drags() {
        let mut store = store_with(EntityKind::WitherSkull, DVec3::new(1.0, 0.0, 0.0));
        store.tick();
        let speed = store.entities[&1].velocity.x;
        assert!((speed - 1.1 * f64::from(0.95f32)).abs() < 1e-9);
        assert_eq!(store.entities[&1].position.x, speed);

        let mut store = store_with(EntityKind::WitherSkull, DVec3::new(1.0, 0.0, 0.0));
        store.apply_entity_data(1, 8, crate::entity::MetaValue::Bool(true));
        let trails = store.tick();
        assert!((store.entities[&1].velocity.x - 1.1 * f64::from(0.73f32)).abs() < 1e-9);
        assert!(matches!(trails[..], [Trail::Smoke(at)] if at.y == 64.5));

        // The dragon's fireball flies the same way, trailing its breath.
        let mut store = store_with(EntityKind::DragonFireball, DVec3::new(1.0, 0.0, 0.0));
        let trails = store.tick();
        assert!((store.entities[&1].velocity.x - 1.1 * f64::from(0.95f32)).abs() < 1e-9);
        assert!(matches!(trails[..], [Trail::DragonBreath(_)]));

        // A deflected one speeds up as the server now says it does.
        let mut store = store_with(EntityKind::WitherSkull, DVec3::new(1.0, 0.0, 0.0));
        store.set_acceleration_power(1, 0.5);
        store.tick();
        assert!((store.entities[&1].velocity.x - 1.5 * f64::from(0.95f32)).abs() < 1e-9);
    }

    #[test]
    fn spit_arcs() {
        let mut store = store_with(EntityKind::LlamaSpit, DVec3::new(0.5, 0.0, 0.0));
        store.tick();
        let spit = &store.entities[&1];
        assert_eq!(*spit.position, DVec3::new(0.5, 64.0, 0.0));
        assert!((spit.velocity.x - 0.5 * f64::from(0.99f32)).abs() < 1e-12);
        assert_eq!(spit.velocity.y, -0.06);
    }

    /// The bite runs 20 ticks from the event, throwing its crits 8 ticks in,
    /// and holds shut after.
    #[test]
    fn fangs_bite_when_told_to() {
        let mut store = store_with(EntityKind::EvokerFangs, DVec3::ZERO);
        store.tick();
        assert_eq!(store.entities[&1].bite_progress(0.5), 0.0);
        assert!(store.start_bite(1).is_some());
        assert_eq!(store.entities[&1].bite_progress(0.0), 0.0);
        let mut crits = Vec::new();
        for _ in 0..10 {
            crits.push(store.tick().len());
        }
        assert_eq!(crits, [0, 0, 0, 0, 0, 0, 0, 12, 0, 0]);
        assert!((store.entities[&1].bite_progress(0.0) - 0.5).abs() < 1e-6);
        for _ in 0..30 {
            store.tick();
        }
        assert_eq!(store.entities[&1].bite_progress(0.0), 1.0);

        // Fangs aren't sat on.
        assert!(store.seat(1, 7, None).is_none());
        // Only fangs bite.
        let mut store = store_with(EntityKind::LeashKnot, DVec3::ZERO);
        assert!(store.start_bite(1).is_none());
        // A knot sits in the middle of its block, three eighths up.
        assert_eq!(*store.entities[&1].position, DVec3::new(0.5, 64.375, 0.5));
    }
}
