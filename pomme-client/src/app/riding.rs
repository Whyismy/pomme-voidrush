//! The local player as a passenger: which of the vehicles under them this
//! client moves itself, how those tick, where everyone sits, and what the
//! server hears of it (`LocalPlayer.tick` and `rideTick`, and
//! `ClientPacketListener`'s vehicle packets).

use std::collections::HashMap;

use azalea_inventory::components::EquipmentSlot;
use azalea_registry::builtin::{EntityKind, ItemKind};
use glam::DVec3;
use pomme_protocol::entity::{PathStep, Relative};
use pomme_protocol::wire::{encode_move_vehicle, encode_paddle_boat};

use crate::app::core::{PlayerInputState, local_push_box};
use crate::app::phases::in_game::{GameState, display_seat};
use crate::entity::components::{LookDirection, Position};
use crate::entity::dimensions::EntityDimensions;
use crate::entity::display::DisplayEntity;
use crate::entity::glide::{Guided, Pose};
use crate::entity::model_entity::{self, ModelEntity, ModelEntityStore};
use crate::entity::{
    LivingEntity, entity_scale, is_abstract_horse, is_animal, living_entity_dimensions,
    vehicle_attachment, wrap_degrees,
};
use crate::net::sender::PacketSender;
use crate::physics::aabb::Aabb;
use crate::physics::boat::{self, Hull, RiderTurn};
use crate::physics::collision::CollisionWorld;
use crate::physics::movement::push_by_moving_piston;
use crate::physics::ridden::{self, Ride, Rider};
use crate::physics::vehicle::{Body, PROTOCOL_26_3, Place, turn_about};
use crate::position::BlockPos;
use crate::version::session_protocol;
use crate::world::block::BlockStateTable;
use crate::world::block::block_registry::BlockRegistry;
use crate::world::block_entity_anim::BlockEntityAnimStore;
use crate::world::border::WorldBorder;
use crate::world::chunk::ChunkStore;
use crate::world::piston::MovingPiston;

/// Vehicles on vehicles; more than anyone stacks.
pub(super) const MOST_VEHICLES: usize = 16;

/// What the local player keeps for riding.
#[derive(Default)]
pub struct Riding {
    /// The hotbar slot in hand, which leads a pig or a strider.
    pub slot: u8,
    /// Who rides the player.
    pub carried: Vec<i32>,
    /// `ClientPacketListener.removedPlayerVehicleId`: the vehicle the server
    /// removed under the player, until they board another or its id comes back.
    lost: Option<i32>,
}

impl Riding {
    pub fn lost(&self, id: i32) -> bool {
        self.lost == Some(id)
    }

    pub fn boarded(&mut self) {
        self.lost = None;
    }

    pub fn entity_added(&mut self, id: i32) {
        if self.lost(id) {
            self.lost = None;
        }
    }
}

/// Whether the client answers a teleport of the vehicle it lost, which moves
/// the player: from 26.3 on it no longer does (`handleTeleportEntity`).
pub fn echoes_lost_teleport(protocol: i32) -> bool {
    protocol < PROTOCOL_26_3
}

/// A change of place and speed the server sent for an entity.
#[derive(Clone, Copy, Debug)]
pub struct Moved {
    pub pose: Pose,
    pub velocity: DVec3,
    pub on_ground: bool,
}

impl Moved {
    /// `PositionMoveRotation.calculateAbsolute`: what the change comes to for
    /// something at `from` that goes as fast as `speed`, where it is
    /// `relative` to that.
    pub fn after(self, from: Pose, speed: DVec3, relative: Relative) -> Self {
        let add = |on: bool, from: f64| if on { from } else { 0.0 };
        let turn = |on: bool, from: f32| if on { from } else { 0.0 };
        let y_rot = self.pose.y_rot + turn(relative.y_rot, from.y_rot);
        let x_rot = (self.pose.x_rot + turn(relative.x_rot, from.x_rot)).clamp(-90.0, 90.0);
        let speed = if relative.rotate_delta {
            turn_about(speed, from.x_rot - x_rot, from.y_rot - y_rot)
        } else {
            speed
        };
        Self {
            pose: Pose {
                position: self.pose.position
                    + DVec3::new(
                        add(relative.x, from.position.x),
                        add(relative.y, from.position.y),
                        add(relative.z, from.position.z),
                    ),
                y_rot,
                x_rot,
            },
            velocity: self.velocity
                + DVec3::new(
                    add(relative.delta_x, speed.x),
                    add(relative.delta_y, speed.y),
                    add(relative.delta_z, speed.z),
                ),
            on_ground: self.on_ground,
        }
    }
}

/// Everything riders sit on beside the living.
pub struct Carriers<'a> {
    pub models: &'a ModelEntityStore,
    pub displays: &'a HashMap<i32, DisplayEntity>,
    pub positions: &'a HashMap<i32, Position>,
    pub player: (i32, Position, f32),
    pub game_time: i64,
}

impl Carriers<'_> {
    /// `Entity.getPassengerRidingPosition`: where `vehicle` holds `rider`,
    /// before the rider's own `getVehicleAttachmentPoint`.
    pub fn seat(
        &self,
        vehicle: i32,
        rider: i32,
        living: &HashMap<i32, LivingEntity>,
    ) -> Option<DVec3> {
        // A display's passenger attachment is its 0 x 0 box's top.
        if let Some(display) = self.displays.get(&vehicle) {
            return Some(display.position);
        }
        let animal = living.get(&rider).is_some_and(|e| is_animal(e.entity_type));
        if let Some(mount) = living.get(&vehicle) {
            let riders = &mount.passengers;
            let index = riders.iter().position(|&id| id == rider).unwrap_or(0);
            let seat = ridden::seat(mount, index, riders.len(), animal, self.game_time);
            return Some(*mount.position + seat);
        }
        self.models
            .seat(vehicle, rider, animal)
            .or_else(|| display_seat(vehicle, living, self.positions, self.player))
    }
}

/// Who sits on whom.
#[derive(Clone, Copy)]
pub(super) struct Rides<'a> {
    pub player: i32,
    /// What the player sits on, and who sits on them.
    pub vehicle: Option<i32>,
    pub carried: &'a [i32],
    /// What they have in either hand.
    pub hands: [Option<ItemKind>; 2],
    pub living: &'a HashMap<i32, LivingEntity>,
    pub models: &'a ModelEntityStore,
    pub protocol: i32,
}

impl<'a> Rides<'a> {
    pub fn is_player(self, id: i32) -> bool {
        let kind = |id| self.living.get(id).map(|entity| entity.entity_type);
        id == self.player || kind(&id) == Some(EntityKind::Player)
    }

    /// `Entity.getVehicle` of entity `id`.
    pub fn vehicle_of(self, id: i32) -> Option<i32> {
        if id == self.player {
            return self.vehicle;
        }
        match self.living.get(&id) {
            Some(mob) => mob.vehicle,
            None => self.models.entities.get(&id)?.vehicle,
        }
    }

    /// `Entity.getPassengers` of entity `id`.
    pub fn riders(self, id: i32) -> &'a [i32] {
        if id == self.player {
            return self.carried;
        }
        match self.living.get(&id) {
            Some(mob) => &mob.passengers,
            None => self.models.passengers(id),
        }
    }

    /// `Entity.getRootVehicle` of entity `id`.
    pub fn root_vehicle(self, id: i32) -> i32 {
        std::iter::successors(Some(id), |&id| self.vehicle_of(id))
            .take(MOST_VEHICLES)
            .last()
            .unwrap_or(id)
    }

    /// What the player sits on, what that sits on and so on.
    fn vehicles(self) -> impl Iterator<Item = i32> + 'a {
        std::iter::successors(self.vehicle, move |&id| self.vehicle_of(id)).take(MOST_VEHICLES)
    }

    /// What player `id` has in either hand.
    fn hands_of(self, id: i32) -> [Option<ItemKind>; 2] {
        if id == self.player {
            return self.hands;
        }
        let player = self.living.get(&id);
        [EquipmentSlot::Mainhand, EquipmentSlot::Offhand]
            .map(|slot| player?.equipment(slot).map(|stack| stack.kind()))
    }

    /// Whether `rider` controls `vehicle` (`getControllingPassenger`).
    fn steers(self, rider: i32, vehicle: i32) -> bool {
        if self.riders(vehicle).first() != Some(&rider) {
            return false;
        }
        let mob = self.living.get(&rider);
        if let Some(mount) = self.living.get(&vehicle) {
            if self.is_player(rider) {
                return ridden::obeys(mount, self.hands_of(rider));
            }
            // `Mob.getControllingPassenger`.
            let led = is_mob(mount.entity_type) && !mount.no_ai;
            return led && mob.is_some_and(|mob| leads(mob.entity_type));
        }
        // `AbstractBoat.getControllingPassenger`: whoever lives, from 26.3 on
        // only a player.
        let vehicle = self.models.entities.get(&vehicle);
        vehicle.is_some_and(|vehicle| model_entity::boat(vehicle.kind).is_some())
            && (self.is_player(rider) || mob.is_some() && self.protocol < PROTOCOL_26_3)
    }

    /// The vehicles under the player that this client moves
    /// (`isLocalInstanceAuthoritative`), the one they sit on first: a
    /// vehicle's controlling passenger must itself be this client's.
    fn driven(self) -> impl Iterator<Item = i32> + 'a {
        let mut rider = self.player;
        self.vehicles()
            .take_while(move |&id| self.steers(std::mem::replace(&mut rider, id), id))
    }
}

fn is_mob(kind: EntityKind) -> bool {
    use EntityKind::{ArmorStand, Mannequin, Player};
    !matches!(kind, ArmorStand | Mannequin | Player)
}

/// Whether a mob that sits first on another leads it
/// (`Mob.canControlVehicle`), as all but the `NON_CONTROLLING_RIDER`s do.
fn leads(kind: EntityKind) -> bool {
    use EntityKind::{MagmaCube, Slime, SulfurCube};
    is_mob(kind) && !matches!(kind, MagmaCube | Slime | SulfurCube)
}

/// `AbstractBoat.positionRider`: mob `id` in `boat` turns with it, an animal
/// in a full one sits across it. From 26.3 on a mob faces ahead, and only one
/// that this client moves (`driven`) turns its head along.
fn turn_with_boat(
    rider: &mut LivingEntity,
    id: i32,
    boat: &ModelEntity,
    driven: bool,
    protocol: i32,
) {
    let seats = match model_entity::boat(boat.kind) {
        Some((_, chest, _)) if rider.entity_type != EntityKind::Breeze => 2 - usize::from(chest),
        _ => return,
    };
    let across = is_animal(rider.entity_type) && boat.passengers.len() == seats;
    let across = match id % 2 {
        _ if !across => 0.0,
        0 => 90.0,
        _ => 270.0,
    };
    let turned = boat.drive.delta_rotation;
    let (mut y_rot, x_rot) = (rider.look_dir.y_rot_deg(), rider.look_dir.x_rot_deg());
    if protocol < PROTOCOL_26_3 {
        y_rot = boat::rider_look(boat.y_rot, y_rot + turned);
        rider.body_y_rot_deg = boat.y_rot + across;
        rider.head_y_rot_deg = y_rot + across;
    } else {
        if driven {
            y_rot += turned;
            rider.head_y_rot_deg += turned;
        }
        let ahead = boat.y_rot + across;
        rider.body_y_rot_deg = ahead;
        if rider.entity_type == EntityKind::Player {
            y_rot = boat::rider_look(ahead, y_rot);
        } else {
            y_rot = ahead;
            // `Mob.clampHeadRotationToBody`.
            let off = wrap_degrees(ahead - rider.head_y_rot_deg);
            rider.head_y_rot_deg += off - off.clamp(-75.0, 75.0);
        }
    }
    rider.look_dir = LookDirection::new(y_rot, x_rot);
}

/// `isPushable`: whether boats and minecarts bump into `mob`, and whatever
/// touches it moves it.
pub(super) fn is_pushable(mob: &LivingEntity, chunks: &ChunkStore, blocks: &BlockRegistry) -> bool {
    mob.is_pushable(|| {
        let at = mob.position.floor().as_ivec3();
        let at = BlockPos::new(at.x, at.y, at.z);
        let table = blocks.block_state_table();
        ridden::on_climbable(mob.entity_type, at, chunks, table, blocks.tags())
    })
}

/// The level as something moving through it finds it, `entities` in its way.
pub(super) fn world_of<'a>(
    chunks: &'a ChunkStore,
    table: BlockStateTable,
    moving: &'a BlockEntityAnimStore,
    border: &'a WorldBorder,
    entities: &'a [Aabb],
) -> CollisionWorld<'a> {
    CollisionWorld {
        border: Some(border),
        entities,
        ..CollisionWorld::with_block_entities(chunks, table, moving)
    }
}

impl GameState {
    /// `Level.getGameTime`.
    pub fn game_time(&self) -> i64 {
        self.sky_state.game_time as i64
    }

    fn carriers(&self) -> Carriers<'_> {
        Carriers {
            models: &self.model_entities,
            displays: &self.display_store.displays,
            positions: &self.entity_positions,
            player: (
                self.player.entity_id,
                self.player.position,
                self.player.eye_height,
            ),
            game_time: self.game_time(),
        }
    }

    pub(super) fn rides(&self) -> Rides<'_> {
        let hands = self.player.inventory.hand_stacks(self.riding.slot);
        Rides {
            player: self.player.entity_id,
            vehicle: self.riding_vehicle_id,
            carried: &self.riding.carried,
            hands: hands.map(|stack| stack.map(|stack| stack.kind)),
            living: &self.entity_store.living,
            models: &self.model_entities,
            protocol: session_protocol(),
        }
    }

    fn vehicle_slot(&mut self, id: i32) -> Option<&mut Option<i32>> {
        if id == self.player.entity_id {
            return Some(&mut self.riding_vehicle_id);
        }
        match self.entity_store.living.get_mut(&id) {
            Some(mob) => Some(&mut mob.vehicle),
            None => (self.model_entities.entities.get_mut(&id)).map(|entity| &mut entity.vehicle),
        }
    }

    /// `hasIndirectPassenger` of the local player.
    pub fn rides_on(&self, vehicle: i32) -> bool {
        self.rides().vehicles().any(|id| id == vehicle)
    }

    /// Whatever has the id `id` and glides where the server puts it.
    pub(super) fn guided(&self, id: i32) -> Option<&dyn Guided> {
        match self.entity_store.living.get(&id) {
            Some(mob) => Some(mob),
            None => (self.model_entities.entities.get(&id)).map(|entity| entity as &dyn Guided),
        }
    }

    fn guided_mut(&mut self, id: i32) -> Option<&mut dyn Guided> {
        match self.entity_store.living.get_mut(&id) {
            Some(mob) => Some(mob),
            None => {
                (self.model_entities.entities.get_mut(&id)).map(|entity| entity as &mut dyn Guided)
            }
        }
    }

    /// The player at the reins or the oars of `vehicle`, if one is.
    fn steersman(&self, vehicle: i32) -> Option<i32> {
        let rides = self.rides();
        let rider = *rides.riders(vehicle).first()?;
        (rides.is_player(rider) && rides.steers(rider, vehicle)).then_some(rider)
    }

    /// What entity `id` could bump into in its tick, which one that goes where
    /// the server puts it only asks about once something else has moved it.
    pub(super) fn bumps_into(&self, id: i32, driven: bool) -> Vec<Aabb> {
        let strayed = |it: &dyn Guided| it.glide().strayed(it.at().position);
        if driven || self.guided(id).is_some_and(strayed) {
            self.obstacles(id)
        } else {
            Vec::new()
        }
    }

    fn boat(&self, id: i32) -> Option<&ModelEntity> {
        self.model_entities
            .entities
            .get(&id)
            .filter(|vehicle| model_entity::boat(vehicle.kind).is_some())
    }

    /// The vehicles under the player that this client moves.
    pub(super) fn driven_vehicles(&self) -> impl Iterator<Item = i32> {
        self.rides().driven()
    }

    /// Whether this client moves entity `id`, whatever the server says.
    pub fn drives_vehicle(&self, id: i32) -> bool {
        self.driven_vehicles().any(|driven| driven == id)
    }

    /// The vehicle under all others, if this client moves it.
    fn driven_root(&self) -> Option<i32> {
        let root = self.rides().vehicles().last()?;
        self.drives_vehicle(root).then_some(root)
    }

    /// `LocalPlayer.getControlledVehicle`.
    fn controlled_vehicle(&self) -> Option<i32> {
        self.riding_vehicle_id
            .filter(|&id| self.rides().steers(self.player.entity_id, id))
    }

    /// The boat the local player is at the oars of.
    pub fn rowed_boat(&self) -> Option<i32> {
        self.controlled_vehicle()
            .filter(|&id| self.boat(id).is_some())
    }

    fn controlled_mount(&self) -> Option<&LivingEntity> {
        self.controlled_vehicle()
            .and_then(|id| self.entity_store.living.get(&id))
    }

    /// `LocalPlayer.jumpableVehicle() != null`.
    pub fn riding_jumpable_vehicle(&self) -> bool {
        self.controlled_mount()
            .is_some_and(|mount| ridden::can_jump(mount, self.game_time()))
    }

    /// Whether the jump key charges the vehicle's jump: it can jump and has
    /// got over the last one (`getJumpCooldown`).
    pub fn charges_ride_jump(&self) -> bool {
        self.controlled_mount()
            .is_some_and(|mount| ridden::charges_jump(mount, self.game_time()))
    }

    /// `PlayerRideableJumping.onPlayerJump`.
    pub fn jump_vehicle(&mut self, amount: i32) {
        if let Some(id) = self.controlled_vehicle()
            && let Some(mount) = self.entity_store.living.get_mut(&id)
        {
            ridden::on_player_jump(mount, amount);
        }
    }

    /// `LocalPlayer.sendOpenInventory`: the server opens the inventory of what
    /// the player rides.
    pub fn ask_for_ride_inventory(&self, sender: &PacketSender) {
        use azalea_protocol::packets::game::ServerboundGamePacket;
        use azalea_protocol::packets::game::s_player_command::{Action, ServerboundPlayerCommand};
        sender.send(ServerboundGamePacket::PlayerCommand(
            ServerboundPlayerCommand {
                id: azalea_core::entity_id::MinecraftEntityId(self.player.entity_id),
                action: Action::OpenInventory,
                data: 0,
            },
        ));
    }

    /// `LocalPlayer.vehicleCanSprint`: only a camel lets its rider sprint.
    pub fn vehicle_can_sprint(&self) -> bool {
        self.controlled_mount()
            .is_some_and(|mount| ridden::is_camel(mount.entity_type))
    }

    /// `Entity.positionRider` for the local player, less their
    /// `getVehicleAttachmentPoint`.
    pub fn riding_seat(&self) -> Option<DVec3> {
        let seat = self.carriers().seat(
            self.riding_vehicle_id?,
            self.player.entity_id,
            &self.entity_store.living,
        )?;
        Some(seat - DVec3::Y * vehicle_attachment(EntityKind::Player))
    }

    /// What entity `id` bumps into that isn't a block: a boat or minecart into
    /// whatever can be pushed too (`AbstractBoat.canVehicleCollide`), anything
    /// else only into what `canBeCollidedWith`.
    fn obstacles(&self, id: i32) -> Vec<Aabb> {
        let Some(at) = self.guided(id).map(|entity| entity.at().position) else {
            return Vec::new();
        };
        let near = |aabb: &Aabb| {
            aabb.min.distance_squared(at) < 144.0 && aabb.max.distance_squared(at) < 144.0
        };
        let rides = self.rides();
        let own = rides.root_vehicle(id);
        let mover = self.entity_store.living.get(&id);
        let rolls = mover.is_none();
        let solid = |mob: &LivingEntity| match mob.entity_type {
            EntityKind::Shulker => mob.health > 0.0,
            EntityKind::HappyGhast => mob.health > 0.0 && ridden::blocks_way(mob, mover),
            _ => false,
        };
        let mobs = (self.entity_store.living.iter()).filter_map(|(id, mob)| {
            let aabb = living_entity_dimensions(mob).make_bounding_box(*mob.position);
            let bumps = || {
                let (chunks, blocks) = (&self.chunk_store, &self.block_registry);
                solid(mob) || rolls && is_pushable(mob, chunks, blocks)
            };
            (near(&aabb) && bumps()).then_some((*id, aabb))
        });
        let vehicles = (self.model_entities.entities.iter())
            .filter(|(_, other)| match rolls {
                true => model_entity::is_vehicle(other.kind),
                false => model_entity::boat(other.kind).is_some(),
            })
            .filter_map(|(id, other)| Some((*id, other.pick_box()?.0)))
            .filter(|(_, aabb)| near(aabb));
        let player = (rolls.then(|| local_push_box(self)).flatten())
            .map(|aabb| (self.player.entity_id, aabb));
        mobs.chain(vehicles)
            .chain(player)
            .filter(|(id, _)| rides.root_vehicle(*id) != own)
            .map(|(_, aabb)| aabb)
            .collect()
    }

    /// `AbstractBoat.tick` or `AbstractMinecart.tick` for `id`. The server
    /// hears how the player rows.
    pub(super) fn tick_vehicle(
        &mut self,
        id: i32,
        vehicle: Option<i32>,
        driven: bool,
        sender: &PacketSender,
    ) {
        let obstacles = self.bumps_into(id, driven);
        let place = Place {
            world: world_of(
                &self.chunk_store,
                self.block_registry.block_state_table(),
                &self.block_entity_anim,
                &self.world_border,
                &obstacles,
            ),
            fast_lava: self.player.fast_lava,
        };
        let Some(entity) = self.model_entities.entities.get_mut(&id) else {
            return;
        };
        if vehicle.is_some() {
            // `Entity.rideTick`.
            entity.velocity = DVec3::ZERO;
        }
        if let Some([left, right]) = entity.tick_vehicle(place, driven) {
            sender.send_raw(encode_paddle_boat(left, right));
        }
    }

    /// The tick of mount `id`, or of what a mount sits on, as far as it moves
    /// it: with the keys the player had after their last tick, and the look
    /// of this one.
    pub(super) fn tick_mount(&mut self, id: i32, driven: bool) {
        let rider = self.steersman(id).map(|rider| {
            let still = Rider {
                look: self.player.look_dir,
                forward: 0.0,
                strafe: 0.0,
                jumping: false,
                sprinting: false,
            };
            match self.entity_store.living.get(&rider) {
                // The keys of other players are theirs to know.
                Some(player) => Rider {
                    look: player.look_dir,
                    ..still
                },
                None => Rider {
                    forward: self.player.move_forward,
                    strafe: self.player.move_strafe,
                    jumping: self.last_sent_input.jump,
                    sprinting: self.player.sprinting,
                    ..still
                },
            }
        });
        let vehicle = self.rides().vehicle_of(id);
        let obstacles = self.bumps_into(id, driven);
        let ride = Ride {
            boat: vehicle.and_then(|vehicle| self.hull(vehicle)),
            strider: vehicle
                .and_then(|vehicle| self.entity_store.living.get(&vehicle))
                .and_then(ridden::strider_is_cold),
            driven,
            game_time: self.game_time(),
            tags: self.block_registry.tags(),
            place: Place {
                world: world_of(
                    &self.chunk_store,
                    self.block_registry.block_state_table(),
                    &self.block_entity_anim,
                    &self.world_border,
                    &obstacles,
                ),
                fast_lava: self.player.fast_lava,
            },
        };
        if let Some(mount) = self.entity_store.living.get_mut(&id) {
            ridden::tick(mount, rider.as_ref(), ride);
        }
    }

    /// The end of `rideTick` for `id`, which sits on `vehicle`
    /// (`Entity.positionRider`).
    pub(super) fn seat_rider(&mut self, id: i32, vehicle: i32, driven: bool) {
        let seat = self.carriers().seat(vehicle, id, &self.entity_store.living);
        // `AbstractHorse.positionRider`, and a chicken's.
        let body = (self.entity_store.living.get(&vehicle))
            .filter(|mount| {
                is_abstract_horse(mount.entity_type) || mount.entity_type == EntityKind::Chicken
            })
            .map(|mount| mount.body_y_rot_deg);
        let Some(rider) = self.entity_store.living.get_mut(&id) else {
            if let Some((rider, seat)) = self.model_entities.entities.get_mut(&id).zip(seat) {
                rider.position = seat.into();
            }
            return;
        };
        if let Some(seat) = seat {
            let size = f64::from(rider.age_scale()) * f64::from(entity_scale(rider));
            let height = vehicle_attachment(rider.entity_type) * size;
            rider.position = (seat - DVec3::Y * height).into();
        }
        rider.mount.land();
        rider.body_y_rot_deg = body.unwrap_or(rider.body_y_rot_deg);
        if let Some(boat) = self.model_entities.entities.get(&vehicle) {
            turn_with_boat(rider, id, boat, driven, session_protocol());
        }
    }

    /// `PistonMovingBlockEntity.tick` for the living and the vehicles: the
    /// block moving at `pos` pushes them along until it has come as far as
    /// `progress`, whoever moves them otherwise.
    pub fn push_entities(&mut self, pos: BlockPos, piston: &MovingPiston, progress: f32) {
        let tick = self.tick_count;
        let block = Aabb::block(pos.x, pos.y, pos.z);
        let reach = Aabb::new(block.min - 2.0, block.max + 2.0);
        let close = |at: Position| at.distance_squared(block.min) < 24.0 * 24.0;
        let living = (self.entity_store.living.iter())
            .filter(|(_, mob)| close(mob.position) && !mob.is_armor_stand_marker())
            .map(|(id, mob)| {
                let aabb = living_entity_dimensions(mob).make_bounding_box(*mob.position);
                (*id, aabb)
            });
        let vehicles = (self.model_entities.entities.iter())
            .filter(|(_, other)| close(other.position) && model_entity::is_vehicle(other.kind))
            .filter_map(|(id, other)| Some((*id, other.pick_box()?.0)));
        let pushed: Vec<i32> = living
            .chain(vehicles)
            .filter(|(_, aabb)| aabb.intersects(&reach))
            .map(|(id, _)| id)
            .collect();
        for id in pushed {
            let driven = self.drives_vehicle(id);
            let steered = self.steersman(id).is_some();
            let obstacles = self.obstacles(id);
            let boat = (self.rides().vehicle_of(id)).and_then(|vehicle| self.hull(vehicle));
            let place = Place {
                world: world_of(
                    &self.chunk_store,
                    self.block_registry.block_state_table(),
                    &self.block_entity_anim,
                    &self.world_border,
                    &obstacles,
                ),
                fast_lava: self.player.fast_lava,
            };
            let push = |body: &mut Body| {
                body.driven = driven;
                push_by_moving_piston(body, place, pos, piston, progress, tick);
            };
            if let Some(mob) = self.entity_store.living.get_mut(&id) {
                let from = *mob.position;
                ridden::moved_by(mob, steered, boat, push);
                let (at, dims) = (*mob.position, living_entity_dimensions(mob));
                mob.glide.moved(at - from, at.y, dims, place.world);
            } else if let Some(vehicle) = self.model_entities.entities.get_mut(&id) {
                let (from, speed) = (*vehicle.position, vehicle.velocity);
                let dims = EntityDimensions::of(vehicle.kind);
                let (at, speed) = vehicle.drive.moved_by(dims, from, speed, push);
                (vehicle.position, vehicle.velocity) = (at.into(), speed);
                vehicle.glide.moved(at - from, at.y, dims, place.world);
            }
        }
    }

    /// `ClientboundSetPassengersPacket`: `riders` sit on `vehicle` now, of
    /// those that are here, and nobody else does.
    pub fn board(&mut self, vehicle: i32, riders: &[i32]) {
        self.entity_store.set_passengers(vehicle, riders);
        self.model_entities.set_passengers(vehicle, riders);
        if riders.contains(&self.player.entity_id) {
            self.player.stand_up();
        }
        if vehicle == self.player.entity_id {
            self.riding.carried = riders.to_vec();
        } else {
            self.riding.carried.retain(|rider| !riders.contains(rider));
        }
    }

    /// `handleRemoveEntities`: the entities `ids` are gone, and whoever sat on
    /// one is off it, the player and what they ride too.
    pub fn lose_vehicles(&mut self, ids: &[i32]) {
        for &id in ids {
            let mut rider = self.player.entity_id;
            let carried = self.rides().vehicles().any(|vehicle| {
                let here = vehicle == id;
                if !here {
                    rider = vehicle;
                }
                here
            });
            if carried {
                self.riding.lost = Some(id);
                self.dismount(rider);
            }
        }
        let lost = |id: &i32| ids.contains(id);
        for mob in self.entity_store.living.values_mut() {
            mob.vehicle = mob.vehicle.filter(|vehicle| !lost(vehicle));
            mob.passengers.retain(|rider| !lost(rider));
        }
        for entity in self.model_entities.entities.values_mut() {
            entity.vehicle = entity.vehicle.filter(|vehicle| !lost(vehicle));
            entity.passengers.retain(|rider| !lost(rider));
        }
        self.riding.carried.retain(|rider| !lost(rider));
        self.entity_ticks.remove(ids);
    }

    /// `Entity.stopRiding`.
    fn dismount(&mut self, rider: i32) {
        let vehicle = self.vehicle_slot(rider).and_then(Option::take);
        if rider == self.player.entity_id {
            self.interaction.hands_busy = false;
        }
        let Some(vehicle) = vehicle else { return };
        if let Some(mount) = self.entity_store.living.get_mut(&vehicle) {
            mount.passengers.retain(|&id| id != rider);
        } else if let Some(entity) = self.model_entities.entities.get_mut(&vehicle) {
            entity.passengers.retain(|&id| id != rider);
        }
    }

    /// The end of `LivingEntity.tickDeath`: the player is off what they ride,
    /// whoever they carried is off them, and they no longer tick.
    pub fn remove_player(&mut self) {
        self.dismount(self.player.entity_id);
        for rider in std::mem::take(&mut self.riding.carried) {
            if let Some(vehicle) = self.vehicle_slot(rider) {
                *vehicle = None;
            }
        }
        self.entity_ticks.remove(&[self.player.entity_id]);
    }

    /// What keeps whoever sits on vehicle `id` dry, if that is a boat.
    pub(super) fn hull(&self, id: i32) -> Option<Hull> {
        let boat = self.boat(id)?;
        Some(boat.drive.hull(*boat.position))
    }

    /// What the parity recorder writes of vehicle `id`.
    #[cfg(feature = "test-harness")]
    pub fn vehicle_state(&self, id: i32) -> String {
        let Some(pose) = self.guided(id).map(|vehicle| vehicle.at()) else {
            return String::new();
        };
        let v = match self.entity_store.living.get(&id) {
            Some(mount) => mount.velocity,
            None => self.model_entities.entities[&id].velocity,
        };
        let p = pose.position;
        let is = if self.riding_vehicle_id == Some(id) {
            "mount"
        } else {
            "was"
        };
        format!(
            " {is} {:?} {:?} {:?} v {:?} {:?} {:?} yaw {:?}",
            p.x, p.y, p.z, v.x, v.y, v.z, pose.y_rot,
        )
    }

    /// `ServerboundMoveVehiclePacket.fromEntity` of the vehicle under all
    /// others, if this client moves it.
    pub fn vehicle_packet(&self) -> Option<Vec<u8>> {
        self.place_of(self.driven_root()?)
    }

    /// `ServerboundMoveVehiclePacket.fromEntity`: where vehicle `id` is, or
    /// is gliding to.
    fn place_of(&self, id: i32) -> Option<Vec<u8>> {
        let vehicle = self.guided(id)?;
        let at = vehicle.goal();
        Some(encode_move_vehicle(
            at.position,
            at.y_rot,
            at.x_rot,
            vehicle.on_ground(),
        ))
    }

    /// `handleMoveVehicle`: the server won't have the vehicle where this
    /// client has it. The answer to that.
    pub fn correct_vehicle(&mut self, to: Pose) -> Option<Vec<u8>> {
        let root = self.driven_root()?;
        let vehicle = self.guided_mut(root)?;
        if vehicle.goal().position.distance(to.position) > f64::from(1.0e-5_f32) {
            // `Entity.absSnapTo`.
            let within = |at: f64| at.clamp(-3.0e7, 3.0e7);
            let at = to.position;
            vehicle.glide_mut().cancel();
            vehicle.put(Pose {
                position: DVec3::new(within(at.x), at.y, within(at.z)),
                y_rot: to.y_rot % 360.0,
                x_rot: to.x_rot.clamp(-90.0, 90.0),
            });
        }
        self.vehicle_packet()
    }

    /// `handleMoveEntity`: the server moved entity `id` `by` so much, on the
    /// way it took (`path`), and turned it. Where the server has it then, if
    /// it glides at all.
    pub fn move_entity(
        &mut self,
        id: i32,
        by: Option<DVec3>,
        rotation: Option<(f32, f32)>,
        path: &[PathStep],
        on_ground: bool,
    ) -> Option<DVec3> {
        let driven = self.drives_vehicle(id);
        let entity = self.guided_mut(id)?;
        entity.moved(by, rotation, path, on_ground, driven);
        Some(entity.glide().base())
    }

    /// `handleEntityPositionSync`: the server says where entity `id` is.
    pub fn sync_entity(&mut self, id: i32, to: Pose, path: &[PathStep], on_ground: bool) {
        let (driven, ticks) = (self.drives_vehicle(id), self.is_ticking(id));
        if let Some(entity) = self.guided_mut(id)
            && entity.synced(to, path, on_ground, driven, ticks)
        {
            self.reseat_player(id);
        }
    }

    /// `handleTeleportEntity`: the server puts entity `id` somewhere, or
    /// that far from where it is, whoever moves it. Where that is, and what
    /// the server hears of it if this client moves it and it is there at
    /// once.
    pub fn teleport_entity(
        &mut self,
        id: i32,
        change: Moved,
        relative: Relative,
    ) -> Option<(DVec3, Option<Vec<u8>>)> {
        let driven = self.drives_vehicle(id);
        let may_glide = self.is_ticking(id) || !driven || relative.x || relative.y || relative.z;
        // `Entity.getKnownMovement`: as fast as the player who steers it.
        let steersman = self.steersman(id);
        let speed = match steersman.and_then(|id| self.entity_store.living.get(&id)) {
            Some(player) => Some(player.velocity),
            None => steersman.map(|_| *self.player.velocity),
        };
        let entity = self.guided_mut(id)?;
        let speed = speed.unwrap_or(*entity.velocity());
        let to = change.after(entity.goal(), speed, relative);
        let old = change.after(entity.was_at(), DVec3::ZERO, relative);
        let at_once = entity.teleported(to.pose, to.velocity, old.pose, may_glide);
        entity.set_on_ground(to.on_ground);
        let mut answer = None;
        if at_once && self.rides_on(id) {
            self.reseat_player(id);
            answer = self.place_of(id).filter(|_| driven);
        }
        Some((to.pose.position, answer))
    }

    /// Whoever moved vehicle `id` out of turn takes the player on it along
    /// (`positionRider` and `setOldPosAndRot`).
    fn reseat_player(&mut self, id: i32) {
        if !self.rides_on(id) {
            return;
        }
        if self.riding_vehicle_id == Some(id) {
            self.settle_rider();
        }
        self.player.prev_position = self.player.position;
        self.player.prev_look_dir = self.player.look_dir;
    }

    /// The end of `LocalPlayer.rideTick`: the keys a rower holds go to the
    /// boat, and keep their hands busy.
    pub fn hold_oars(&mut self, held: &PlayerInputState) {
        let keys = boat::Keys {
            left: held.left,
            right: held.right,
            up: held.forward,
            down: held.backward,
        };
        let rowed = self.rowed_boat();
        self.interaction.hands_busy = rowed.is_some() && keys != boat::Keys::default();
        if let Some(boat) = rowed.and_then(|id| self.model_entities.entities.get_mut(&id)) {
            boat.drive.keys = keys;
        }
    }

    /// `positionRider` for the local player at the end of their turn: their
    /// seat, and in a boat their look, which turns with it and stays within
    /// 105 degrees of its bow. The view makes the turn over the frames to the
    /// next tick, and before 26.3 the server hears of it then.
    pub fn settle_rider(&mut self) {
        let Some(vehicle) = self.riding_vehicle_id else {
            return;
        };
        if let Some(seat) = self.riding_seat() {
            self.player.position = seat.into();
        }
        let from = self.player.look_dir.y_rot_deg();
        self.rider_turn = self.boat(vehicle).map(|boat| {
            let turned = from + boat.drive.delta_rotation;
            RiderTurn::new(from, boat::rider_look(boat.y_rot, turned))
        });
        if let Some(turn) = &self.rider_turn {
            self.player.head_y_rot = turn.end;
        }
    }

    /// `AbstractBoat.onPassengerTurned`: where the player ends up facing when
    /// the mouse turns them to `facing`.
    pub fn turn_rider(&mut self, facing: f32) -> f32 {
        let boat = self.riding_vehicle_id.and_then(|id| self.boat(id));
        let mut end = facing;
        if let Some(boat) = boat {
            end = boat::rider_look(boat.y_rot, facing);
            self.player.head_y_rot = end;
        }
        if let Some(turn) = &mut self.rider_turn {
            turn.end = end;
        }
        end
    }

    /// 26.3's `AbstractBoat.handleEntityEvent`: the bubble column under boat
    /// `id` throws it up or pulls it down, if this client moves it.
    pub fn bubble_column_event(&mut self, id: i32, launch: bool) {
        if self.drives_vehicle(id)
            && let Some(vehicle) = self.model_entities.entities.get_mut(&id)
            && model_entity::boat(vehicle.kind).is_some()
        {
            boat::column_event(&mut vehicle.velocity, launch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(x: f64, y_rot: f32) -> Pose {
        Pose {
            position: DVec3::new(x, 64.0, 0.0),
            y_rot,
            x_rot: 10.0,
        }
    }

    fn mob(kind: EntityKind, vehicle: Option<i32>, passengers: &[i32]) -> LivingEntity {
        let (at, look) = (Position::default(), LookDirection::default());
        let mut mob = LivingEntity::new(kind, at, look, uuid::Uuid::nil());
        mob.vehicle = vehicle;
        mob.passengers = passengers.to_vec();
        mob
    }

    /// This client moves the mount that obeys the player, the boat that is in
    /// (up to 26.2) and what else follows from there, but not what only
    /// carries them.
    #[test]
    fn whoever_steers_moves_all_that_is_under_them() {
        let saddled = |vehicle: Option<i32>, passengers: &[i32]| {
            let mut horse = mob(EntityKind::Horse, vehicle, passengers);
            let saddle = azalea_inventory::ItemStack::new(ItemKind::Saddle, 1);
            horse.set_equipment(EquipmentSlot::Saddle, saddle);
            horse
        };
        let mut models = ModelEntityStore::default();
        let at = Position::default();
        models.spawn(3, EntityKind::OakBoat, at, DVec3::ZERO, 0.0, 0.0);
        models.set_passengers(3, &[2]);
        let driven_in = |protocol: i32, living: &HashMap<i32, LivingEntity>, player: i32| {
            let rides = Rides {
                player,
                vehicle: Some(2),
                carried: &[],
                hands: [None; 2],
                living,
                models: &models,
                protocol,
            };
            rides.driven().collect::<Vec<_>>()
        };
        let driven = |living: &HashMap<_, _>, player| driven_in(PROTOCOL_26_3, living, player);
        // The player, 1, on a horse, 2, in a boat, 3.
        let on_horse = HashMap::from([(2, saddled(Some(3), &[1, 4]))]);
        assert_eq!(driven_in(PROTOCOL_26_3 - 1, &on_horse, 1), [2, 3]);
        assert_eq!(driven(&on_horse, 1), [2]);
        // Behind somebody else they move nothing.
        assert!(driven(&on_horse, 4).is_empty());
        // A horse on a pig leads it, but not one on an armor stand, or a slime.
        let under = |kind, rider| {
            let mut led = saddled(Some(5), &[1]);
            led.entity_type = rider;
            HashMap::from([(2, led), (5, mob(kind, None, &[2]))])
        };
        assert_eq!(
            driven(&under(EntityKind::Pig, EntityKind::Horse), 1),
            [2, 5]
        );
        assert_eq!(
            driven(&under(EntityKind::ArmorStand, EntityKind::Horse), 1),
            [2]
        );
        assert!(driven(&under(EntityKind::Pig, EntityKind::Slime), 1).is_empty());
    }

    /// What a teleport leaves relative counts from where the entity is, the
    /// rest doesn't.
    #[test]
    fn a_teleport_may_start_from_where_the_entity_is() {
        let change = Moved {
            pose: pose(5.0, 90.0),
            velocity: DVec3::Z,
            on_ground: true,
        };
        let (from, speed) = (pose(100.0, 30.0), DVec3::new(1.0, 0.0, 0.0));
        let to = change.after(from, speed, Relative::default());
        assert_eq!((to.pose, to.velocity), (change.pose, change.velocity));
        let along = Relative {
            x: true,
            y_rot: true,
            delta_x: true,
            ..Relative::default()
        };
        let to = change.after(from, speed, along);
        assert_eq!(to.pose, pose(105.0, 120.0));
        assert_eq!(to.velocity, DVec3::new(1.0, 0.0, 1.0));
        // It looks no further up than straight.
        let up = Relative {
            x_rot: true,
            ..Relative::default()
        };
        let steep = Pose {
            x_rot: 85.0,
            ..from
        };
        assert_eq!(change.after(steep, speed, up).pose.x_rot, 90.0);
    }

    /// A pig and a player in a boat that faces 40 degrees and turns by 5:
    /// where each looks, and its body and head point.
    fn in_boat(kind: EntityKind, id: i32, others: usize, driven: bool, protocol: i32) -> [f32; 3] {
        let mut boats = ModelEntityStore::default();
        let at = Position::default();
        boats.spawn(1, EntityKind::OakBoat, at, DVec3::ZERO, 40.0, 0.0);
        let boat = boats.entities.get_mut(&1).unwrap();
        boat.drive.delta_rotation = 5.0;
        boat.passengers = vec![id; 1 + others];
        let look = LookDirection::new(200.0, 0.0);
        let mut rider = LivingEntity::new(kind, at, look, uuid::Uuid::nil());
        turn_with_boat(&mut rider, id, boat, driven, protocol);
        [
            rider.look_dir.y_rot_deg(),
            rider.body_y_rot_deg,
            rider.head_y_rot_deg,
        ]
    }

    /// Up to 26.2 whoever sits in a boat turns with it, as far as 105 degrees
    /// from its bow, and an animal in a full one sits across it.
    #[test]
    fn a_boat_turns_its_riders_with_it() {
        let animal = |id, others| in_boat(EntityKind::Pig, id, others, false, 776);
        assert_eq!(animal(4, 0), [145.0, 40.0, 145.0]);
        assert_eq!(animal(4, 1), [145.0, 130.0, 235.0]);
        assert_eq!(animal(5, 1), [145.0, 310.0, 415.0]);
        let breeze = in_boat(EntityKind::Breeze, 4, 0, false, 776);
        assert_eq!(breeze[0], 200.0);
    }

    /// From 26.3 on a mob faces where the boat does, its head within 75
    /// degrees of that; a player still looks around.
    #[test]
    fn a_boat_has_mobs_face_ahead() {
        let animal = |others, driven| in_boat(EntityKind::Pig, 4, others, driven, PROTOCOL_26_3);
        assert_eq!(animal(0, false), [40.0, 40.0, 115.0]);
        assert_eq!(animal(1, false), [130.0, 130.0, 200.0]);
        assert_eq!(animal(1, true), [130.0, 130.0, 205.0]);
        let player = in_boat(EntityKind::Player, 4, 1, false, PROTOCOL_26_3);
        assert_eq!(player, [145.0, 40.0, 200.0]);
    }

    /// The vehicle taken from under the player is remembered until they get
    /// on another, or its id means something else.
    #[test]
    fn a_lost_vehicle_is_remembered_until_the_next() {
        let lost = || Riding {
            lost: Some(5),
            ..Riding::default()
        };
        let mut riding = lost();
        riding.entity_added(6);
        assert!(riding.lost(5) && !riding.lost(6));
        riding.entity_added(5);
        assert!(!riding.lost(5));
        riding = lost();
        riding.boarded();
        assert!(!riding.lost(5));
    }

    /// Up to 26.2 the client says where such a vehicle's teleport put the
    /// player; from 26.3 on it doesn't.
    #[test]
    fn only_an_old_client_answers_a_lost_vehicles_teleport() {
        assert!([774, 775, 776].into_iter().all(echoes_lost_teleport));
        assert!(!echoes_lost_teleport(PROTOCOL_26_3));
    }
}
