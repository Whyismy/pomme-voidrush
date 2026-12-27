//! A shulker's lid: how far it is open, the box it makes and what it pushes
//! out of its way. The lid of its box, which works the same, too.

use glam::{DVec3, dvec3};

use crate::physics::aabb::Aabb;
use crate::physics::movement::mth_sin;
use crate::world::block::model::Direction;

/// What a shulker's client half keeps of it.
#[derive(Clone, Copy, Debug)]
pub struct ShulkerLid {
    /// `Shulker.DATA_ATTACH_FACE_ID`: the side it sits on.
    pub attached: Direction,
    /// `Shulker.DATA_PEEK_ID`: how far it means to open, in hundredths.
    pub peek: i8,
    /// `currentPeekAmount`.
    open: f32,
}

impl Default for ShulkerLid {
    fn default() -> Self {
        Self {
            attached: Direction::Down,
            peek: 0,
            open: 0.0,
        }
    }
}

impl ShulkerLid {
    /// `Shulker.updatePeekAmount` and `onPeekAmountChange` for one of `scale`
    /// standing at `at`: the space the lid sweeps, and how far it takes what
    /// is in there. `None` while it isn't opening.
    pub fn tick(&mut self, scale: f32, at: DVec3) -> Option<(Aabb, DVec3)> {
        let aim = f32::from(self.peek) * 0.01;
        let was = physical_peek(self.open);
        if self.open > aim {
            self.open = (self.open - 0.05).clamp(aim, 1.0);
        } else if self.open < aim {
            self.open = (self.open + 0.05).clamp(0.0, aim);
        }
        let is = physical_peek(self.open);
        let moved = (is - was) * scale;
        let up = self.attached.opposite();
        (moved > 0.0).then(|| (swept(scale, up, was, is, at), up.step() * f64::from(moved)))
    }

    /// `Shulker.makeBoundingBox`.
    pub fn bounding_box(&self, scale: f32, at: DVec3) -> Aabb {
        let up = self.attached.opposite();
        swept(scale, up, -1.0, physical_peek(self.open), at)
    }
}

/// `Shulker.getPhysicalPeek`: how far out the lid is, up to a whole block.
fn physical_peek(open: f32) -> f32 {
    0.5 - mth_sin((0.5 + open) * std::f32::consts::PI) * 0.5
}

/// `Shulker.getProgressDeltaAabb`: where the lid of a shulker of `scale` that
/// opens towards `up` passes through between two amounts, `at` being the
/// middle of its underside.
fn swept(scale: f32, up: Direction, from: f32, to: f32, at: DVec3) -> Aabb {
    let size = f64::from(scale);
    let (far, near) = (f64::from(from.max(to)), f64::from(from.min(to)));
    let half = size * 0.5;
    let mut swept = Aabb::new(dvec3(-half, 0.0, -half), dvec3(half, size, half));
    let axis = up.axis();
    if up.step()[axis] > 0.0 {
        swept.max[axis] += far * size;
        swept.min[axis] += (1.0 + near) * size;
    } else {
        swept.min[axis] -= far * size;
        swept.max[axis] -= (1.0 + near) * size;
    }
    swept.offset(at)
}

/// `ShulkerBoxBlockEntity.moveCollidedEntities`: the space in front of the box
/// at `at` (the middle of its underside) whose lid went on opening towards
/// `up`, and how far it takes what is in there.
pub fn box_push(up: Direction, was: f32, is: f32, at: DVec3) -> (Aabb, DVec3) {
    let swept = swept(1.0, up, was, is, at);
    let far = (swept.max - swept.min)[up.axis()] + 0.01;
    (swept, up.step() * far)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lid_lifts_what_stands_on_it() {
        let mut lid = ShulkerLid::default();
        let at = dvec3(0.5, 64.0, 0.5);
        let closed = lid.bounding_box(1.0, at);
        assert_eq!(
            (closed.min, closed.max),
            (dvec3(0.0, 64.0, 0.0), dvec3(1.0, 65.0, 1.0))
        );
        assert!(lid.tick(1.0, at).is_none());

        // `Shulker$ShulkerPeekGoal` opens it by 30, all the way by 100.
        lid.peek = 100;
        let mut lifted = 0.0;
        for _ in 0..20 {
            let before = lid.bounding_box(1.0, at).max.y;
            let (swept, by) = lid.tick(1.0, at).expect("opening");
            assert_eq!(
                (swept.min.y, swept.max.y),
                (before, lid.bounding_box(1.0, at).max.y)
            );
            assert_eq!((by.x, by.z), (0.0, 0.0));
            lifted += by.y;
        }
        assert!((lifted - 1.0).abs() < 1.0e-6, "{lifted}");
        assert!(lid.tick(1.0, at).is_none(), "open");
        lid.peek = 0;
        assert!(lid.tick(1.0, at).is_none(), "closing pushes nothing");
        assert!(lid.bounding_box(1.0, at).max.y < 66.0);
    }

    #[test]
    fn a_hanging_shulker_opens_downwards() {
        let mut lid = ShulkerLid {
            attached: Direction::Up,
            peek: 100,
            ..ShulkerLid::default()
        };
        let at = dvec3(0.5, 64.0, 0.5);
        while lid.tick(1.0, at).is_some() {}
        let open = lid.bounding_box(1.0, at);
        assert_eq!((open.min.y, open.max.y), (63.0, 65.0));
    }

    #[test]
    fn a_box_moves_what_is_in_front_of_it() {
        let at = dvec3(0.5, 64.0, 0.5);
        let (swept, by) = box_push(Direction::Up, 0.0, 0.1, at);
        assert_eq!(
            (swept.min.y, swept.max.y),
            (65.0, 65.0 + f64::from(0.1_f32))
        );
        assert!((by.y - 0.11).abs() < 1.0e-6);
        let (swept, by) = box_push(Direction::West, 0.0, 0.1, at);
        assert!((swept.max.x, swept.min.y, swept.max.y) == (0.0, 64.0, 65.0));
        assert!((by.x + 0.11).abs() < 1.0e-6);
    }
}
