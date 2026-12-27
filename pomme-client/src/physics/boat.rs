//! A boat rowed by the player in it, as vanilla's is: the boat is
//! `isLocalInstanceAuthoritative` for the player at its oars, so the server
//! stops moving it and waits for the client's `move_vehicle`.
//! `AbstractBoat.tick`'s `getStatus`, `floatBoat` and `controlBoat`, then
//! `Entity.move`.

use glam::DVec3;

use crate::entity::dimensions::EntityDimensions;
use crate::entity::glide::{Glide, Pose};
use crate::physics::aabb::Aabb;
use crate::physics::block_shape::CollisionContext;
use crate::physics::collision::{CollisionWorld, no_collision};
use crate::physics::movement::{DEG_TO_RAD, mth_cos, mth_sin};
use crate::physics::vehicle::{
    Body, Contact, Falls, PROTOCOL_26_1, PROTOCOL_26_3, Place, Traits, cells, fluid_height,
};
use crate::position::BlockPos;
use crate::version::session_protocol;
use crate::world::block::FluidKind;

/// Every boat's and raft's box (`EntityType.*_BOAT`'s `sized`).
pub const WIDTH: f64 = 1.375;
pub const HEIGHT: f64 = 0.5625;
const DIMENSIONS: EntityDimensions = EntityDimensions {
    width: WIDTH as f32,
    height: HEIGHT as f32,
};
/// `AbstractBoat.getDefaultGravity`.
const GRAVITY: f64 = 0.04;
/// A boat doesn't step up, and soul sand slows it like anything else.
const TRAITS: Traits = Traits {
    falls: Falls::Boat,
    step: 0.0,
    drifts: true,
    efficiency: 0.0,
    weaving: false,
    stands_on_lava: false,
    gravity: GRAVITY,
    slow_falling: false,
    air_drag: 1.0,
    bounciness: 0.0,
};
/// The speed a bubble column gives a boat when it throws it up, and takes from
/// one it drags under (`AbstractBoat.handleEntityEvent`).
const COLUMN_LAUNCH: f64 = 0.6;
const COLUMN_PULL: f64 = -0.7;

/// `AbstractBoat.Status`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    InWater,
    UnderWater,
    UnderFlowingWater,
    OnLand,
    InAir,
}

/// The rider's keys (`AbstractBoat.setInput`).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Keys {
    pub left: bool,
    pub right: bool,
    pub up: bool,
    pub down: bool,
}

/// What the boat's own tick moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Boat {
    pub position: DVec3,
    pub velocity: DVec3,
    pub y_rot: f32,
    pub x_rot: f32,
}

/// The state a boat keeps between ticks while this client rows it.
#[derive(Default)]
pub struct Drive {
    status: Option<Status>,
    water_level: f64,
    land_friction: f32,
    /// The fall speed the last move began with (`lastYd`).
    last_yd: f64,
    /// Degrees the boat turns a tick (`deltaRotation`).
    pub delta_rotation: f32,
    /// The keys the boat answers: those its rower had after their last tick.
    pub keys: Keys,
    pub on_ground: bool,
    /// `Entity.DATA_NO_GRAVITY`.
    pub no_gravity: bool,
    contact: Contact,
}

/// A boat as far as it keeps whoever sits in it dry.
#[derive(Clone, Copy, Debug)]
pub struct Hull {
    pub aabb: Aabb,
    /// `AbstractBoat.isUnderWater`: then it keeps nobody dry.
    pub under_water: bool,
}

impl Hull {
    /// From how high up `passenger`, the box fluids are looked for in,
    /// touches `kind`, or none if the boat keeps it out altogether. Up to
    /// 1.21.11 it did so with water, and never with lava
    /// (`Entity.updateInWaterStateAndDoWaterCurrentPushing`); from 26.1 on
    /// with either, as far up as it reaches
    /// (`AbstractBoat.modifyPassengerFluidInteractionBox`).
    pub fn wet_from(&self, passenger: &Aabb, kind: FluidKind, protocol: i32) -> Option<f64> {
        let (bottom, top) = (passenger.min.y, self.aabb.max.y);
        if self.under_water {
            Some(bottom)
        } else if protocol < PROTOCOL_26_1 {
            (kind != FluidKind::Water).then_some(bottom)
        } else {
            (top < passenger.max.y).then_some(bottom.max(top))
        }
    }

    /// Whether the boat keeps eyes at `eye_y` out of any fluid: up to 1.21.11
    /// those between its floor and its top (`Entity.updateFluidOnEyes`), from
    /// 26.1 on what `wet_from` leaves out.
    pub fn covers_eyes(&self, eye_y: f64, protocol: i32) -> bool {
        let Aabb { min, max } = self.aabb;
        let above_floor = protocol >= PROTOCOL_26_1 || min.y <= eye_y;
        !self.under_water && above_floor && eye_y <= max.y
    }
}

fn bounding_box(position: DVec3) -> Aabb {
    Aabb::from_center(position, WIDTH * 0.5, HEIGHT * 0.5)
}

fn water_height(world: CollisionWorld<'_>, x: i32, y: i32, z: i32) -> Option<(f32, bool)> {
    fluid_height(world, FluidKind::Water, [x, y, z])
}

/// `AbstractBoat.isUnderwater`: water over the top of the boat.
fn under_water(world: CollisionWorld<'_>, aabb: &Aabb) -> Option<Status> {
    let top = aabb.max.y + 0.001;
    let mut under = false;
    for x in cells(aabb.min.x, aabb.max.x) {
        for y in cells(aabb.max.y, top) {
            for z in cells(aabb.min.z, aabb.max.z) {
                let Some((height, source)) = water_height(world, x, y, z) else {
                    continue;
                };
                if top < f64::from(y as f32 + height) {
                    if !source {
                        return Some(Status::UnderFlowingWater);
                    }
                    under = true;
                }
            }
        }
    }
    under.then_some(Status::UnderWater)
}

/// `AbstractBoat.checkInWater`: whether the boat's floor is in water, and
/// the highest surface it touches.
fn check_in_water(world: CollisionWorld<'_>, aabb: &Aabb) -> (bool, f64) {
    let mut in_water = false;
    let mut level = f64::MIN;
    for x in cells(aabb.min.x, aabb.max.x) {
        for y in cells(aabb.min.y, aabb.min.y + 0.001) {
            for z in cells(aabb.min.z, aabb.max.z) {
                if let Some((height, _)) = water_height(world, x, y, z) {
                    let surface = f64::from(y as f32 + height);
                    level = level.max(surface);
                    in_water |= aabb.min.y < surface;
                }
            }
        }
    }
    (in_water, level)
}

/// `AbstractBoat.getGroundFriction`: the mean slipperiness of the blocks
/// the boat's floor rests on, or zero when it rests on none.
fn ground_friction(world: CollisionWorld<'_>, aabb: &Aabb) -> f32 {
    let floor = Aabb::new(
        DVec3::new(aabb.min.x, aabb.min.y - 0.001, aabb.min.z),
        DVec3::new(aabb.max.x, aabb.min.y, aabb.max.z),
    );
    let (x0, x1) = (
        floor.min.x.floor() as i32 - 1,
        floor.max.x.ceil() as i32 + 1,
    );
    let (y0, y1) = (
        floor.min.y.floor() as i32 - 1,
        floor.max.y.ceil() as i32 + 1,
    );
    let (z0, z1) = (
        floor.min.z.floor() as i32 - 1,
        floor.max.z.ceil() as i32 + 1,
    );
    let mut boxes = Vec::new();
    let mut friction = 0.0_f32;
    let mut count = 0_u32;
    for x in x0..x1 {
        for z in z0..z1 {
            // The corners of the ring round the box are left out, and its
            // sides only count at the box's own heights.
            let edges = u8::from(x == x0 || x == x1 - 1) + u8::from(z == z0 || z == z1 - 1);
            if edges == 2 {
                continue;
            }
            for y in y0..y1 {
                if edges > 0 && (y == y0 || y == y1 - 1) {
                    continue;
                }
                let state = world.chunks.get_block_state(x, y, z);
                let data = world.block_state_table.block_state_data(state);
                if data.id() == "lily_pad" {
                    continue;
                }
                boxes.clear();
                world.shape_at(state, BlockPos::new(x, y, z), &mut boxes);
                if boxes.iter().any(|b| b.intersects(&floor)) {
                    friction += data.movement_friction();
                    count += 1;
                }
            }
        }
    }
    if count == 0 {
        0.0
    } else {
        friction / count as f32
    }
}

impl Drive {
    /// The boat as a body to be moved, until it is `put_back`.
    fn body(&mut self, position: DVec3, velocity: DVec3) -> Body {
        let gravity = if self.no_gravity { 0.0 } else { GRAVITY };
        let mut body = Body::new(
            position,
            velocity,
            self.on_ground,
            DIMENSIONS,
            Traits { gravity, ..TRAITS },
            std::mem::take(&mut self.contact),
        );
        body.last_yd = self.last_yd;
        body
    }

    fn put_back(&mut self, body: Body) -> (DVec3, DVec3) {
        self.last_yd = body.last_yd;
        self.on_ground = body.on_ground;
        self.contact = body.contact;
        (body.position, body.velocity)
    }

    /// Something beside its own tick moves the boat or minecart, as big as
    /// `dims`, which was at `position` with the speed `velocity`: both after
    /// that.
    pub fn moved_by(
        &mut self,
        dims: EntityDimensions,
        position: DVec3,
        velocity: DVec3,
        act: impl FnOnce(&mut Body),
    ) -> (DVec3, DVec3) {
        let mut body = self.body(position, velocity);
        body.dims = dims;
        act(&mut body);
        self.put_back(body)
    }

    /// What keeps the riders of this boat dry at `position`, as of its last
    /// tick.
    pub fn hull(&self, position: DVec3) -> Hull {
        Hull {
            aabb: bounding_box(position),
            under_water: matches!(
                self.status,
                Some(Status::UnderWater | Status::UnderFlowingWater)
            ),
        }
    }

    /// `AbstractBoat.getStatus`.
    fn status(&mut self, world: CollisionWorld<'_>, aabb: &Aabb) -> Status {
        if let Some(status) = under_water(world, aabb) {
            self.water_level = aabb.max.y;
            return status;
        }
        let (in_water, level) = check_in_water(world, aabb);
        self.water_level = level;
        if in_water {
            return Status::InWater;
        }
        let friction = ground_friction(world, aabb);
        if friction > 0.0 {
            self.land_friction = friction;
            Status::OnLand
        } else {
            Status::InAir
        }
    }

    /// `AbstractBoat.getWaterLevelAbove`: the surface of the water the boat
    /// fell into.
    fn water_level_above(&self, world: CollisionWorld<'_>, aabb: &Aabb) -> f32 {
        let top = (aabb.max.y - self.last_yd).ceil() as i32;
        'layers: for y in aabb.max.y.floor() as i32..top {
            let mut height = 0.0_f32;
            for x in cells(aabb.min.x, aabb.max.x) {
                for z in cells(aabb.min.z, aabb.max.z) {
                    if let Some((h, _)) = water_height(world, x, y, z) {
                        height = height.max(h);
                    }
                    if height >= 1.0 {
                        continue 'layers;
                    }
                }
            }
            if height < 1.0 {
                return y as f32 + height;
            }
        }
        (top + 1) as f32
    }

    /// `AbstractBoat.floatBoat`: gravity, the water's lift and the drag of
    /// whatever the boat is on.
    fn float(
        &mut self,
        boat: &mut Boat,
        old: Option<Status>,
        status: Status,
        world: CollisionWorld<'_>,
    ) {
        let mut fall = if self.no_gravity { -0.0 } else { -GRAVITY };
        let mut lift = 0.0_f64;
        if old == Some(Status::InAir) && status != Status::InAir && status != Status::OnLand {
            // It landed in water: straight to floating on the surface.
            self.water_level = boat.position.y + HEIGHT;
            let aabb = bounding_box(boat.position);
            let y = f64::from(self.water_level_above(world, &aabb) - HEIGHT as f32) + 0.101;
            let there = aabb.offset(DVec3::new(0.0, y - boat.position.y, 0.0));
            if no_collision(world, &there, &CollisionContext::entity(y, false, false)) {
                boat.position.y = y;
                boat.velocity.y = 0.0;
                self.last_yd = 0.0;
            }
            self.status = Some(Status::InWater);
            return;
        }
        let drag: f32 = match status {
            Status::InWater => {
                lift = (self.water_level - boat.position.y) / HEIGHT;
                0.9
            }
            Status::UnderFlowingWater => {
                fall = -7.0e-4;
                0.9
            }
            Status::UnderWater => {
                lift = f64::from(0.01_f32);
                0.45
            }
            Status::InAir => 0.9,
            Status::OnLand => self.land_friction,
        };
        boat.velocity.x *= f64::from(drag);
        boat.velocity.z *= f64::from(drag);
        boat.velocity.y += fall;
        self.delta_rotation *= drag;
        if lift > 0.0 {
            boat.velocity.y = (boat.velocity.y + lift * (GRAVITY / 0.65)) * 0.75;
        }
    }

    /// `AbstractBoat.controlBoat`: the oars turn and push the boat. The
    /// paddles that row for it, left then right.
    fn control(&mut self, boat: &mut Boat) -> [bool; 2] {
        let Keys {
            left,
            right,
            up,
            down,
        } = self.keys;
        let mut push = 0.0_f32;
        if left {
            self.delta_rotation -= 1.0;
        }
        if right {
            self.delta_rotation += 1.0;
        }
        if right != left && !up && !down {
            push += 0.005;
        }
        boat.y_rot += self.delta_rotation;
        if up {
            push += 0.04;
        }
        if down {
            push -= 0.005;
        }
        boat.velocity.x += f64::from(mth_sin(-boat.y_rot * DEG_TO_RAD) * push);
        boat.velocity.z += f64::from(mth_cos(boat.y_rot * DEG_TO_RAD) * push);
        [right && !left || up, left && !right || up]
    }
}

/// One tick of a boat. First it goes on toward where the server put it. If
/// this client moves it (`rowed`) it then floats, answers its rower's keys and
/// moves, stopped by blocks and by what a boat can't pass through
/// (`AbstractBoat.canVehicleCollide`: other boats and whatever can be pushed,
/// its own riders aside): the paddles rowing, left then right. Any other is
/// at rest, but still notes what it is in for whoever takes the oars next.
pub fn tick(
    boat: &mut Boat,
    drive: &mut Drive,
    glide: &mut Glide,
    place: Place<'_>,
    rowed: bool,
) -> Option<[bool; 2]> {
    let world = place.world;
    let mut glide = |boat: &mut Boat| {
        let at = Pose {
            position: boat.position,
            y_rot: boat.y_rot,
            x_rot: boat.x_rot,
        };
        let now = glide.step(at, || DIMENSIONS, world);
        (boat.position, boat.y_rot, boat.x_rot) = (now.position, now.y_rot, now.x_rot);
    };
    let mut body = drive.body(boat.position, boat.velocity);
    body.driven = rowed;
    // From 26.3 on (`Entity.commonTick`) before anything else in the tick.
    let glides_first = session_protocol() >= PROTOCOL_26_3;
    if glides_first {
        glide(boat);
        body.position = boat.position;
    }
    let old = drive.status;
    let status = drive.status(world, &bounding_box(boat.position));
    drive.status = Some(status);
    // The current it floats in carries it.
    body.base_tick(place);
    boat.velocity = body.velocity;
    if !glides_first {
        glide(boat);
    }
    let paddles = if rowed {
        drive.float(boat, old, status, world);
        let paddles = drive.control(boat);
        (body.position, body.velocity) = (boat.position, boat.velocity);
        body.last_yd = drive.last_yd;
        body.move_by_speed(place);
        Some(paddles)
    } else {
        (body.position, body.velocity) = (boat.position, DVec3::ZERO);
        if glides_first {
            drive.delta_rotation = 0.0;
        }
        None
    };
    // Once in `AbstractBoat.tick`'s own move and once at its end.
    body.apply_block_effects(world);
    body.apply_block_effects(world);
    (boat.position, boat.velocity) = drive.put_back(body);
    paddles
}

/// `AbstractBoat.handleEntityEvent` (26.3), for a boat of the speed `velocity`
/// that this client moves: the bubble column under it drags it down, or
/// throws it up. Before 26.3 the server sent the speed itself.
pub fn column_event(velocity: &mut DVec3, launch: bool) {
    if launch {
        velocity.y = COLUMN_LAUNCH;
    } else {
        velocity.y += COLUMN_PULL;
    }
}

/// A tick's turn of a rower with their boat, which the view makes over the
/// frames to the next tick.
pub struct RiderTurn {
    turn: f32,
    /// Where the rower faces already, which the mouse may still change.
    pub end: f32,
}

impl RiderTurn {
    pub fn new(from: f32, end: f32) -> Self {
        Self {
            turn: end - from,
            end,
        }
    }

    /// `Entity.getViewYRot`: where the view faces `partial_tick` into the tick.
    pub fn view(&self, partial_tick: f32) -> f32 {
        self.end - self.turn * (1.0 - partial_tick)
    }
}

/// `AbstractBoat.clampRotation`: where a rider facing `rider_y_rot` looks,
/// at most 105 degrees off the boat's bow.
pub fn rider_look(boat_y_rot: f32, rider_y_rot: f32) -> f32 {
    let off = crate::entity::wrap_degrees(rider_y_rot - boat_y_rot);
    rider_y_rot + off.clamp(-105.0, 105.0) - off
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::movement::{Pushed, push_by_moving_piston};
    use crate::world::block::model::Direction;
    use crate::world::piston::MovingPiston;

    fn rowed(drive: &mut Drive, boat: &mut Boat, keys: Keys) -> [bool; 2] {
        drive.keys = keys;
        drive.control(boat)
    }

    /// Forward rows both paddles and pushes 0.04 along the bow; a turn
    /// alone rows the outer paddle, gathers a degree a tick and creeps
    /// forward; backing rows neither.
    #[test]
    fn the_oars_push_and_turn() {
        let mut drive = Drive::default();
        let mut boat = Boat {
            position: DVec3::ZERO,
            velocity: DVec3::ZERO,
            y_rot: 0.0,
            x_rot: 0.0,
        };
        let forward = Keys {
            up: true,
            ..Keys::default()
        };
        assert_eq!(rowed(&mut drive, &mut boat, forward), [true, true]);
        assert!((boat.velocity.z - 0.04).abs() < 1.0e-6 && boat.velocity.x.abs() < 1.0e-9);

        boat.velocity = DVec3::ZERO;
        let right = Keys {
            right: true,
            ..Keys::default()
        };
        assert_eq!(rowed(&mut drive, &mut boat, right), [true, false]);
        assert_eq!(rowed(&mut drive, &mut boat, right), [true, false]);
        assert_eq!((drive.delta_rotation, boat.y_rot), (2.0, 3.0));
        assert!(boat.velocity.length() > 0.009 && boat.velocity.length() < 0.011);

        let back = Keys {
            down: true,
            ..Keys::default()
        };
        assert_eq!(
            rowed(&mut Drive::default(), &mut boat, back),
            [false, false]
        );
    }

    /// A boat low in the water is lifted, one on land or in the air only
    /// falls, and each drags its speed and turning by its own share.
    #[test]
    fn water_lifts_and_everything_drags() {
        let world_free = |status, drive: &mut Drive, boat: &mut Boat| {
            // `float` reads the world only on the tick a boat lands in water.
            let chunks = crate::world::chunk::ChunkStore::new(2);
            let world =
                CollisionWorld::new(&chunks, crate::world::block::BlockStateTable::native());
            drive.float(boat, Some(status), status, world);
        };
        let moving = Boat {
            position: DVec3::new(0.0, 63.5, 0.0),
            velocity: DVec3::new(1.0, 0.0, 0.0),
            y_rot: 0.0,
            x_rot: 0.0,
        };

        let mut drive = Drive {
            water_level: 64.0,
            delta_rotation: 10.0,
            ..Drive::default()
        };
        let mut boat = moving;
        world_free(Status::InWater, &mut drive, &mut boat);
        let lift = (64.0 - 63.5) / HEIGHT * (GRAVITY / 0.65);
        assert!((boat.velocity.y - (lift - GRAVITY) * 0.75).abs() < 1.0e-9);
        assert!((boat.velocity.x - f64::from(0.9_f32)).abs() < 1.0e-9);
        assert_eq!(drive.delta_rotation, 9.0);

        let mut drive = Drive {
            land_friction: 0.6,
            ..Drive::default()
        };
        let mut boat = moving;
        world_free(Status::OnLand, &mut drive, &mut boat);
        assert_eq!(boat.velocity.y, -GRAVITY);
        assert!((boat.velocity.x - f64::from(0.6_f32)).abs() < 1.0e-9);

        let mut boat = moving;
        world_free(Status::UnderWater, &mut Drive::default(), &mut boat);
        assert!((boat.velocity.x - f64::from(0.45_f32)).abs() < 1.0e-9);
        assert!(boat.velocity.y > -GRAVITY);
    }

    /// A stone rising under a boat takes it along, and however many push it
    /// no further than 0.51 in a tick.
    #[test]
    fn a_piston_takes_a_boat_along() {
        let chunks = crate::world::chunk::ChunkStore::new(2);
        let table = crate::world::block::BlockStateTable::native();
        let place = Place {
            world: CollisionWorld::new(&chunks, table),
            fast_lava: false,
        };
        let stone = table.find_state("stone", &[]);
        let mut piston = MovingPiston::new(stone, Direction::Up, true, false);
        piston.progress = 0.5;
        let mut drive = Drive::default();
        let at = DVec3::new(8.5, 64.5, 8.5);
        let (at, _) = drive.moved_by(DIMENSIONS, at, DVec3::ZERO, |boat| {
            push_by_moving_piston(boat, place, BlockPos::new(8, 64, 8), &piston, 1.0, 1);
        });
        assert!((at.y - 65.01).abs() < 1.0e-9, "{at}");
        let mut push = |tick| {
            drive.moved_by(DIMENSIONS, at, DVec3::ZERO, |boat| {
                boat.push(place, DVec3::Y * 0.3, tick)
            })
        };
        assert_eq!(push(1).0, at);
        assert!((push(2).0.y - at.y - 0.3).abs() < 1.0e-9);
    }

    /// A piston on its way in is ground to stand on like any other, its head
    /// two cells above where it is.
    #[test]
    fn a_boat_stands_on_a_moving_piston() {
        let chunks = crate::world::chunk::ChunkStore::with_origin_chunk();
        let table = crate::world::block::BlockStateTable::native();
        let moving = table.find_state("moving_piston", &[("facing", "up"), ("type", "normal")]);
        chunks.set_block_state(8, 62, 8, moving, table);
        let base = table.find_state("piston", &[("facing", "up"), ("extended", "false")]);
        let mut anim = crate::world::block_entity_anim::BlockEntityAnimStore::default();
        let piston = MovingPiston::new(base, Direction::Up, false, true);
        anim.pistons.insert(BlockPos::new(8, 62, 8), piston);
        let place = Place {
            world: CollisionWorld::with_block_entities(&chunks, table, &anim),
            fast_lava: false,
        };
        let at = DVec3::new(8.5, 64.0, 8.5);
        assert_eq!(ground_friction(place.world, &bounding_box(at)), 0.6);
        let falls = DVec3::Y * -0.04;
        let (after, _) = (Drive::default()).moved_by(DIMENSIONS, at, falls, |boat| {
            boat.move_by_speed(place);
        });
        assert_eq!(after, at);
    }

    /// Pushed along, a boat the server moves keeps the ground it was told of;
    /// one this client moves is on none it doesn't fall onto.
    #[test]
    fn a_push_tells_only_a_driven_boat_about_the_ground() {
        let chunks = crate::world::chunk::ChunkStore::new(2);
        let table = crate::world::block::BlockStateTable::native();
        let place = Place {
            world: CollisionWorld::new(&chunks, table),
            fast_lava: false,
        };
        let (at, by) = (DVec3::new(8.5, 100.0, 8.5), DVec3::X * 0.5);
        for driven in [false, true] {
            let mut drive = Drive {
                on_ground: true,
                ..Drive::default()
            };
            let (after, _) = drive.moved_by(DIMENSIONS, at, DVec3::ZERO, |boat| {
                boat.driven = driven;
                boat.push(place, by, 1);
            });
            assert_eq!((after, drive.on_ground), (at + by, !driven));
        }
    }

    /// A boat rowed at another's box stops against it; one it is already
    /// in doesn't hold it.
    #[test]
    fn another_boat_is_in_the_way() {
        let chunks = crate::world::chunk::ChunkStore::new(2);
        fn place<'a>(
            chunks: &'a crate::world::chunk::ChunkStore,
            obstacles: &'a [Aabb],
        ) -> Place<'a> {
            Place {
                world: CollisionWorld {
                    entities: obstacles,
                    ..CollisionWorld::new(chunks, crate::world::block::BlockStateTable::native())
                },
                fast_lava: false,
            }
        }
        let rowing = Boat {
            position: DVec3::new(0.0, 100.0, 0.0),
            velocity: DVec3::new(0.0, 0.0, 0.5),
            y_rot: 0.0,
            x_rot: 0.0,
        };
        let ticked = |obstacles: &[Aabb], rowed| {
            let mut boat = rowing;
            let (mut drive, mut glide) = (Drive::default(), Glide::default());
            let place = place(&chunks, obstacles);
            tick(&mut boat, &mut drive, &mut glide, place, rowed);
            boat
        };
        // In the air, so only its own drag and fall change its speed.
        let free = ticked(&[], true);
        assert!(free.position.z > 0.4);

        let ahead = bounding_box(DVec3::new(0.0, 100.0, WIDTH + 0.1));
        let boat = ticked(&[ahead], true);
        assert!((boat.position.z - 0.1).abs() < 1.0e-6 && boat.velocity.z == 0.0);

        let around = bounding_box(DVec3::new(0.0, 100.0, 0.2));
        assert_eq!(ticked(&[around], true).position.z, free.position.z);

        // One that someone else rows stays where the server has it.
        let theirs = ticked(&[], false);
        assert_eq!(
            (theirs.position, theirs.velocity),
            (rowing.position, DVec3::ZERO)
        );
    }

    /// The view goes from where the rower faced to where they do now, and
    /// with the mouse.
    #[test]
    fn a_turn_is_shared_between_the_frames() {
        let mut turn = RiderTurn::new(10.0, 14.0);
        assert_eq!((turn.view(0.0), turn.view(1.0)), (10.0, 14.0));
        turn.end += 30.0;
        assert_eq!(turn.view(0.5), 42.0);
    }

    /// A rider may look 105 degrees either side of the bow and no further.
    #[test]
    fn the_rider_turns_with_the_boat() {
        assert_eq!(rider_look(0.0, 90.0), 90.0);
        assert_eq!(rider_look(0.0, 120.0), 105.0);
        assert_eq!(rider_look(350.0, -130.0), -115.0);
    }

    fn standing(bottom: f64, top: f64) -> Aabb {
        Aabb::new(DVec3::new(-0.3, bottom, -0.3), DVec3::new(0.3, top, 0.3))
    }

    fn afloat() -> Hull {
        Hull {
            aabb: bounding_box(DVec3::ZERO),
            under_water: false,
        }
    }

    /// Up to 1.21.11 a boat keeps water off its riders and lava not at all,
    /// and their eyes out of both while they are level with it.
    #[test]
    fn an_old_boat_keeps_all_water_off_its_riders() {
        let rider = standing(0.2, 2.0);
        assert_eq!(afloat().wet_from(&rider, FluidKind::Water, 774), None);
        assert_eq!(afloat().wet_from(&rider, FluidKind::Lava, 774), Some(0.2));
        assert!(afloat().covers_eyes(0.3, 774));
        assert!(!afloat().covers_eyes(-0.1, 774) && !afloat().covers_eyes(1.5, 774));
    }

    /// From 26.1 on it keeps either fluid off what of them is inside it.
    #[test]
    fn a_new_boat_keeps_its_inside_dry() {
        for protocol in [PROTOCOL_26_1, PROTOCOL_26_3] {
            for kind in [FluidKind::Water, FluidKind::Lava] {
                let wet_from =
                    |bottom, top| afloat().wet_from(&standing(bottom, top), kind, protocol);
                assert_eq!(wet_from(0.2, 2.0), Some(HEIGHT));
                assert_eq!(wet_from(1.0, 2.0), Some(1.0));
                assert_eq!(wet_from(0.1, HEIGHT), None);
            }
            assert!(afloat().covers_eyes(0.3, protocol));
            assert!(!afloat().covers_eyes(1.5, protocol));
        }
    }

    #[test]
    fn a_boat_under_water_keeps_nothing_dry() {
        let sunk = Hull {
            under_water: true,
            ..afloat()
        };
        for protocol in [774, PROTOCOL_26_1] {
            let rider = standing(0.2, 2.0);
            assert_eq!(sunk.wet_from(&rider, FluidKind::Water, protocol), Some(0.2));
            assert!(!sunk.covers_eyes(0.3, protocol));
        }
    }

    /// A bubble column throws a boat up however it moved, and drags it down
    /// from the speed it had.
    #[test]
    fn a_bubble_column_takes_hold_of_a_boat() {
        let mut velocity = DVec3::new(0.3, -0.2, 0.1);
        column_event(&mut velocity, false);
        assert!((velocity.y + 0.9).abs() < 1.0e-12);
        column_event(&mut velocity, true);
        assert_eq!(velocity, DVec3::new(0.3, 0.6, 0.1));
    }
}
