//! How a living entity's body follows its head and its steps:
//! `LivingEntity.tickHeadTurn` for a player, and for a mob its
//! `BodyRotationControl`, which turns the head after the body as well.

use azalea_registry::builtin::EntityKind;

use super::components::LookDirection;
use super::{LivingEntity, near_angle, wrap_degrees};
use crate::physics::ridden::is_camel;

/// `HEAD_STABLE_ANGLE`: what turns less hasn't turned its head.
const STILL_ANGLE: f32 = 15.0;
/// `DELAY_UNTIL_STARTING_TO_FACE_FORWARD`, and how long the body then takes.
const STILL_TICKS: i32 = 10;
const TURN_TICKS: f32 = 10.0;

/// What a mob's `BodyRotationControl` keeps between ticks.
#[derive(Debug, Default)]
pub struct BodyControl {
    /// `headStableTime` and `lastStableYHeadRot`.
    still_ticks: i32,
    still_head: f32,
}

/// `Mth.rotateIfNecessary`: `angle`, or as far from `target` as it may be. It
/// comes out within half a turn of `target`.
fn turned_to(angle: f32, target: f32, most: f32) -> f32 {
    target - wrap_degrees(target - angle).clamp(-most, most)
}

/// Whether an entity of this kind is a `Mob`, of those that live.
pub fn is_mob(kind: EntityKind) -> bool {
    !matches!(
        kind,
        EntityKind::Player | EntityKind::Mannequin | EntityKind::ArmorStand
    )
}

/// `Mob.getMaxHeadYRot`: how far the head turns from the body.
fn head_turns(kind: EntityKind) -> f32 {
    match kind {
        EntityKind::Axolotl | EntityKind::Dolphin => 1.0,
        EntityKind::Frog => 5.0,
        EntityKind::Goat => 15.0,
        EntityKind::Breeze => 30.0,
        k if is_camel(k) => 30.0,
        EntityKind::Armadillo => 32.0,
        EntityKind::Ravager => 45.0,
        EntityKind::Sniffer => 50.0,
        EntityKind::Shulker => 180.0,
        _ => 75.0,
    }
}

impl LivingEntity {
    /// The turning in `LivingEntity.tick`, once it has moved. `carries_mob`: a
    /// mob sits on it first of all.
    pub fn turn_body(&mut self, carries_mob: bool, game_time: i64) {
        let refuses = is_camel(self.entity_type) && self.mount.refuses(game_time);
        if !refuses {
            self.tick_head_turn(carries_mob);
        }
        self.turn_old_angles();
        if refuses {
            self.hold_head(head_turns(self.entity_type));
        }
    }

    /// Last tick's angles stay within half a turn of this one's.
    fn turn_old_angles(&mut self) {
        let y_rot = near_angle(self.prev_look_dir.y_rot_deg(), self.look_dir.y_rot_deg());
        self.prev_look_dir = LookDirection::new(y_rot, self.prev_look_dir.x_rot_deg());
        self.prev_body_y_rot_deg = near_angle(self.prev_body_y_rot_deg, self.body_y_rot_deg);
        self.prev_head_y_rot_deg = near_angle(self.prev_head_y_rot_deg, self.head_y_rot_deg);
    }

    fn tick_head_turn(&mut self, carries_mob: bool) {
        let y_rot = self.look_dir.y_rot_deg();
        match self.entity_type {
            EntityKind::Player | EntityKind::Mannequin => return self.turn_as_player(),
            EntityKind::ArmorStand => {
                self.prev_body_y_rot_deg = self.prev_look_dir.y_rot_deg();
                self.body_y_rot_deg = y_rot;
                return;
            }
            // `ShulkerBodyRotationControl` does nothing.
            EntityKind::Shulker => return,
            EntityKind::Phantom => {
                self.head_y_rot_deg = self.body_y_rot_deg;
                self.body_y_rot_deg = y_rot;
                return;
            }
            // Nor does a creaking that is watched.
            EntityKind::Creaking if self.holds_on => return,
            EntityKind::Armadillo if self.armadillo.is_scared() => return,
            EntityKind::HappyGhast if !self.passengers.is_empty() => {
                self.head_y_rot_deg = y_rot;
                self.body_y_rot_deg = y_rot;
            }
            // They look where their body does.
            EntityKind::Endermite | EntityKind::Silverfish => self.body_y_rot_deg = y_rot,
            _ => {}
        }
        self.control_body(carries_mob);
    }

    /// `BodyRotationControl.clientTick`.
    fn control_body(&mut self, carries_mob: bool) {
        let most = head_turns(self.entity_type);
        let dx = self.position.x - self.prev_position.x;
        let dz = self.position.z - self.prev_position.z;
        if dx * dx + dz * dz > f64::from(2.500_000_3e-7_f32) {
            self.body_y_rot_deg = self.look_dir.y_rot_deg();
            self.head_y_rot_deg = turned_to(self.head_y_rot_deg, self.body_y_rot_deg, most);
            self.body_control.still_head = self.head_y_rot_deg;
            self.body_control.still_ticks = 0;
            return;
        }
        if carries_mob {
            return;
        }
        let head = self.head_y_rot_deg;
        let control = &mut self.body_control;
        if (head - control.still_head).abs() > STILL_ANGLE {
            control.still_ticks = 0;
            control.still_head = head;
            self.body_y_rot_deg = turned_to(self.body_y_rot_deg, head, most);
            return;
        }
        control.still_ticks += 1;
        if control.still_ticks > STILL_TICKS {
            let turned = ((control.still_ticks - STILL_TICKS) as f32 / TURN_TICKS).clamp(0.0, 1.0);
            self.body_y_rot_deg = turned_to(self.body_y_rot_deg, head, most * (1.0 - turned));
        }
    }

    /// `Mob.clampHeadRotationToBody`: the head turns no further than `most`
    /// from the body.
    fn hold_head(&mut self, most: f32) {
        let off = wrap_degrees(self.body_y_rot_deg - self.head_y_rot_deg);
        self.head_y_rot_deg = self.head_y_rot_deg + off - off.clamp(-most, most);
    }

    /// `LivingEntity.tick`'s way to turn, of a player: toward where they walk,
    /// and never more than 50 degrees from the head.
    fn turn_as_player(&mut self) {
        let dx = self.position.x - self.prev_position.x;
        let dz = self.position.z - self.prev_position.z;
        let dist_sq = (dx * dx + dz * dz) as f32;

        if dist_sq > 0.0025 {
            let walk_dir = -(dx as f32).atan2(dz as f32).to_degrees();
            let diff_from_look = wrap_degrees(self.look_dir.y_rot_deg() - walk_dir).abs();
            let body_target = if diff_from_look > 95.0 && diff_from_look < 265.0 {
                walk_dir - 180.0
            } else {
                walk_dir
            };
            let diff = wrap_degrees(body_target - self.body_y_rot_deg);
            self.body_y_rot_deg += diff * 0.3;
        }

        let head_diff = wrap_degrees(self.head_y_rot_deg - self.body_y_rot_deg);
        if head_diff.abs() > 50.0 {
            self.body_y_rot_deg += head_diff - head_diff.signum() * 50.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::components::{LookDirection, Position};

    fn mob(kind: EntityKind, y_rot: f32) -> LivingEntity {
        let look = LookDirection::new(y_rot, 0.0);
        LivingEntity::new(kind, Position::default(), look, uuid::Uuid::nil())
    }

    /// A walking mob's body looks ahead at once, and its head, a turn behind
    /// or not, within half a turn of it: where a horse has whoever boards it
    /// look.
    #[test]
    fn a_walking_mob_looks_ahead() {
        let mut horse = mob(EntityKind::Horse, -177.0);
        horse.head_y_rot_deg = 183.0;
        horse.turn_body(false, 0);
        assert_eq!(horse.head_y_rot_deg, 183.0);
        horse.position.x += 0.001;
        horse.turn_body(false, 0);
        assert_eq!(
            (horse.body_y_rot_deg, horse.head_y_rot_deg),
            (-177.0, -177.0)
        );
        // A goat's head doesn't go as far from its body as a cow's.
        for (kind, head) in [(EntityKind::Goat, 15.0), (EntityKind::Cow, 60.0)] {
            let mut mob = mob(kind, 0.0);
            mob.head_y_rot_deg = 60.0;
            mob.position.z += 0.1;
            mob.turn_body(false, 0);
            assert_eq!(mob.head_y_rot_deg, head);
        }
    }

    /// One that stands still turns after its head once that has been still for
    /// half a second, unless it has a mob on its back.
    #[test]
    fn a_standing_mob_turns_after_its_head() {
        for (carries_mob, after) in [(false, 40.0), (true, 0.0)] {
            let mut cow = mob(EntityKind::Cow, 0.0);
            cow.head_y_rot_deg = 40.0;
            for _ in 0..11 {
                cow.turn_body(carries_mob, 0);
            }
            assert_eq!(cow.body_y_rot_deg, 0.0);
            for _ in 0..10 {
                cow.turn_body(carries_mob, 0);
            }
            assert_eq!(cow.body_y_rot_deg, after);
        }
    }

    /// A camel that sits keeps its body where it is and its head near it.
    #[test]
    fn a_sitting_camel_turns_only_its_head() {
        use crate::physics::ridden::MountData;
        let mut camel = mob(EntityKind::Camel, 90.0);
        camel.body_y_rot_deg = 0.0;
        camel.head_y_rot_deg = 80.0;
        (camel.mount).sync(EntityKind::Camel, MountData::PoseChanged(-1), false);
        camel.position.x += 1.0;
        camel.turn_body(false, 1000);
        assert_eq!((camel.body_y_rot_deg, camel.head_y_rot_deg), (0.0, 30.0));
    }
}
