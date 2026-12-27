//! How big a living thing is, where it carries a rider and where it sits
//! itself: vanilla's `EntityDimensions`, as `LivingEntity.getDimensions` gives
//! them for its pose, age and size.

use azalea_registry::builtin::EntityKind;

use super::dimensions::{BabyDimensions, EntityDimensions, baby_scale};
use super::{
    LivingEntity, POSE_DIGGING, POSE_EMERGING, POSE_LONG_JUMPING, SnifferState,
    passenger_attachment_of, player_pose_height, vehicle_attachment,
};
use crate::physics::ridden::{CAMEL_SITTING_DROP, POSE_SITTING, is_camel};
use crate::physics::vehicle::PROTOCOL_26_2;

const POSE_SLEEPING: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stature {
    pub size: EntityDimensions,
    /// How far above its feet and before its middle its rider sits.
    pub carries: (f64, f64),
    /// How far above its feet it sits on what carries it.
    pub sits: f64,
    /// `EntityDimensions.fixed`: no scale changes it.
    fixed: bool,
}

impl Stature {
    /// `mob` in the pose it is in, at that `scale` attribute.
    pub fn of(mob: &LivingEntity, scale: f32) -> Self {
        if mob.pose == POSE_SLEEPING {
            // `LivingEntity.SLEEPING_DIMENSIONS`.
            return Self::fixed(0.2, 0.2);
        }
        let mut stature = Self::unscaled(mob).scaled(scale, scale);
        if is_cube(mob.entity_type) {
            // `AbstractCubeMob.getPassengerAttachmentPoint`: a little into it.
            let sinks = 0.015_625 * f64::from(mob.slime_size) * f64::from(scale * age_scale(mob));
            stature.carries.0 = f64::from(stature.size.height) - sinks;
        }
        stature
    }

    /// `getDefaultDimensions`.
    fn unscaled(mob: &LivingEntity) -> Self {
        let kind = mob.entity_type;
        let usual = Self::standing(kind, mob.is_baby);
        let age = age_scale(mob);
        let EntityDimensions { width, height } = EntityDimensions::of(kind);
        match kind {
            EntityKind::Player | EntityKind::Mannequin => Self::avatar(mob.pose, mob.is_crouching),
            // `ArmorStand.MARKER_DIMENSIONS`.
            EntityKind::ArmorStand if mob.is_armor_stand_marker() => Self::fixed(0.0, 0.0),
            kind if is_camel(kind) && mob.pose == POSE_SITTING => {
                if mob.is_baby && crate::version::session_protocol() >= PROTOCOL_26_2 {
                    // `Camel.BABY_SITTING_DIMENSIONS`.
                    Self::scalable(0.95, 0.425)
                } else {
                    Self::scalable(width, height - CAMEL_SITTING_DROP).scaled(age, age)
                }
            }
            // `Sniffer.DIGGING_DIMENSIONS`.
            EntityKind::Sniffer if mob.sniffer_state == SnifferState::Digging => {
                Self::scalable(width, height - 0.4).scaled(age, age)
            }
            EntityKind::Warden if matches!(mob.pose, POSE_EMERGING | POSE_DIGGING) => {
                Self::fixed(width, 1.0)
            }
            EntityKind::Goat if mob.pose == POSE_LONG_JUMPING => usual.scaled(0.7, 0.7),
            EntityKind::PolarBear => usual.scaled(1.0, mob.stand_height_scale()),
            // `AbstractCubeMob`, whose young are only small ones.
            kind if is_cube(kind) => {
                let size = f32::from(mob.slime_size);
                Self::standing(kind, false).scaled(size, size)
            }
            // `Salmon.getSalmonScale`: small, medium and large.
            EntityKind::Salmon => {
                let size = [0.5, 1.0, 1.5][mob.variant.min(2) as usize];
                usual.scaled(size, size)
            }
            // `Pufferfish.getScale`.
            EntityKind::Pufferfish => {
                let size = [0.5, 0.7, 1.0][usize::from(mob.puff_state.min(2))];
                usual.scaled(size, size)
            }
            // TODO: `Phantom` grows with its size, `Shulker` with its lid from
            // 26.2 on.
            _ => usual,
        }
    }

    /// A type in its usual pose, grown up or as a `baby`.
    pub fn standing(kind: EntityKind, baby: bool) -> Self {
        let EntityDimensions { width, height } = EntityDimensions::of(kind);
        let on_top = Self::scalable(width, height);
        let grown = Self {
            carries: passenger_attachment_of(kind).unwrap_or(on_top.carries),
            sits: vehicle_attachment(kind),
            ..on_top
        };
        match BabyDimensions::of(kind) {
            _ if !baby => grown,
            Some(own) => Self {
                size: own.size,
                carries: own.carries,
                sits: own.sits,
                fixed: false,
            },
            None => grown.scaled(baby_scale(kind), baby_scale(kind)),
        }
    }

    /// `Avatar.POSES`.
    fn avatar(pose: u32, crouching: bool) -> Self {
        let height = player_pose_height(pose, crouching);
        match pose {
            1 | 3 | 4 => Self::scalable(0.6, height),
            2 | 7 => Self::fixed(0.2, height),
            _ => Self {
                sits: vehicle_attachment(EntityKind::Player),
                ..Self::scalable(0.6, height)
            },
        }
    }

    /// `EntityDimensions.scalable`: with the attachments of whoever names
    /// none, on top of it and at its feet.
    fn scalable(width: f32, height: f32) -> Self {
        Self {
            size: EntityDimensions { width, height },
            carries: (f64::from(height), 0.0),
            sits: 0.0,
            fixed: false,
        }
    }

    fn fixed(width: f32, height: f32) -> Self {
        Self {
            fixed: true,
            ..Self::scalable(width, height)
        }
    }

    /// `EntityDimensions.scale`.
    fn scaled(self, across: f32, up: f32) -> Self {
        if self.fixed {
            return self;
        }
        let (height, ahead) = self.carries;
        Self {
            size: EntityDimensions {
                width: self.size.width * across,
                height: self.size.height * up,
            },
            carries: (height * f64::from(up), ahead * f64::from(across)),
            sits: self.sits * f64::from(up),
            fixed: false,
        }
    }
}

/// `LivingEntity.getAgeScale`.
fn age_scale(mob: &LivingEntity) -> f32 {
    if mob.is_baby {
        baby_scale(mob.entity_type)
    } else {
        1.0
    }
}

fn is_cube(kind: EntityKind) -> bool {
    matches!(
        kind,
        EntityKind::Slime | EntityKind::MagmaCube | EntityKind::SulfurCube
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::components::{LookDirection, Position};

    fn mob(kind: EntityKind) -> LivingEntity {
        let look = LookDirection::default();
        LivingEntity::new(kind, Position::default(), look, uuid::Uuid::nil())
    }

    fn size(mob: &LivingEntity, scale: f32) -> (f32, f32) {
        let size = Stature::of(mob, scale).size;
        (size.width, size.height)
    }

    /// A small stand is half as big as one, not a quarter, and a marker has
    /// no size at all.
    #[test]
    fn armor_stands_come_in_three_sizes() {
        let mut stand = mob(EntityKind::ArmorStand);
        assert_eq!(size(&stand, 1.0), (0.5, 1.975));
        (stand.armor_stand_flags, stand.is_baby) = (0x01, true);
        assert_eq!(size(&stand, 1.0), (0.25, 0.9875));
        assert_eq!(size(&stand, 2.0), (0.5, 1.975));
        stand.armor_stand_flags = 0x11;
        assert_eq!(size(&stand, 2.0), (0.0, 0.0));
    }

    /// Asleep everybody is as small, whatever their size.
    #[test]
    fn sleepers_and_players_have_a_size_for_the_pose() {
        for kind in [EntityKind::Player, EntityKind::Villager] {
            let mut sleeper = mob(kind);
            sleeper.pose = POSE_SLEEPING;
            assert_eq!(size(&sleeper, 3.0), (0.2, 0.2));
        }
        let mut player = mob(EntityKind::Player);
        assert_eq!(size(&player, 0.5), (0.3, 0.9));
        assert_eq!(Stature::of(&player, 0.5).sits, 0.3);
        // Gliding they have no seat of their own.
        player.pose = 1;
        assert_eq!(size(&player, 1.0), (0.6, 0.6));
        assert_eq!(Stature::of(&player, 1.0).sits, 0.0);
    }

    /// A cube is as big as its size, young or not, and its rider sits a
    /// little into it.
    #[test]
    fn cubes_carry_their_rider_a_little_lower() {
        let mut slime = mob(EntityKind::Slime);
        slime.slime_size = 2;
        assert_eq!(size(&slime, 1.0), (1.04, 1.04));
        let carries = |slime, scale| Stature::of(slime, scale).carries;
        assert_eq!(carries(&slime, 1.0), (f64::from(1.04_f32) - 0.03125, 0.0));
        assert_eq!(carries(&slime, 2.0), (f64::from(2.08_f32) - 0.0625, 0.0));
        slime.is_baby = true;
        assert_eq!(size(&slime, 1.0), (1.04, 1.04));
    }

    #[test]
    fn some_shrink_and_some_grow() {
        let mut camel = mob(EntityKind::Camel);
        camel.pose = POSE_SITTING;
        assert_eq!(size(&camel, 1.0), (1.7, 2.375 - 1.43));
        let mut salmon = mob(EntityKind::Salmon);
        salmon.variant = 0;
        assert_eq!(size(&salmon, 1.0), (0.35, 0.2));
        let mut warden = mob(EntityKind::Warden);
        warden.pose = POSE_DIGGING;
        assert_eq!(size(&warden, 2.0), (0.9, 1.0));
        let mut goat = mob(EntityKind::Goat);
        goat.pose = POSE_LONG_JUMPING;
        assert_eq!(size(&goat, 1.0), (0.9 * 0.7, 1.3 * 0.7));
    }
}
