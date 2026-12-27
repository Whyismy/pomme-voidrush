//! Geysers, from 26.2 on: potent sulfur under still water and over something
//! hot throws up whatever is in the column above it
//! (`PotentSulfurBlockEntity.LAUNCH_ENTITY_TICKER`).

use glam::DVec3;

use crate::physics::aabb::Aabb;
use crate::physics::block_shape::{CollisionContext, collision_shape};
use crate::physics::collision::CollisionWorld;
use crate::position::BlockPos;
use crate::world::block::FluidKind;

/// `PotentSulfurBlock.ALLOWED_WATER_BLOCKS_ABOVE`: how much water it gets
/// through.
const MOST_WATER: i32 = 4;
/// How much further it reaches for each water block it has over it.
const REACH_PER_WATER: i32 = 6;
/// `GEYSER_BASE_LAUNCH_SPEED` and `GEYSER_LAUNCH_FORCE`, floats widened.
const LAUNCH_SPEED: f64 = 0.3_f32 as f64;
const LAUNCH_FORCE: f64 = 0.2_f32 as f64;

/// One that erupts: what it reaches, and how fast it throws that up.
#[derive(Clone, Copy, Debug)]
pub struct Geyser {
    pub reach: Aabb,
    speed: f64,
}

impl Geyser {
    /// The geyser of the block at `pos`, if that has one and it erupts.
    pub fn at(world: CollisionWorld<'_>, pos: BlockPos) -> Option<Self> {
        let table = world.block_state_table;
        let data = |y| table.block_state_data(world.chunks.get_block_state(pos.x, y, pos.z));
        let sulfur = data(pos.y);
        let state = sulfur.properties().get("potent_sulfur_state");
        if sulfur.id() != "potent_sulfur" || !matches!(state, Some("erupting" | "continuous")) {
            return None;
        }
        let ctx = CollisionContext::position(f64::from(pos.y));
        // `isGeyserPassableBlock`.
        let open = |y| collision_shape(data(y), y, &ctx).is_some_and(<[_]>::is_empty);
        let still = |y| {
            let fluid = data(y).fluid();
            fluid.kind == FluidKind::Water && fluid.amount == 8 && !fluid.falling
        };
        // `findNoxiousGasSourceBlock`: the first block over the water.
        let first = pos.y + 1;
        let top = (first..=first + MOST_WATER)
            .find(|&y| !still(y) || !open(y))
            .filter(|&y| open(y))?;
        let depth = top - first;
        // `getUnobstructedBlockCount`.
        let most = REACH_PER_WATER * depth;
        let count = (0..most).find(|up| !open(first + up)).unwrap_or(most);
        let up = DVec3::Y * f64::from(count - 1);
        Some(Self {
            reach: Aabb::block(pos.x, first, pos.z).expand(up),
            speed: LAUNCH_SPEED + f64::from(depth) * 0.1,
        })
    }

    /// Throws up one in its reach that moves itself on this client, falling
    /// no longer.
    pub fn launch(&self, velocity: &mut DVec3, fall_distance: &mut f64) {
        // `Entity.checkFallDistanceAccumulation`.
        if velocity.y > -0.5 && *fall_distance > 1.0 {
            *fall_distance = 1.0;
        }
        if velocity.y < self.speed {
            velocity.y += LAUNCH_FORCE;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::block::BlockStateTable;
    use crate::world::chunk::ChunkStore;

    /// The geyser of a sulfur block at height 60 under these blocks.
    fn geyser(state: &str, above: &[(&str, &[(&str, &str)])]) -> Option<Geyser> {
        let (chunks, table) = (ChunkStore::with_origin_chunk(), BlockStateTable::native());
        let sulfur = table.find_state("potent_sulfur", &[("potent_sulfur_state", state)]);
        chunks.set_block_state(8, 60, 8, sulfur, table);
        for (y, (id, properties)) in (61..).zip(above) {
            chunks.set_block_state(8, y, 8, table.find_state(id, properties), table);
        }
        Geyser::at(CollisionWorld::new(&chunks, table), BlockPos::new(8, 60, 8))
    }

    const WATER: (&str, &[(&str, &str)]) = ("water", &[("level", "0")]);
    const STONE: (&str, &[(&str, &str)]) = ("stone", &[]);

    /// It reaches six blocks up for each block of water over it, as far as
    /// nothing is in its way, and is the faster the deeper it lies.
    #[test]
    fn deeper_geysers_throw_higher() {
        let top = |above: &[_]| geyser("erupting", above).map(|it| it.reach.max.y);
        assert_eq!(top(&[WATER]), Some(67.0));
        assert_eq!(top(&[WATER; 4]), Some(85.0));
        let seagrass = ("seagrass", &[][..]);
        assert_eq!(top(&[WATER, seagrass]), Some(73.0));
        let open_air = ("air", &[][..]);
        assert_eq!(top(&[WATER, open_air, open_air, STONE]), Some(64.0));
        // Too deep, or shut in.
        assert_eq!(top(&[WATER; 5]), None);
        assert_eq!(top(&[WATER, STONE]), None);
        assert!(geyser("dormant", &[WATER]).is_none());
        assert!(geyser("continuous", &[WATER]).is_some());
    }

    #[test]
    fn a_launch_goes_only_so_fast() {
        let geyser = geyser("erupting", &[WATER, WATER]).unwrap();
        let (mut speed, mut fallen) = (DVec3::new(0.1, -0.4, 0.0), 5.0);
        let mut speeds = Vec::new();
        for _ in 0..6 {
            geyser.launch(&mut speed, &mut fallen);
            speeds.push((speed.y * 10.0).round() / 10.0);
        }
        assert_eq!(speeds, [-0.2, 0.0, 0.2, 0.4, 0.6, 0.6]);
        assert_eq!((speed.x, fallen), (0.1, 1.0));
        // One that falls fast still falls as deep.
        let (mut speed, mut fallen) = (DVec3::Y * -0.9, 5.0);
        geyser.launch(&mut speed, &mut fallen);
        assert_eq!(fallen, 5.0);
    }
}
