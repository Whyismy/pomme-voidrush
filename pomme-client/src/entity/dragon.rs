//! Vanilla `EnderDragon`'s client side: the wing-flap clock and the flight
//! history (`DragonFlightHistory`) its neck and tail trail along, plus the
//! synced phase that seats it.

use glam::DVec3;

use crate::physics::aabb::Aabb;
use crate::physics::movement::{mth_cos, mth_sin};

/// `DragonFlightHistory.LENGTH`.
const HISTORY: usize = 64;

/// `EnderDragon.DATA_PHASE`.
pub const PHASE_DATA: u8 = 16;

#[derive(Clone)]
pub struct DragonState {
    pub flap_time: f32,
    pub prev_flap_time: f32,
    /// `(y, yRot)` a tick apart, `head` the newest; `None` until the first
    /// record fills it.
    history: Option<([(f64, f32); HISTORY], usize)>,
    /// The `EnderDragonPhase` id.
    pub phase: i32,
}

impl Default for DragonState {
    fn default() -> Self {
        Self {
            flap_time: 0.0,
            prev_flap_time: 0.0,
            history: None,
            // `HOLDING_PATTERN`.
            phase: 0,
        }
    }
}

impl DragonState {
    /// `AbstractDragonSittingPhase`: flaming, scanning, attacking.
    pub fn is_sitting(&self) -> bool {
        matches!(self.phase, 5..=7)
    }

    /// `LANDING` or `TAKEOFF`.
    pub fn is_landing_or_taking_off(&self) -> bool {
        matches!(self.phase, 3 | 4)
    }

    /// `EnderDragon.aiStep` on the client: the flap advances by how fast it
    /// flies (faster gliding flaps slower, climbing flaps harder), and the
    /// flight history records this tick unless it has no AI.
    pub fn tick(&mut self, y: f64, y_rot: f32, velocity: DVec3, no_ai: bool, dying: bool) {
        self.prev_flap_time = self.flap_time;
        if dying {
            return;
        }
        let horizontal = (velocity.x * velocity.x + velocity.z * velocity.z).sqrt() as f32;
        let mut step = 0.2 / (horizontal * 10.0 + 1.0);
        step *= 2.0_f64.powf(velocity.y) as f32;
        // TODO: half speed while `inWall`.
        self.flap_time += if self.is_sitting() { 0.1 } else { step };
        if no_ai {
            self.flap_time = 0.5;
        } else {
            self.record(y, wrap_degrees(y_rot));
        }
    }

    /// `EnderDragon.subEntities` as `aiStep` places them: the boxes a dragon
    /// at `position` facing `y_rot` is hit by, in the order of their entity
    /// ids, which follow its own.
    pub fn parts(&self, position: DVec3, y_rot: f32) -> [Aabb; 8] {
        const RADIANS: f32 = 0.017_453_292;
        let (y5, y_rot5) = self.sample(5, 1.0);
        let tilt = (y5 - self.sample(10, 1.0).0) as f32 * 10.0 * RADIANS;
        let (cos_tilt, sin_tilt) = (mth_cos(tilt), mth_sin(tilt));
        let yaw = y_rot * RADIANS;
        let (sin, cos) = (mth_sin(yaw), mth_cos(yaw));
        let part = |width: f64, height: f64, x: f32, y: f64, z: f32| {
            let at = position + DVec3::new(f64::from(x), y, f64::from(z));
            Aabb::from_center(at, width / 2.0, height / 2.0)
        };
        let head_y = if self.is_sitting() {
            -1.0
        } else {
            (y5 - self.sample(0, 1.0).0) as f32
        };
        let ahead = |size: f64, reach: f32| {
            part(
                size,
                size,
                sin * reach * cos_tilt,
                f64::from(head_y + sin_tilt * reach),
                -cos * reach * cos_tilt,
            )
        };
        let tail = |i: u8| {
            let (y, back_y_rot) = self.sample(12 + usize::from(i) * 2, 1.0);
            let yaw = yaw + wrap_degrees(back_y_rot - y_rot5) * RADIANS;
            let reach = f32::from(i + 1) * 2.0;
            part(
                2.0,
                2.0,
                -(sin * 1.5 + mth_sin(yaw) * reach) * cos_tilt,
                y - y5 - f64::from((reach + 1.5) * sin_tilt) + 1.5,
                (cos * 1.5 + mth_cos(yaw) * reach) * cos_tilt,
            )
        };
        [
            ahead(1.0, 6.5),
            ahead(3.0, 5.5),
            part(5.0, 3.0, sin * 0.5, 0.0, -cos * 0.5),
            tail(0),
            tail(1),
            tail(2),
            part(4.0, 2.0, cos * 4.5, 2.0, sin * 4.5),
            part(4.0, 2.0, cos * -4.5, 2.0, sin * -4.5),
        ]
    }

    /// `DragonFlightHistory.record`.
    fn record(&mut self, y: f64, y_rot: f32) {
        let (samples, head) = self
            .history
            .get_or_insert(([(y, y_rot); HISTORY], HISTORY - 1));
        *head = (*head + 1) % HISTORY;
        samples[*head] = (y, y_rot);
    }

    /// `DragonFlightHistory.get(index, partialTick)`: the sample `index`
    /// ticks back, eased from the one before it.
    pub fn sample(&self, index: usize, partial_tick: f32) -> (f64, f32) {
        let Some((samples, head)) = &self.history else {
            return (0.0, 0.0);
        };
        let at = |i: usize| samples[(head + HISTORY - i % HISTORY) % HISTORY];
        let (y, y_rot) = at(index);
        let (y1, y_rot1) = at(index + 1);
        (
            y1 + (y - y1) * f64::from(partial_tick),
            y_rot1 + wrap_degrees(y_rot - y_rot1) * partial_tick,
        )
    }
}

/// `Mth.wrapDegrees`.
pub fn wrap_degrees(degrees: f32) -> f32 {
    let wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped - 360.0
    } else if wrapped < -180.0 {
        wrapped + 360.0
    } else {
        wrapped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_starts_full_and_reads_back_in_order() {
        let mut dragon = DragonState::default();
        dragon.tick(10.0, 0.0, DVec3::ZERO, false, false);
        // The first record fills every sample.
        assert_eq!(dragon.sample(40, 1.0), (10.0, 0.0));
        dragon.tick(11.0, 90.0, DVec3::ZERO, false, false);
        dragon.tick(12.0, 180.0, DVec3::ZERO, false, false);
        assert_eq!(dragon.sample(0, 1.0), (12.0, 180.0));
        assert_eq!(dragon.sample(1, 1.0), (11.0, 90.0));
        // Halfway between a tick back and two.
        assert_eq!(dragon.sample(1, 0.5), (10.5, 45.0));
    }

    #[test]
    fn a_level_dragon_stretches_out_along_its_facing() {
        let mut dragon = DragonState::default();
        dragon.tick(100.0, 0.0, DVec3::ZERO, false, false);
        let feet = |b: &Aabb| ((b.min + b.max) / 2.0).with_y(b.min.y);
        let parts = dragon.parts(DVec3::new(0.0, 100.0, 0.0), 0.0);
        let near = |i: usize, x: f64, y: f64, z: f64| {
            let off = feet(&parts[i]).distance(DVec3::new(x, y, z));
            assert!(off < 1.0e-4, "part {i} is {off} off");
        };
        // Its head is at its own back: the dragon's model faces -z at yaw 0.
        near(0, 0.0, 100.0, -6.5);
        near(1, 0.0, 100.0, -5.5);
        near(2, 0.0, 100.0, -0.5);
        near(3, 0.0, 101.5, 3.5);
        near(5, 0.0, 101.5, 7.5);
        near(6, 4.5, 102.0, 0.0);
        near(7, -4.5, 102.0, 0.0);
    }

    #[test]
    fn flap_speeds_up_while_slow_and_climbing() {
        let mut gliding = DragonState::default();
        gliding.tick(0.0, 0.0, DVec3::new(1.0, 0.0, 0.0), false, false);
        let mut hovering = DragonState::default();
        hovering.tick(0.0, 0.0, DVec3::ZERO, false, false);
        assert!(hovering.flap_time > gliding.flap_time);
        assert!((hovering.flap_time - 0.2).abs() < 1e-6);
        let mut parked = DragonState::default();
        parked.tick(0.0, 0.0, DVec3::ZERO, true, false);
        assert_eq!(parked.flap_time, 0.5);
    }
}
