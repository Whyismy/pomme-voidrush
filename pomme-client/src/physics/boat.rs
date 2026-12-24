//! A boat rowed by the player in it, as vanilla's is: the boat is
//! `isLocalInstanceAuthoritative` for the player at its oars, so the server
//! stops moving it and waits for the client's `move_vehicle`.
//! `AbstractBoat.tick`'s `getStatus`, `floatBoat` and `controlBoat`, then
//! `Entity.move`.
// A bubble column's pull on the boat is the server's to give.

use glam::DVec3;

use crate::entity::dimensions::EntityDimensions;
use crate::physics::aabb::Aabb;
use crate::physics::block_shape::CollisionContext;
use crate::physics::collision::{CollisionWorld, no_collision, state_boxes};
use crate::physics::movement::{DEG_TO_RAD, mth_cos, mth_sin};
use crate::physics::vehicle::{
    Body, Contact, Falls, Glide, Place, Pose, Traits, cells, fluid_height,
};
use crate::position::BlockPos;
use crate::world::block::FluidKind;

/// Every boat's and raft's box (`EntityType.*_BOAT`'s `sized`).
pub const WIDTH: f64 = 1.375;
pub const HEIGHT: f64 = 0.5625;
const DIMENSIONS: EntityDimensions = EntityDimensions {
    width: WIDTH as f32,
    height: HEIGHT as f32,
};
/// A boat doesn't step up, and soul sand slows it like anything else.
const TRAITS: Traits = Traits {
    falls: Falls::Boat,
    step: 0.0,
    drifts: true,
    efficiency: 0.0,
    weaving: false,
    stands_on_lava: false,
};
/// `AbstractBoat.getDefaultGravity`.
const GRAVITY: f64 = 0.04;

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
    contact: Contact,
    /// The way to where the server put it while it is rowed.
    pub glide: Glide,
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
    let ctx = CollisionContext::entity(aabb.min.y, false, false);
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
                state_boxes(
                    world.block_state_table,
                    state,
                    BlockPos::new(x, y, z),
                    &ctx,
                    DVec3::ZERO,
                    &mut boxes,
                );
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
    /// `AbstractBoat.isUnderWater`.
    pub fn is_under_water(&self) -> bool {
        matches!(
            self.status,
            Some(Status::UnderWater | Status::UnderFlowingWater)
        )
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
        let mut fall = -GRAVITY;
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

/// One tick of the boat this client moves: it floats, answers its rower's
/// keys and moves, stopped by blocks and by
/// what a boat can't pass through (`AbstractBoat.canVehicleCollide`: other
/// boats and whatever can be pushed, its own riders aside). The paddles
/// rowing, left then right.
pub fn tick(boat: &mut Boat, drive: &mut Drive, place: Place<'_>) -> [bool; 2] {
    let world = place.world;
    let old = drive.status;
    let status = drive.status(world, &bounding_box(boat.position));
    drive.status = Some(status);
    let mut body = Body::new(
        boat.position,
        boat.velocity,
        drive.on_ground,
        DIMENSIONS,
        TRAITS,
        std::mem::take(&mut drive.contact),
    );
    // `Entity.baseTick`: the current it floats in carries it.
    body.touch_fluids(place, false);
    boat.velocity = body.velocity;
    let at = Pose {
        position: boat.position,
        y_rot: boat.y_rot,
        x_rot: boat.x_rot,
    };
    let now = drive.glide.step(at, DIMENSIONS, world);
    (boat.position, boat.y_rot, boat.x_rot) = (now.position, now.y_rot, now.x_rot);
    drive.float(boat, old, status, world);
    let paddles = drive.control(boat);
    (body.position, body.velocity) = (boat.position, boat.velocity);
    body.last_yd = drive.last_yd;
    body.move_by_speed(place);
    // Once in `AbstractBoat.tick`'s own move and once at its end.
    body.apply_block_effects(world);
    body.apply_block_effects(world);
    (boat.position, boat.velocity) = (body.position, body.velocity);
    drive.last_yd = body.last_yd;
    drive.on_ground = body.on_ground;
    drive.contact = body.contact;
    paddles
}

/// A tick's turn of a rower with their boat, as the view makes it over the
/// frames to the next tick.
pub struct RiderTurn {
    turn: f32,
    turned: f32,
    /// Where the rower faces once turned, exactly as vanilla adds it up; the
    /// view gets there in steps that round differently.
    pub end: f32,
    /// What the view last faced, or none once the mouse moved it as well.
    shown: Option<f32>,
}

impl RiderTurn {
    pub fn new(from: f32, turn: f32, end: f32) -> Self {
        Self {
            turn,
            turned: 0.0,
            end,
            shown: Some(from),
        }
    }

    /// Where the view, which faces `y_rot`, does `partial_tick` into the tick.
    pub fn show(&mut self, y_rot: f32, partial_tick: f32) -> f32 {
        let turned = self.turn * partial_tick;
        let now = y_rot + (turned - self.turned);
        self.turned = turned;
        self.shown = (self.shown == Some(y_rot)).then_some(now);
        now
    }

    /// Where it does at the end of the tick.
    pub fn finish(self, y_rot: f32) -> f32 {
        if self.shown == Some(y_rot) {
            self.end
        } else {
            y_rot + (self.turn - self.turned)
        }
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

        let mut drive = Drive::default();
        drive.water_level = 64.0;
        drive.delta_rotation = 10.0;
        let mut boat = moving;
        world_free(Status::InWater, &mut drive, &mut boat);
        let lift = (64.0 - 63.5) / HEIGHT * (GRAVITY / 0.65);
        assert!((boat.velocity.y - (lift - GRAVITY) * 0.75).abs() < 1.0e-9);
        assert!((boat.velocity.x - f64::from(0.9_f32)).abs() < 1.0e-9);
        assert_eq!(drive.delta_rotation, 9.0);

        let mut drive = Drive::default();
        drive.land_friction = 0.6;
        let mut boat = moving;
        world_free(Status::OnLand, &mut drive, &mut boat);
        assert_eq!(boat.velocity.y, -GRAVITY);
        assert!((boat.velocity.x - f64::from(0.6_f32)).abs() < 1.0e-9);

        let mut boat = moving;
        world_free(Status::UnderWater, &mut Drive::default(), &mut boat);
        assert!((boat.velocity.x - f64::from(0.45_f32)).abs() < 1.0e-9);
        assert!(boat.velocity.y > -GRAVITY);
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
        // In the air, so only its own drag and fall change its speed.
        let free = {
            let mut boat = rowing;
            tick(&mut boat, &mut Drive::default(), place(&chunks, &[]));
            boat
        };
        assert!(free.position.z > 0.4);

        let ahead = bounding_box(DVec3::new(0.0, 100.0, WIDTH + 0.1));
        let mut boat = rowing;
        tick(&mut boat, &mut Drive::default(), place(&chunks, &[ahead]));
        assert!((boat.position.z - 0.1).abs() < 1.0e-6 && boat.velocity.z == 0.0);

        let around = bounding_box(DVec3::new(0.0, 100.0, 0.2));
        let mut boat = rowing;
        tick(&mut boat, &mut Drive::default(), place(&chunks, &[around]));
        assert_eq!(boat.position.z, free.position.z);
    }

    /// Without the mouse the view ends the tick exactly where vanilla's
    /// does, and with it exactly the mouse's turn further.
    #[test]
    fn a_turn_shared_between_frames_ends_where_it_should() {
        let mut still = RiderTurn::new(-26.1, -2.3, -26.1 - 2.3);
        let mut view = -26.1;
        for frame in 1..7 {
            view = still.show(view, frame as f32 / 7.0);
        }
        assert_eq!(still.finish(view), -26.1 - 2.3);

        let mut moved = RiderTurn::new(10.0, 4.0, 14.0);
        let view = moved.show(10.0, 0.5) + 30.0;
        assert_eq!(moved.finish(view), 44.0);
    }

    /// A rider may look 105 degrees either side of the bow and no further.
    #[test]
    fn the_rider_turns_with_the_boat() {
        assert_eq!(rider_look(0.0, 90.0), 90.0);
        assert_eq!(rider_look(0.0, 120.0), 105.0);
        assert_eq!(rider_look(350.0, -130.0), -115.0);
    }
}
