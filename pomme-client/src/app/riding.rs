//! The local player as a passenger: which of the vehicles under them this
//! client moves itself, those vehicles' ticks, where everyone sits, and what
//! the server hears of it (`LocalPlayer.tick` and `rideTick`, and
//! `ClientPacketListener`'s vehicle packets).

use std::collections::HashMap;

use azalea_registry::builtin::EntityKind;
use glam::DVec3;
use pomme_protocol::entity::Relative;
use pomme_protocol::wire::{encode_move_vehicle, encode_paddle_boat};

use crate::app::phases::in_game::{GameState, display_seat};
use crate::entity::components::{LookDirection, Position};
use crate::entity::display::DisplayEntity;
use crate::entity::model_entity::{self, ModelEntityStore};
use crate::entity::{LivingEntity, is_animal, living_entity_dimensions, vehicle_attachment};
use crate::net::sender::PacketSender;
use crate::physics::aabb::Aabb;
use crate::physics::boat;
use crate::physics::collision::CollisionWorld;
use crate::physics::ridden::{self, Ride, Rider};
use crate::physics::vehicle::{Place, Pose};

/// Vehicles on vehicles; more than anyone stacks.
const MOST_VEHICLES: usize = 16;
/// How far a vehicle further off than this jumps to where the server puts
/// it, rather than glide.
const GLIDE_RANGE: f64 = 64.0;
/// The ticks a glide takes
/// (`InterpolationHandler.DEFAULT_INTERPOLATION_STEPS`).
const GLIDE_STEPS: i32 = 3;

/// What the local player keeps for riding.
#[derive(Default)]
pub struct Riding {
    /// The hotbar slot in hand, which leads a pig or a strider.
    pub slot: u8,
    /// The degrees a boat turned its rider last tick. The view makes the turn
    /// over the frames to the next one (`yRotO` to `yRot`).
    turned: f32,
    /// Where the rider really faces while their view is still turning there.
    facing: Option<f32>,
}

/// A change of place and speed the server sent for a vehicle.
#[derive(Clone, Copy, Debug)]
pub struct Moved {
    pub pose: Pose,
    pub velocity: DVec3,
    pub on_ground: bool,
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

impl GameState {
    /// `Level.getGameTime` as the entities find it, which tick before the
    /// level's time does.
    pub fn entity_time(&self) -> i64 {
        self.sky_state.game_time as i64 - 1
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
            game_time: self.entity_time(),
        }
    }

    /// What the player sits on, what that sits on and so on: the last is
    /// `getRootVehicle`.
    fn vehicles(&self) -> Vec<i32> {
        std::iter::successors(self.riding_vehicle_id, |id| {
            self.entity_store.living.get(id)?.vehicle
        })
        .take(MOST_VEHICLES)
        .collect()
    }

    /// `hasIndirectPassenger` of the local player.
    pub fn rides_on(&self, vehicle: i32) -> bool {
        self.vehicles().contains(&vehicle)
    }

    /// `getControllingPassenger` of `vehicle`, where that is `rider`.
    fn steers(&self, rider: i32, vehicle: i32) -> bool {
        if let Some(mount) = self.entity_store.living.get(&vehicle) {
            let held = self
                .player
                .inventory
                .hand_stacks(self.riding.slot)
                .map(|stack| stack.map(|s| s.kind));
            return rider == self.player.entity_id
                && mount.passengers.first() == Some(&rider)
                && ridden::obeys(mount, held);
        }
        self.model_entities.passengers(vehicle).first() == Some(&rider)
            && self.boat(vehicle).is_some()
    }

    fn boat(&self, id: i32) -> Option<&model_entity::ModelEntity> {
        self.model_entities
            .entities
            .get(&id)
            .filter(|vehicle| model_entity::boat(vehicle.kind).is_some())
    }

    /// The vehicles under the player that this client moves
    /// (`isLocalInstanceAuthoritative`), the one they sit on first: a
    /// vehicle's controlling passenger must itself be this client's.
    pub fn driven_vehicles(&self) -> Vec<i32> {
        let mut rider = self.player.entity_id;
        let mut driven = self.vehicles();
        let steered = driven
            .iter()
            .take_while(|&&id| {
                let steers = self.steers(rider, id);
                rider = id;
                steers
            })
            .count();
        driven.truncate(steered);
        driven
    }

    /// Whether this client moves entity `id`, whatever the server says.
    pub fn drives_vehicle(&self, id: i32) -> bool {
        self.riding_vehicle_id.is_some() && self.driven_vehicles().contains(&id)
    }

    /// The vehicle under all others, if this client moves it.
    fn driven_root(&self) -> Option<i32> {
        let root = *self.vehicles().last()?;
        self.drives_vehicle(root).then_some(root)
    }

    /// `LocalPlayer.getControlledVehicle`.
    fn controlled_vehicle(&self) -> Option<i32> {
        self.riding_vehicle_id
            .filter(|&id| self.steers(self.player.entity_id, id))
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
            .is_some_and(|mount| ridden::can_jump(mount, self.entity_time()))
    }

    /// Whether the jump key charges the vehicle's jump: it can jump and has
    /// got over the last one (`getJumpCooldown`).
    pub fn charges_ride_jump(&self) -> bool {
        self.controlled_mount()
            .is_some_and(|mount| ridden::charges_jump(mount, self.entity_time()))
    }

    /// `PlayerRideableJumping.onPlayerJump`.
    pub fn jump_vehicle(&mut self, amount: i32) {
        if let Some(id) = self.controlled_vehicle()
            && let Some(mount) = self.entity_store.living.get_mut(&id)
        {
            ridden::on_player_jump(mount, amount);
        }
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

    /// Whom the vehicles under the player obey may have changed: this client
    /// takes over the ones that are now its own where the server left them.
    pub fn take_over_vehicles(&mut self) {
        let driven = if self.riding_vehicle_id.is_some() {
            self.driven_vehicles()
        } else {
            Vec::new()
        };
        self.model_entities.driven = None;
        for id in driven {
            if let Some(mount) = self.entity_store.living.get_mut(&id) {
                ridden::take_over(mount);
            } else {
                self.model_entities.take_over(id);
            }
        }
    }

    /// What `vehicle` bumps into that isn't a block: for a boat whatever can
    /// be pushed too (`AbstractBoat.canVehicleCollide`), for a mount only
    /// what `canBeCollidedWith`.
    fn obstacles(&self, vehicle: i32, at: DVec3) -> Vec<Aabb> {
        let root = |id: i32| {
            std::iter::successors(Some(id), |id| self.entity_store.living.get(id)?.vehicle)
                .take(MOST_VEHICLES)
                .last()
        };
        let own = root(vehicle);
        let apart = |id: i32| root(id) != own;
        let rows = self.boat(vehicle).is_some();
        let mover = self.entity_store.living.get(&vehicle);
        let solid = |mob: &LivingEntity| {
            mob.health > 0.0
                && match mob.entity_type {
                    EntityKind::Shulker => true,
                    EntityKind::HappyGhast => ridden::blocks_way(mob, mover),
                    _ => false,
                }
        };
        let pushed = |mob: &LivingEntity| {
            mob.health > 0.0
                && match mob.entity_type {
                    EntityKind::ArmorStand | EntityKind::Bat => false,
                    kind => !crate::entity::is_abstract_horse(kind) || mob.passengers.is_empty(),
                }
        };
        let mobs = self
            .entity_store
            .living
            .iter()
            .filter(|(id, mob)| (solid(mob) || rows && pushed(mob)) && apart(**id))
            .map(|(_, mob)| living_entity_dimensions(mob).make_bounding_box(*mob.position));
        let vehicles = self
            .model_entities
            .entities
            .iter()
            .filter(|(id, other)| {
                (rows || model_entity::boat(other.kind).is_some()) && Some(**id) != own
            })
            .filter_map(|(_, other)| Some(other.pick_box()?.0));
        mobs.chain(vehicles)
            .filter(|aabb| {
                let near = aabb.min.clamp(at, at).distance_squared(aabb.min) < 144.0;
                near && aabb.max.distance_squared(at) < 144.0
            })
            .collect()
    }

    /// `ClientLevel.tickEntities` for the vehicles under the player this
    /// client moves, which tick before their riders: they answer the keys
    /// the rider had after the last tick, and the look of this one.
    pub fn tick_vehicles(&mut self, sender: &PacketSender) {
        self.take_over_vehicles();
        // A boat that is afloat keeps its riders dry.
        // TODO: from 26.1 on only below its top
        // (`modifyPassengerFluidInteractionBox`), which a waterfall shows.
        self.player.afloat = self
            .riding_vehicle_id
            .and_then(|id| self.boat(id))
            .is_some_and(|boat| !boat.drive.is_under_water());
        let driven = self.driven_vehicles();
        for &id in driven.iter().rev() {
            let Some(at) = self.vehicle_pose(id).map(|pose| pose.position) else {
                continue;
            };
            let obstacles = self.obstacles(id, at);
            if self.boat(id).is_some() {
                self.tick_boat(id, &obstacles, sender);
            } else {
                self.tick_mount(id, &obstacles);
            }
        }
    }

    fn tick_boat(&mut self, id: i32, obstacles: &[Aabb], sender: &PacketSender) {
        let place = Place {
            world: CollisionWorld {
                border: Some(&self.world_border),
                entities: obstacles,
                ..CollisionWorld::with_block_entities(
                    &self.chunk_store,
                    self.block_registry.block_state_table(),
                    &self.block_entity_anim,
                )
            },
            fast_lava: self.player.fast_lava,
        };
        let Some(entity) = self.model_entities.entities.get_mut(&id) else {
            return;
        };
        let mut body = boat::Boat {
            position: *entity.position,
            velocity: entity.velocity,
            y_rot: entity.y_rot,
            x_rot: entity.x_rot,
        };
        let paddles = boat::tick(&mut body, &mut entity.drive, place);
        entity.rowed(body, paddles);
        sender.send_raw(encode_paddle_boat(paddles[0], paddles[1]));
    }

    fn tick_mount(&mut self, id: i32, obstacles: &[Aabb]) {
        let rider = Rider {
            look: self.player.look_dir,
            forward: self.player.move_forward,
            strafe: self.player.move_strafe,
            jumping: self.last_sent_input.jump,
            sprinting: self.player.sprinting,
        };
        let vehicle = self
            .entity_store
            .living
            .get(&id)
            .and_then(|mount| mount.vehicle);
        // `Entity.updateInWaterStateAndDoFluidPushing`: dry in a boat that is
        // afloat.
        let afloat = vehicle
            .and_then(|boat| self.boat(boat))
            .is_some_and(|boat| !boat.drive.is_under_water());
        let game_time = self.entity_time();
        let ride = Ride {
            place: Place {
                world: CollisionWorld {
                    border: Some(&self.world_border),
                    entities: obstacles,
                    ..CollisionWorld::with_block_entities(
                        &self.chunk_store,
                        self.block_registry.block_state_table(),
                        &self.block_entity_anim,
                    )
                },
                fast_lava: self.player.fast_lava,
            },
            tags: self.block_registry.tags(),
            game_time,
            afloat,
        };
        let Some(mount) = self.entity_store.living.get_mut(&id) else {
            return;
        };
        if vehicle.is_some() {
            // `Entity.rideTick`.
            mount.velocity = DVec3::ZERO;
        }
        ridden::tick(mount, &rider, ride);
        let Some(vehicle) = vehicle else { return };
        let seat = self.carriers().seat(vehicle, id, &self.entity_store.living);
        let boat = self
            .boat(vehicle)
            .map(|boat| (boat.y_rot, boat.drive.delta_rotation));
        let Some(mount) = self.entity_store.living.get_mut(&id) else {
            return;
        };
        if let Some(seat) = seat {
            mount.position = seat.into();
        }
        if let Some((y_rot, turned)) = boat {
            // `AbstractBoat.positionRider`: it turns with the boat.
            let look = boat::rider_look(y_rot, mount.look_dir.y_rot_deg() + turned);
            mount.look_dir = LookDirection::new(look, mount.look_dir.x_rot_deg());
            mount.head_y_rot_deg = look;
            mount.body_y_rot_deg = y_rot;
        }
    }

    fn vehicle_pose(&self, id: i32) -> Option<Pose> {
        if let Some(mount) = self.entity_store.living.get(&id) {
            return Some(Pose {
                position: *mount.position,
                y_rot: mount.look_dir.y_rot_deg(),
                x_rot: mount.look_dir.x_rot_deg(),
            });
        }
        let vehicle = self.model_entities.entities.get(&id)?;
        Some(Pose {
            position: *vehicle.position,
            y_rot: vehicle.y_rot,
            x_rot: vehicle.x_rot,
        })
    }

    /// What the parity recorder writes of the vehicle the player sits on.
    #[cfg(feature = "test-harness")]
    pub fn vehicle_state(&self) -> String {
        let Some(id) = self.riding_vehicle_id else {
            return String::new();
        };
        let Some(pose) = self.vehicle_pose(id) else {
            return String::new();
        };
        let v = match self.entity_store.living.get(&id) {
            Some(mount) => mount.velocity,
            None => self.model_entities.entities[&id].velocity,
        };
        let p = pose.position;
        format!(
            " mount {:?} {:?} {:?} v {:?} {:?} {:?} yaw {:?}",
            p.x, p.y, p.z, v.x, v.y, v.z, pose.y_rot,
        )
    }

    /// `ServerboundMoveVehiclePacket.fromEntity` of the vehicle under all
    /// others, if this client moves it: where it is, or is gliding to.
    pub fn vehicle_packet(&self) -> Option<Vec<u8>> {
        let root = self.driven_root()?;
        let (goal, on_ground) = match self.entity_store.living.get(&root) {
            Some(mount) => (mount.mount.glide.goal(), mount.on_ground),
            None => {
                let drive = &self.model_entities.entities.get(&root)?.drive;
                (drive.glide.goal(), drive.on_ground)
            }
        };
        let pose = goal.or_else(|| self.vehicle_pose(root))?;
        Some(encode_move_vehicle(
            pose.position,
            pose.y_rot,
            pose.x_rot,
            on_ground,
        ))
    }

    /// `handleMoveVehicle`: the server won't have the vehicle where this
    /// client has it. The answer to that.
    pub fn correct_vehicle(&mut self, to: Pose) -> Option<Vec<u8>> {
        let root = self.driven_root()?;
        let goal = match self.entity_store.living.get(&root) {
            Some(mount) => mount.mount.glide.goal(),
            None => self.boat(root)?.drive.glide.goal(),
        };
        let at = goal.or_else(|| self.vehicle_pose(root))?;
        if at.position.distance(to.position) > f64::from(1.0e-5_f32) {
            self.put_vehicle(root, to);
        }
        self.vehicle_packet()
    }

    /// `Entity.absSnapTo`.
    fn put_vehicle(&mut self, id: i32, to: Pose) {
        if let Some(mount) = self.entity_store.living.get_mut(&id) {
            mount.position = to.position.into();
            mount.prev_position = mount.position;
            mount.look_dir = LookDirection::new(to.y_rot, to.x_rot);
            mount.prev_look_dir = mount.look_dir;
            mount.mount.glide.cancel();
        } else if let Some(vehicle) = self.model_entities.entities.get_mut(&id) {
            vehicle.put(to);
        }
    }

    /// `PositionMoveRotation.calculateAbsolute` for a vehicle or mob that is
    /// here: what a teleport `relative` to where it is comes to.
    pub fn absolute_move(&self, id: i32, change: Moved, relative: Relative) -> Moved {
        if relative == Relative::default() {
            return change;
        }
        let Some(from) = self.vehicle_pose(id) else {
            return change;
        };
        let mut velocity = match self.entity_store.living.get(&id) {
            Some(mount) => mount.velocity,
            None => self.model_entities.entities[&id].velocity,
        };
        let add = |on: bool, from: f64| if on { from } else { 0.0 };
        let turn = |on: bool, from: f32| if on { from } else { 0.0 };
        let y_rot = change.pose.y_rot + turn(relative.y_rot, from.y_rot);
        let x_rot = (change.pose.x_rot + turn(relative.x_rot, from.x_rot)).clamp(-90.0, 90.0);
        if relative.rotate_delta {
            velocity = crate::physics::vehicle::turn_about(
                velocity,
                from.x_rot - x_rot,
                from.y_rot - y_rot,
            );
        }
        Moved {
            pose: Pose {
                position: change.pose.position
                    + DVec3::new(
                        add(relative.x, from.position.x),
                        add(relative.y, from.position.y),
                        add(relative.z, from.position.z),
                    ),
                y_rot,
                x_rot,
            },
            velocity: change.velocity
                + DVec3::new(
                    add(relative.delta_x, velocity.x),
                    add(relative.delta_y, velocity.y),
                    add(relative.delta_z, velocity.z),
                ),
            on_ground: change.on_ground,
        }
    }

    /// `handleTeleportEntity` for a vehicle this client moves: it glides
    /// there, or is there at once if that is far, which the server hears.
    pub fn teleport_vehicle(&mut self, id: i32, to: Moved) -> Option<Vec<u8>> {
        let from = self.vehicle_pose(id)?;
        let far = from.position.distance_squared(to.pose.position) > GLIDE_RANGE * GLIDE_RANGE;
        if far {
            self.put_vehicle(id, to.pose);
        }
        if let Some(mount) = self.entity_store.living.get_mut(&id) {
            mount.velocity = to.velocity;
            mount.on_ground = to.on_ground;
            if !far {
                mount.mount.glide.begin(from, to.pose, GLIDE_STEPS);
            }
        } else if let Some(vehicle) = self.model_entities.entities.get_mut(&id) {
            vehicle.velocity = to.velocity;
            vehicle.drive.on_ground = to.on_ground;
            if !far {
                vehicle.drive.glide.begin(from, to.pose, GLIDE_STEPS);
            }
        }
        if !far {
            return None;
        }
        if let Some(seat) = self.riding_seat() {
            self.player.position = seat.into();
            self.player.prev_position = self.player.position;
        }
        let pose = self.vehicle_pose(id)?;
        Some(encode_move_vehicle(
            pose.position,
            pose.y_rot,
            pose.x_rot,
            to.on_ground,
        ))
    }

    /// The end of `LocalPlayer.rideTick`: a rower's keys go to the boat, and
    /// keep their hands busy.
    pub fn hold_oars(&mut self) {
        let held = &self.last_sent_input;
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

    /// `positionRider` for the local player once everything has moved: their
    /// seat, and in a boat their look, which turns with it and stays within
    /// 105 degrees of its bow. `facing` is the view's; the new one.
    pub fn settle_rider(&mut self, facing: f32) -> f32 {
        self.riding.turned = 0.0;
        let Some(vehicle) = self.riding_vehicle_id else {
            return facing;
        };
        if let Some(seat) = self.riding_seat() {
            self.player.position = seat.into();
        }
        let Some(boat) = self.boat(vehicle) else {
            return facing;
        };
        let turned = boat.drive.delta_rotation;
        let look = boat::rider_look(boat.y_rot, facing + turned);
        self.riding.turned = turned;
        self.player.look_dir = LookDirection::new(look, self.player.look_dir.x_rot_deg());
        look
    }

    /// `AbstractBoat.onPassengerTurned`: how far a rider facing `facing` may
    /// look.
    pub fn clamp_rider_look(&self, facing: f32) -> f32 {
        match self.riding_vehicle_id.and_then(|id| self.boat(id)) {
            Some(boat) => boat::rider_look(boat.y_rot, facing),
            None => facing,
        }
    }
}

impl Riding {
    /// The view is about to be drawn `partial_tick` into the tick while it
    /// faces `facing`: where it faces so far.
    pub fn view(&mut self, facing: f32, partial_tick: f32) -> f32 {
        if self.turned == 0.0 {
            return facing;
        }
        self.facing = Some(facing);
        facing - self.turned * (1.0 - partial_tick)
    }

    /// The view was drawn: where the rider faces, if not where it does.
    pub fn facing(&mut self) -> Option<f32> {
        self.facing.take()
    }
}
