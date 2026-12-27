//! Entity hitbox sizes: vanilla `EntityType.Builder.sized` for every type
//! registered in `EntityTypes.java`.

use azalea_registry::builtin::EntityKind;
use glam::DVec3;

use crate::physics::aabb::Aabb;
use crate::physics::vehicle::{PROTOCOL_26_1, PROTOCOL_26_2};

/// Vanilla `EntityDimensions`' width and height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityDimensions {
    pub width: f32,
    pub height: f32,
}

impl EntityDimensions {
    /// The type's standing size; types not in the table take
    /// `EntityType.Builder`'s default.
    pub fn of(kind: EntityKind) -> Self {
        Self::at(kind, crate::version::session_protocol())
    }

    fn at(kind: EntityKind, protocol: i32) -> Self {
        let (width, height) = match kind {
            // 26.1 brought bigger rabbits, 26.2 smaller bees.
            EntityKind::Rabbit if protocol < PROTOCOL_26_1 => (0.4, 0.5),
            EntityKind::Bee if protocol < PROTOCOL_26_2 => (0.7, 0.6),
            _ => SIZES
                .binary_search_by(|(id, ..)| id.cmp(&kind.to_str()))
                .map_or((0.6, 1.8), |i| (SIZES[i].1, SIZES[i].2)),
        };
        Self { width, height }
    }

    /// The type's standing eye height: its builder's `eyeHeight`, else
    /// `EntityType.Builder`'s default of 0.85 of its height.
    pub fn eye_height(kind: EntityKind) -> f32 {
        if kind == EntityKind::Rabbit && crate::version::session_protocol() < PROTOCOL_26_1 {
            return Self::of(kind).height * DEFAULT_EYE_HEIGHT_RATIO;
        }
        EYE_HEIGHTS
            .binary_search_by(|(id, _)| id.cmp(&kind.to_str()))
            .map_or_else(
                |_| Self::of(kind).height * DEFAULT_EYE_HEIGHT_RATIO,
                |i| EYE_HEIGHTS[i].1,
            )
    }

    /// Vanilla `EntityDimensions.makeBoundingBox`: centred on `pos` in x and
    /// z, rising `height` from it.
    pub fn make_bounding_box(&self, pos: DVec3) -> Aabb {
        let radius = f64::from(self.width) / 2.0;
        Aabb::new(
            DVec3::new(pos.x - radius, pos.y, pos.z - radius),
            DVec3::new(
                pos.x + radius,
                pos.y + f64::from(self.height),
                pos.z + radius,
            ),
        )
    }
}

/// How high the eyes of a type are in its usual pose, grown up or as a `baby`:
/// what puts a sleeper on its bed and a spectator's camera into a mob.
pub fn standing_eye_height(kind: EntityKind, baby: bool) -> f32 {
    let grown = EntityDimensions::eye_height(kind);
    match BabyDimensions::of(kind) {
        _ if !baby => grown,
        Some(own) => own.eye_height,
        None => grown * baby_scale(kind),
    }
}

/// `(registry id, width, height)`, sorted by id.
#[rustfmt::skip]
const SIZES: &[(&str, f32, f32)] = &[
    ("minecraft:acacia_boat", 1.375, 0.5625),
    ("minecraft:acacia_chest_boat", 1.375, 0.5625),
    ("minecraft:allay", 0.35, 0.6),
    ("minecraft:area_effect_cloud", 6.0, 0.5),
    ("minecraft:armadillo", 0.7, 0.65),
    ("minecraft:armor_stand", 0.5, 1.975),
    ("minecraft:arrow", 0.5, 0.5),
    ("minecraft:axolotl", 0.75, 0.42),
    ("minecraft:bamboo_chest_raft", 1.375, 0.5625),
    ("minecraft:bamboo_raft", 1.375, 0.5625),
    ("minecraft:bat", 0.5, 0.9),
    ("minecraft:bee", 0.55, 0.5),
    ("minecraft:birch_boat", 1.375, 0.5625),
    ("minecraft:birch_chest_boat", 1.375, 0.5625),
    ("minecraft:blaze", 0.6, 1.8),
    ("minecraft:block_display", 0.0, 0.0),
    ("minecraft:bogged", 0.6, 1.99),
    ("minecraft:breeze", 0.6, 1.77),
    ("minecraft:breeze_wind_charge", 0.3125, 0.3125),
    ("minecraft:camel", 1.7, 2.375),
    ("minecraft:camel_husk", 1.7, 2.375),
    ("minecraft:cat", 0.6, 0.7),
    ("minecraft:cave_spider", 0.7, 0.5),
    ("minecraft:cherry_boat", 1.375, 0.5625),
    ("minecraft:cherry_chest_boat", 1.375, 0.5625),
    ("minecraft:chest_minecart", 0.98, 0.7),
    ("minecraft:chicken", 0.4, 0.7),
    ("minecraft:cod", 0.5, 0.3),
    ("minecraft:command_block_minecart", 0.98, 0.7),
    ("minecraft:copper_golem", 0.49, 0.98),
    ("minecraft:cow", 0.9, 1.4),
    ("minecraft:creaking", 0.9, 2.7),
    ("minecraft:creeper", 0.6, 1.7),
    ("minecraft:cushion", 1.0, 0.25),
    ("minecraft:dark_oak_boat", 1.375, 0.5625),
    ("minecraft:dark_oak_chest_boat", 1.375, 0.5625),
    ("minecraft:dolphin", 0.9, 0.6),
    ("minecraft:donkey", 1.3964844, 1.5),
    ("minecraft:dragon_fireball", 1.0, 1.0),
    ("minecraft:drowned", 0.6, 1.95),
    ("minecraft:egg", 0.25, 0.25),
    ("minecraft:elder_guardian", 1.9975, 1.9975),
    ("minecraft:end_crystal", 2.0, 2.0),
    ("minecraft:ender_dragon", 16.0, 8.0),
    ("minecraft:ender_pearl", 0.25, 0.25),
    ("minecraft:enderman", 0.6, 2.9),
    ("minecraft:endermite", 0.4, 0.3),
    ("minecraft:evoker", 0.6, 1.95),
    ("minecraft:evoker_fangs", 0.5, 0.8),
    ("minecraft:experience_bottle", 0.25, 0.25),
    ("minecraft:experience_orb", 0.5, 0.5),
    ("minecraft:eye_of_ender", 0.25, 0.25),
    ("minecraft:falling_block", 0.98, 0.98),
    ("minecraft:fireball", 1.0, 1.0),
    ("minecraft:firework_rocket", 0.25, 0.25),
    ("minecraft:fishing_bobber", 0.25, 0.25),
    ("minecraft:fox", 0.6, 0.7),
    ("minecraft:frog", 0.5, 0.5),
    ("minecraft:furnace_minecart", 0.98, 0.7),
    ("minecraft:ghast", 4.0, 4.0),
    ("minecraft:giant", 3.6, 12.0),
    ("minecraft:glow_item_frame", 0.5, 0.5),
    ("minecraft:glow_squid", 0.8, 0.8),
    ("minecraft:goat", 0.9, 1.3),
    ("minecraft:guardian", 0.85, 0.85),
    ("minecraft:happy_ghast", 4.0, 4.0),
    ("minecraft:hoglin", 1.3964844, 1.4),
    ("minecraft:hopper_minecart", 0.98, 0.7),
    ("minecraft:horse", 1.3964844, 1.6),
    ("minecraft:husk", 0.6, 1.95),
    ("minecraft:illusioner", 0.6, 1.95),
    ("minecraft:interaction", 0.0, 0.0),
    ("minecraft:iron_golem", 1.4, 2.7),
    ("minecraft:item", 0.25, 0.25),
    ("minecraft:item_display", 0.0, 0.0),
    ("minecraft:item_frame", 0.5, 0.5),
    ("minecraft:jungle_boat", 1.375, 0.5625),
    ("minecraft:jungle_chest_boat", 1.375, 0.5625),
    ("minecraft:leash_knot", 0.375, 0.5),
    ("minecraft:lightning_bolt", 0.0, 0.0),
    ("minecraft:lingering_potion", 0.25, 0.25),
    ("minecraft:llama", 0.9, 1.87),
    ("minecraft:llama_spit", 0.25, 0.25),
    ("minecraft:magma_cube", 0.52, 0.52),
    ("minecraft:mangrove_boat", 1.375, 0.5625),
    ("minecraft:mangrove_chest_boat", 1.375, 0.5625),
    ("minecraft:mannequin", 0.6, 1.8),
    ("minecraft:marker", 0.0, 0.0),
    ("minecraft:minecart", 0.98, 0.7),
    ("minecraft:mooshroom", 0.9, 1.4),
    ("minecraft:mule", 1.3964844, 1.6),
    ("minecraft:nautilus", 0.875, 0.95),
    ("minecraft:oak_boat", 1.375, 0.5625),
    ("minecraft:oak_chest_boat", 1.375, 0.5625),
    ("minecraft:ocelot", 0.6, 0.7),
    ("minecraft:ominous_item_spawner", 0.25, 0.25),
    ("minecraft:painting", 0.5, 0.5),
    ("minecraft:pale_oak_boat", 1.375, 0.5625),
    ("minecraft:pale_oak_chest_boat", 1.375, 0.5625),
    ("minecraft:panda", 1.3, 1.25),
    ("minecraft:parched", 0.6, 1.99),
    ("minecraft:parrot", 0.5, 0.9),
    ("minecraft:phantom", 0.9, 0.5),
    ("minecraft:pig", 0.9, 0.9),
    ("minecraft:piglin", 0.6, 1.95),
    ("minecraft:piglin_brute", 0.6, 1.95),
    ("minecraft:pillager", 0.6, 1.95),
    ("minecraft:player", 0.6, 1.8),
    ("minecraft:polar_bear", 1.4, 1.4),
    ("minecraft:poplar_boat", 1.375, 0.5625),
    ("minecraft:poplar_chest_boat", 1.375, 0.5625),
    ("minecraft:pufferfish", 0.7, 0.7),
    ("minecraft:rabbit", 0.49, 0.6),
    ("minecraft:ravager", 1.95, 2.2),
    ("minecraft:salmon", 0.7, 0.4),
    ("minecraft:sheep", 0.9, 1.3),
    ("minecraft:shulker", 1.0, 1.0),
    ("minecraft:shulker_bullet", 0.3125, 0.3125),
    ("minecraft:silverfish", 0.4, 0.3),
    ("minecraft:skeleton", 0.6, 1.99),
    ("minecraft:skeleton_horse", 1.3964844, 1.6),
    ("minecraft:slime", 0.52, 0.52),
    ("minecraft:small_fireball", 0.3125, 0.3125),
    ("minecraft:sniffer", 1.9, 1.75),
    ("minecraft:snow_golem", 0.7, 1.9),
    ("minecraft:snowball", 0.25, 0.25),
    ("minecraft:spawner_minecart", 0.98, 0.7),
    ("minecraft:spectral_arrow", 0.5, 0.5),
    ("minecraft:spider", 1.4, 0.9),
    ("minecraft:splash_potion", 0.25, 0.25),
    ("minecraft:spruce_boat", 1.375, 0.5625),
    ("minecraft:spruce_chest_boat", 1.375, 0.5625),
    ("minecraft:squid", 0.8, 0.8),
    ("minecraft:stray", 0.6, 1.99),
    ("minecraft:strider", 0.9, 1.7),
    ("minecraft:sulfur_cube", 0.49, 0.49),
    ("minecraft:tadpole", 0.4, 0.3),
    ("minecraft:text_display", 0.0, 0.0),
    ("minecraft:tnt", 0.98, 0.98),
    ("minecraft:tnt_minecart", 0.98, 0.7),
    ("minecraft:trader_llama", 0.9, 1.87),
    ("minecraft:trident", 0.5, 0.5),
    ("minecraft:tropical_fish", 0.5, 0.4),
    ("minecraft:turtle", 1.2, 0.4),
    ("minecraft:vex", 0.4, 0.8),
    ("minecraft:villager", 0.6, 1.95),
    ("minecraft:vindicator", 0.6, 1.95),
    ("minecraft:wandering_trader", 0.6, 1.95),
    ("minecraft:warden", 0.9, 2.9),
    ("minecraft:wind_charge", 0.3125, 0.3125),
    ("minecraft:witch", 0.6, 1.95),
    ("minecraft:wither", 0.9, 3.5),
    ("minecraft:wither_skeleton", 0.7, 2.4),
    ("minecraft:wither_skull", 0.3125, 0.3125),
    ("minecraft:wolf", 0.6, 0.85),
    ("minecraft:zoglin", 1.3964844, 1.4),
    ("minecraft:zombie", 0.6, 1.95),
    ("minecraft:zombie_horse", 1.3964844, 1.6),
    ("minecraft:zombie_nautilus", 0.875, 0.95),
    ("minecraft:zombie_villager", 0.6, 1.95),
    ("minecraft:zombified_piglin", 0.6, 1.95),
];

/// `EntityType.Builder`'s eye height, as a fraction of the height, when it
/// sets none.
pub const DEFAULT_EYE_HEIGHT_RATIO: f32 = 0.85;

/// `(registry id, eye height)` for every type whose builder sets `eyeHeight`,
/// sorted by id.
#[rustfmt::skip]
const EYE_HEIGHTS: &[(&str, f32)] = &[
    ("minecraft:acacia_boat", 0.5625),
    ("minecraft:acacia_chest_boat", 0.5625),
    ("minecraft:allay", 0.36),
    ("minecraft:armadillo", 0.26),
    ("minecraft:armor_stand", 1.7775),
    ("minecraft:arrow", 0.13),
    ("minecraft:axolotl", 0.2751),
    ("minecraft:bamboo_chest_raft", 0.5625),
    ("minecraft:bamboo_raft", 0.5625),
    ("minecraft:bat", 0.45),
    ("minecraft:bee", 0.3),
    ("minecraft:birch_boat", 0.5625),
    ("minecraft:birch_chest_boat", 0.5625),
    ("minecraft:bogged", 1.74),
    ("minecraft:breeze", 1.3452),
    ("minecraft:breeze_wind_charge", 0.0),
    ("minecraft:camel", 2.275),
    ("minecraft:camel_husk", 2.275),
    ("minecraft:cat", 0.35),
    ("minecraft:cave_spider", 0.45),
    ("minecraft:cherry_boat", 0.5625),
    ("minecraft:cherry_chest_boat", 0.5625),
    ("minecraft:chicken", 0.644),
    ("minecraft:cod", 0.195),
    ("minecraft:copper_golem", 0.8125),
    ("minecraft:cow", 1.3),
    ("minecraft:creaking", 2.3),
    ("minecraft:dark_oak_boat", 0.5625),
    ("minecraft:dark_oak_chest_boat", 0.5625),
    ("minecraft:dolphin", 0.3),
    ("minecraft:donkey", 1.425),
    ("minecraft:drowned", 1.74),
    ("minecraft:elder_guardian", 0.99875),
    ("minecraft:enderman", 2.55),
    ("minecraft:endermite", 0.13),
    ("minecraft:fox", 0.4),
    ("minecraft:ghast", 2.6),
    ("minecraft:giant", 10.44),
    ("minecraft:glow_item_frame", 0.0),
    ("minecraft:glow_squid", 0.4),
    ("minecraft:guardian", 0.425),
    ("minecraft:happy_ghast", 2.6),
    ("minecraft:horse", 1.52),
    ("minecraft:husk", 1.74),
    ("minecraft:item", 0.2125),
    ("minecraft:item_frame", 0.0),
    ("minecraft:jungle_boat", 0.5625),
    ("minecraft:jungle_chest_boat", 0.5625),
    ("minecraft:leash_knot", 0.0625),
    ("minecraft:llama", 1.7765),
    ("minecraft:magma_cube", 0.325),
    ("minecraft:mangrove_boat", 0.5625),
    ("minecraft:mangrove_chest_boat", 0.5625),
    ("minecraft:mannequin", 1.62),
    ("minecraft:mooshroom", 1.3),
    ("minecraft:mule", 1.52),
    ("minecraft:nautilus", 0.2751),
    ("minecraft:oak_boat", 0.5625),
    ("minecraft:oak_chest_boat", 0.5625),
    ("minecraft:pale_oak_boat", 0.5625),
    ("minecraft:pale_oak_chest_boat", 0.5625),
    ("minecraft:parched", 1.74),
    ("minecraft:parrot", 0.54),
    ("minecraft:phantom", 0.175),
    ("minecraft:piglin", 1.79),
    ("minecraft:piglin_brute", 1.79),
    ("minecraft:player", 1.62),
    ("minecraft:poplar_boat", 0.5625),
    ("minecraft:poplar_chest_boat", 0.5625),
    ("minecraft:pufferfish", 0.455),
    ("minecraft:rabbit", 0.59),
    ("minecraft:salmon", 0.26),
    ("minecraft:sheep", 1.235),
    ("minecraft:shulker", 0.5),
    ("minecraft:silverfish", 0.13),
    ("minecraft:skeleton", 1.74),
    ("minecraft:skeleton_horse", 1.52),
    ("minecraft:slime", 0.325),
    ("minecraft:sniffer", 1.05),
    ("minecraft:snow_golem", 1.7),
    ("minecraft:spectral_arrow", 0.13),
    ("minecraft:spider", 0.65),
    ("minecraft:spruce_boat", 0.5625),
    ("minecraft:spruce_chest_boat", 0.5625),
    ("minecraft:squid", 0.4),
    ("minecraft:stray", 1.74),
    ("minecraft:sulfur_cube", 0.175),
    ("minecraft:tadpole", 0.19500001),
    ("minecraft:tnt", 0.15),
    ("minecraft:trader_llama", 1.7765),
    ("minecraft:trident", 0.13),
    ("minecraft:tropical_fish", 0.26),
    ("minecraft:vex", 0.51875),
    ("minecraft:villager", 1.62),
    ("minecraft:wandering_trader", 1.62),
    ("minecraft:wind_charge", 0.0),
    ("minecraft:witch", 1.62),
    ("minecraft:wither_skeleton", 2.1),
    ("minecraft:wolf", 0.68),
    ("minecraft:zombie", 1.74),
    ("minecraft:zombie_horse", 1.52),
    ("minecraft:zombie_nautilus", 0.2751),
    ("minecraft:zombie_villager", 1.74),
    ("minecraft:zombified_piglin", 1.79),
];

/// `LivingEntity.getAgeScale` of a baby: how big it is next to its parents,
/// unless its class gives it measures of its own.
pub fn baby_scale(kind: EntityKind) -> f32 {
    baby_scale_at(kind, crate::version::session_protocol())
}

fn baby_scale_at(kind: EntityKind, protocol: i32) -> f32 {
    match kind {
        EntityKind::Armadillo => 0.6,
        EntityKind::Camel | EntityKind::CamelHusk if protocol < PROTOCOL_26_1 => 0.45,
        EntityKind::Camel | EntityKind::CamelHusk => 0.6,
        EntityKind::Dolphin => 0.65,
        EntityKind::Goat if protocol >= PROTOCOL_26_1 => 0.55,
        EntityKind::HappyGhast => 0.2375,
        EntityKind::Turtle => 0.3,
        _ => 0.5,
    }
}

/// A baby's own measures, its class's `BABY_DIMENSIONS`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BabyDimensions {
    pub size: EntityDimensions,
    pub eye_height: f32,
    /// How far above its feet and before its middle its rider sits.
    pub carries: (f64, f64),
    /// How far above its feet it sits on what carries it.
    pub sits: f64,
}

impl BabyDimensions {
    /// None for a baby that is the grown one at its [`baby_scale`].
    pub fn of(kind: EntityKind) -> Option<Self> {
        Self::at(kind, crate::version::session_protocol())
    }

    fn at(kind: EntityKind, protocol: i32) -> Option<Self> {
        let id = kind.to_str();
        let first = BABIES.partition_point(|row| row.0 < id);
        let &(.., (width, height, eye_height), carries, sits) = BABIES[first..]
            .iter()
            .take_while(|row| row.0 == id && row.1 <= protocol)
            .last()?;
        Some(Self {
            size: EntityDimensions { width, height },
            eye_height,
            carries,
            sits,
        })
    }
}

/// `(registry id, the first protocol, (width, height, eye height), (how high
/// and how far ahead it carries), how high it sits)`, sorted by id and
/// protocol. 26.1 and 26.2 gave the babies models of their own.
// TODO: before 1.21.11 only the sizes that it still had are known to be right.
#[rustfmt::skip]
#[allow(clippy::type_complexity)]
const BABIES: &[(&str, i32, (f32, f32, f32), (f64, f64), f64)] = &[
    ("minecraft:armadillo", 776, (0.42000002, 0.39000002, 0.21875), (0.3900000011920923, 0.0), 0.0),
    ("minecraft:axolotl", 775, (0.5, 0.25, 0.2), (0.25, 0.0), 0.0),
    ("minecraft:axolotl", 776, (0.375, 0.21, 0.09375), (0.1875, 0.0), 0.0),
    ("minecraft:camel", 776, (0.95, 1.4, 1.38), (1.399999976158142, 0.0), 0.0),
    ("minecraft:camel_husk", 776, (0.95, 1.4, 1.38), (1.399999976158142, 0.0), 0.0),
    ("minecraft:cat", 776, (0.3, 0.35, 0.34375), (0.3125, 0.0), 0.0),
    ("minecraft:chicken", 0, (0.2, 0.35, 0.2975), (0.35, -0.05), 0.0),
    ("minecraft:chicken", 775, (0.3, 0.4, 0.28), (0.4000000059604645, 0.0), 0.0),
    ("minecraft:chicken", 776, (0.3, 0.4, 0.28125), (0.375, 0.0), 0.0),
    ("minecraft:cow", 0, (0.45, 0.7, 0.665), (0.684374988079071, 0.0), 0.0),
    ("minecraft:cow", 776, (0.45, 0.7, 0.69), (0.75, 0.0), 0.0),
    ("minecraft:dolphin", 776, (0.585, 0.39000002, 0.09375), (0.3125, 0.0), 0.0),
    ("minecraft:donkey", 0, (0.6982422, 0.75, 0.7125), (0.671875, 0.0), 0.0),
    ("minecraft:donkey", 775, (0.6982422, 0.75, 0.7125), (0.765625, -0.15625), 0.0),
    ("minecraft:drowned", 0, (0.3, 0.975, 0.93), (1.006250023841858, 0.0), 0.3499999940395355),
    ("minecraft:drowned", 775, (0.49, 0.99, 0.775), (0.9900000095367432, 0.0), 0.1875),
    ("minecraft:drowned", 776, (0.49, 0.98, 0.775), (0.9800000190734863, 0.0), 0.1875),
    ("minecraft:fox", 0, (0.3, 0.35, 0.2975), (0.31875, -0.125), 0.0),
    ("minecraft:fox", 775, (0.36, 0.42000002, 0.2975), (0.3825000151991844, -0.15000000596046448), 0.0),
    ("minecraft:fox", 776, (0.36, 0.42000002, 0.34375), (0.375, 0.0), 0.0),
    ("minecraft:glow_squid", 775, (0.5, 0.63, 0.37), (0.6299999952316284, 0.0), 0.0),
    ("minecraft:glow_squid", 776, (0.5, 0.5, 0.37), (0.5, 0.0), 0.0),
    ("minecraft:goat", 776, (0.45, 0.65, 0.59375), (0.53125, 0.0), 0.0),
    ("minecraft:happy_ghast", 776, (0.95, 0.95, 0.46875), (0.949999988079071, 0.0), -0.11874999850988388),
    ("minecraft:hoglin", 776, (0.75, 0.85, 0.625), (0.875, 0.0), 0.0),
    ("minecraft:horse", 0, (0.6982422, 0.8, 0.76), (0.862500011920929, 0.0), 0.0),
    ("minecraft:horse", 775, (0.97753906, 1.12, 1.064), (1.03249999910593, 0.0), 0.0),
    ("minecraft:husk", 0, (0.3, 0.975, 0.93), (1.006250023841858, 0.0), 0.3499999940395355),
    ("minecraft:husk", 775, (0.49, 0.99, 0.825), (0.9900000095367432, 0.0), 0.1875),
    ("minecraft:husk", 776, (0.49, 0.98, 0.825), (0.9800000190734863, 0.0), 0.1875),
    ("minecraft:llama", 0, (0.45, 0.935, 0.88825), (0.5287500023841858, -0.15000000596046448), 0.0),
    ("minecraft:llama", 775, (0.45, 0.935, 0.88825), (0.8100000023841858, -0.15000000596046448), 0.0),
    ("minecraft:mooshroom", 0, (0.45, 0.7, 0.665), (0.684374988079071, 0.0), 0.0),
    ("minecraft:mooshroom", 776, (0.45, 0.7, 0.69), (0.75, 0.0), 0.0),
    ("minecraft:mule", 0, (0.6982422, 0.8, 0.76), (0.721875011920929, 0.0), 0.0),
    ("minecraft:mule", 775, (0.6982422, 0.8, 0.76), (0.815625011920929, -0.15625), 0.0),
    ("minecraft:nautilus", 776, (0.4375, 0.475, 0.13755), (0.5, 0.0), 0.0),
    ("minecraft:ocelot", 776, (0.3, 0.35, 0.34375), (0.3125, 0.0), 0.0),
    ("minecraft:panda", 0, (0.65, 0.625, 0.53125), (0.40625, 0.0), 0.0),
    ("minecraft:panda", 776, (0.65, 0.625, 0.28125), (0.5625, 0.0), 0.0),
    ("minecraft:pig", 776, (0.45, 0.45, 0.40625), (0.5, 0.0), 0.0),
    ("minecraft:piglin", 0, (0.3, 0.975, 0.97), (1.006250023841858, 0.0), 0.3499999940395355),
    ("minecraft:piglin", 775, (0.49, 0.99, 0.78), (0.9900000095367432, 0.0), 0.1875),
    ("minecraft:piglin", 776, (0.49, 0.98, 0.78), (0.9800000190734863, 0.0), 0.1875),
    ("minecraft:polar_bear", 776, (0.7, 0.7, 0.34375), (0.625, 0.0), 0.0),
    ("minecraft:rabbit", 775, (0.24, 0.4, 0.39), (0.4000000059604645, 0.0), 0.0),
    ("minecraft:sheep", 776, (0.45, 0.65, 0.65625), (0.5625, 0.0), 0.0),
    ("minecraft:skeleton_horse", 0, (0.6982422, 0.8, 0.76), (0.784375011920929, 0.0), 0.0),
    ("minecraft:skeleton_horse", 775, (0.97753906, 1.12, 1.064), (0.9450000005960462, 0.0), 0.0),
    ("minecraft:squid", 775, (0.5, 0.63, 0.37), (0.6299999952316284, 0.0), 0.0),
    ("minecraft:squid", 776, (0.5, 0.5, 0.37), (0.5, 0.0), 0.0),
    ("minecraft:strider", 776, (0.45, 0.85, 0.4375), (0.65625, 0.0), 0.0),
    ("minecraft:trader_llama", 0, (0.45, 0.935, 0.88825), (0.5287500023841858, -0.15000000596046448), 0.0),
    ("minecraft:trader_llama", 775, (0.45, 0.935, 0.88825), (0.8100000023841858, -0.15000000596046448), 0.0),
    ("minecraft:turtle", 0, (0.36, 0.120000005, 0.102000006), (0.120000006556511, -0.07500000298023224), 0.0),
    ("minecraft:villager", 775, (0.49, 0.99, 0.63), (0.9900000095367432, 0.0), 0.0),
    ("minecraft:villager", 776, (0.49, 0.98, 0.63), (0.9800000190734863, 0.0), 0.0),
    ("minecraft:wolf", 776, (0.3, 0.425, 0.34375), (0.4375, 0.0), 0.0),
    ("minecraft:zoglin", 776, (0.75, 0.85, 0.625), (0.875, 0.0), 0.0),
    ("minecraft:zombie", 0, (0.3, 0.975, 0.93), (1.006250023841858, 0.0), 0.3499999940395355),
    ("minecraft:zombie", 775, (0.49, 0.99, 0.775), (0.9900000095367432, 0.0), 0.1875),
    ("minecraft:zombie", 776, (0.49, 0.98, 0.775), (0.9800000190734863, 0.0), 0.1875),
    ("minecraft:zombie_horse", 0, (0.6982422, 0.8, 0.76), (0.784375011920929, 0.0), 0.0),
    ("minecraft:zombie_horse", 775, (0.97753906, 1.12, 1.064), (0.9450000005960462, 0.0), 0.0),
    ("minecraft:zombie_villager", 0, (0.3, 0.975, 0.93), (1.006250023841858, 0.0), 0.3499999940395355),
    ("minecraft:zombie_villager", 775, (0.49, 0.99, 0.67), (0.9900000095367432, 0.0), 0.125),
    ("minecraft:zombie_villager", 776, (0.49, 0.98, 0.67), (0.9800000190734863, 0.0), 0.125),
    ("minecraft:zombified_piglin", 0, (0.3, 0.975, 0.97), (1.0, 0.0), 0.3499999940395355),
    ("minecraft:zombified_piglin", 775, (0.49, 0.99, 0.78), (0.9900000095367432, 0.0), 0.1875),
    ("minecraft:zombified_piglin", 776, (0.49, 0.98, 0.78), (0.9800000190734863, 0.0), 0.1875),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_sorted_for_lookup() {
        assert!(SIZES.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(EYE_HEIGHTS.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(
            BABIES
                .windows(2)
                .all(|w| (w[0].0, w[0].1) < (w[1].0, w[1].1))
        );
    }

    #[test]
    fn eye_heights_take_the_override_or_the_default() {
        assert_eq!(EntityDimensions::eye_height(EntityKind::Spider), 0.65);
        assert_eq!(EntityDimensions::eye_height(EntityKind::Enderman), 2.55);
        assert_eq!(
            EntityDimensions::eye_height(EntityKind::Creeper),
            1.7 * 0.85
        );
    }

    #[test]
    fn looks_up_vanilla_sizes() {
        assert_eq!(
            EntityDimensions::of(EntityKind::Zombie),
            EntityDimensions {
                width: 0.6,
                height: 1.95
            }
        );
        assert_eq!(
            EntityDimensions::of(EntityKind::AcaciaBoat),
            EntityDimensions {
                width: 1.375,
                height: 0.5625
            }
        );
    }

    /// The size a mob has depends on the version, and most of all a baby's.
    #[test]
    fn every_version_has_its_own_sizes() {
        let size = |kind, protocol| {
            let size = EntityDimensions::at(kind, protocol);
            (size.width, size.height)
        };
        assert_eq!(size(EntityKind::Rabbit, 774), (0.4, 0.5));
        assert_eq!(size(EntityKind::Rabbit, 775), (0.49, 0.6));
        assert_eq!(size(EntityKind::Bee, 775), (0.7, 0.6));
        assert_eq!(size(EntityKind::Bee, 776), (0.55, 0.5));

        let baby = |kind, protocol| BabyDimensions::at(kind, protocol);
        let zombie = |protocol| baby(EntityKind::Zombie, protocol).unwrap();
        assert_eq!(zombie(774).size.width, 0.3);
        assert_eq!(
            (zombie(774).sits, zombie(777).sits),
            (0.7_f32 as f64 * 0.5, 0.1875)
        );
        assert_eq!(zombie(775).size.height, 0.99);
        assert_eq!(zombie(777).size.height, 0.98);
        // The grown pig at half its size until it got its own.
        assert_eq!(baby(EntityKind::Pig, 775), None);
        assert_eq!(baby(EntityKind::Pig, 777).unwrap().carries, (0.5, 0.0));
        let camel = |protocol| {
            (
                baby_scale_at(EntityKind::Camel, protocol),
                baby(EntityKind::Camel, protocol).is_some(),
            )
        };
        assert_eq!(
            [camel(774), camel(775), camel(776)],
            [(0.45, false), (0.6, false), (0.6, true)]
        );
    }
}
