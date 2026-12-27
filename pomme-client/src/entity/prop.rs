//! What stands where the server puts it and does nothing by itself: displays
//! and interactions. They carry riders all the same, the player too.

use glam::DVec3;

use super::components::LookDirection;
use super::dimensions::EntityDimensions;
use super::glide::{Gait, Glide, Guided, Pose};
use crate::physics::collision::CollisionWorld;

#[derive(Debug)]
pub struct Prop {
    pub at: Pose,
    /// Where it was a tick ago.
    pub was_at: Pose,
    pub velocity: DVec3,
    pub gait: Gait,
    glide: Glide,
    pub vehicle: Option<i32>,
    pub passengers: Vec<i32>,
    /// It had its turn among the living this tick (`EntityTicks`), as
    /// whatever carries one of them does.
    pub ticked: bool,
}

impl Prop {
    pub fn new(position: DVec3, look: LookDirection, gait: Gait) -> Self {
        let at = Pose::new(position, look);
        Self {
            at,
            was_at: at,
            velocity: DVec3::ZERO,
            gait,
            glide: Glide::at(position),
            vehicle: None,
            passengers: Vec::new(),
            ticked: false,
        }
    }

    /// `ClientLevel.tickNonPassenger`, and a display's glide.
    pub fn tick(&mut self, world: CollisionWorld<'_>) {
        self.was_at = self.at;
        if self.vehicle.is_some() {
            self.velocity = DVec3::ZERO;
        }
        let nothing = || EntityDimensions {
            width: 0.0,
            height: 0.0,
        };
        let to = self.glide.step(self.at, nothing, world);
        self.set_at(to);
    }

    /// `ClientboundSetPassengersPacket` as far as it concerns this one, `id`:
    /// `riders` sit on `vehicle` now, and nobody else does.
    pub fn board(&mut self, id: i32, vehicle: i32, riders: &[i32]) {
        if id == vehicle {
            self.passengers = riders.to_vec();
        } else {
            self.passengers.retain(|rider| !riders.contains(rider));
        }
        if riders.contains(&id) {
            self.vehicle = Some(vehicle);
        } else if self.vehicle == Some(vehicle) {
            self.vehicle = None;
        }
    }

    /// `to`, but for the place of a display that sits on something: its seat
    /// has it there every tick, and from where the server has it it would be
    /// drawn sliding back (worn wings, seated by the server's packet but moved
    /// only to stay tracked). An interaction draws nothing, and is clicked
    /// where the server has it.
    fn seated(&self, was: Pose, to: Pose) -> Pose {
        let keeps = self.vehicle.is_some() && self.gait != Gait::Jump;
        Pose {
            position: if keeps { was.position } else { to.position },
            ..to
        }
    }
}

impl Guided for Prop {
    fn at(&self) -> Pose {
        self.at
    }

    fn set_at(&mut self, to: Pose) {
        self.at = self.seated(self.at, to);
    }

    fn was_at(&self) -> Pose {
        self.was_at
    }

    fn set_was_at(&mut self, to: Pose) {
        self.was_at = self.seated(self.was_at, to);
    }

    fn velocity(&mut self) -> &mut DVec3 {
        &mut self.velocity
    }

    /// Nothing asks whether a prop stands on the ground.
    fn on_ground(&self) -> bool {
        false
    }

    fn set_on_ground(&mut self, _: bool) {}

    fn glide(&self) -> &Glide {
        &self.glide
    }

    fn glide_mut(&mut self) -> &mut Glide {
        &mut self.glide
    }

    fn gait(&self) -> Gait {
        self.gait
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::block::BlockStateTable;
    use crate::world::chunk::ChunkStore;

    fn sent(x: f64) -> Pose {
        Pose::new(DVec3::X * x, LookDirection::new(90.0, 0.0))
    }

    /// A display on its way is a tick further after its turn; one sent
    /// somewhere without a duration was there a tick ago too.
    #[test]
    fn a_display_glides_as_long_as_it_says() {
        let chunks = ChunkStore::new(2);
        let world = CollisionWorld::new(&chunks, BlockStateTable::native());
        let mut prop = Prop::new(DVec3::ZERO, LookDirection::default(), Gait::Even(4));
        prop.synced(sent(4.0), &[], false, false, true);
        assert_eq!((prop.at.position.x, prop.goal()), (0.0, sent(4.0)));
        prop.tick(world);
        assert_eq!((prop.at.position.x, prop.at.y_rot), (1.0, 22.5));
        prop.gait = Gait::Even(0);
        prop.synced(sent(6.0), &[], false, false, true);
        assert_eq!((prop.at, prop.was_at), (sent(6.0), sent(6.0)));
        prop.tick(world);
        assert_eq!(prop.at, sent(6.0));
    }

    /// The server moving a seated display (to keep it tracked) neither moves
    /// it nor changes where it is drawn from, but an interaction can be
    /// clicked there until its seat has it back.
    #[test]
    fn a_seated_display_ignores_server_moves() {
        for gait in [Gait::Even(0), Gait::Jump] {
            let mut prop = Prop::new(DVec3::ZERO, LookDirection::default(), gait);
            prop.board(7, 1, &[7]);
            prop.synced(sent(-3.0), &[], false, false, true);
            let x = if gait == Gait::Jump { -3.0 } else { 0.0 };
            assert_eq!((prop.at.position.x, prop.at.y_rot), (x, 90.0));
            // The server's next small move counts from there all the same.
            assert_eq!(prop.glide().base().x, -3.0);
            assert_eq!(prop.was_at.position.x, 0.0);
        }
    }

    #[test]
    fn who_boards_something_else_is_off_the_first() {
        let mut prop = Prop::new(DVec3::ZERO, LookDirection::default(), Gait::Jump);
        prop.board(7, 7, &[1, 2]);
        prop.board(7, 9, &[2]);
        assert_eq!(prop.passengers, [1]);
        prop.board(7, 9, &[7]);
        assert_eq!(prop.vehicle, Some(9));
        prop.board(7, 9, &[]);
        assert_eq!(prop.vehicle, None);
    }
}
