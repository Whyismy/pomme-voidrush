use std::collections::HashMap;

use crate::position::BlockPos;

/// Open/close animation for containers whose lid swings (chest) or translates
/// (shulker box). One instance per BE position; the same shape is reused for
/// both kinds, with per-kind interpretation at render time.
#[derive(Default)]
pub struct ContainerAnim {
    /// 0.0 = closed, 1.0 = fully open. Cubic easing is applied at render time.
    openness: f32,
    prev_openness: f32,
    pub opening: bool,
}

impl ContainerAnim {
    /// Vanilla `ChestBlockEntity` advances openness by 0.1 per tick.
    const RATE: f32 = 0.1;

    pub fn tick(&mut self) {
        self.prev_openness = self.openness;
        let delta = if self.opening {
            Self::RATE
        } else {
            -Self::RATE
        };
        self.openness = (self.openness + delta).clamp(0.0, 1.0);
    }

    /// Openness interpolated between the previous and current tick, matching
    /// vanilla `ChestLidController.getOpenness(partialTicks)`.
    pub fn openness(&self, partial_tick: f32) -> f32 {
        self.prev_openness + (self.openness - self.prev_openness) * partial_tick
    }
}

/// A struck bell (vanilla `BellBlockEntity.shaking`): its ticks since the
/// strike and the struck side's `Direction` 3D data value.
#[derive(Clone, Copy)]
pub struct BellAnim {
    pub ticks: i32,
    pub direction: u8,
}

impl BellAnim {
    /// `BellBlockEntity.tick` stops the shake at 50 ticks.
    const DURATION: i32 = 50;

    /// `BellRenderer.extractRenderState`'s `ticks + partialTicks`.
    pub fn shake(&self, partial_tick: f32) -> (f32, u8) {
        (self.ticks as f32 + partial_tick, self.direction)
    }
}

#[derive(Default)]
pub struct BlockEntityAnimStore {
    containers: HashMap<BlockPos, ContainerAnim>,
    bells: HashMap<BlockPos, BellAnim>,
    /// Blocks pistons are moving, simulated client-side as in vanilla.
    pub pistons: crate::world::piston::MovingPistons,
}

impl BlockEntityAnimStore {
    pub fn tick(&mut self) {
        self.containers.retain(|_, anim| {
            anim.tick();
            // Drop fully-closed, non-opening entries to keep the map small;
            // keep the final closing tick so it still lerps to zero.
            anim.opening || anim.openness > 0.0 || anim.prev_openness > 0.0
        });
        self.bells.retain(|_, bell| {
            bell.ticks += 1;
            bell.ticks < BellAnim::DURATION
        });
    }

    /// Vanilla `BellBlockEntity.triggerEvent(1, direction)`: the bell starts
    /// its shake over.
    pub fn ring_bell(&mut self, pos: BlockPos, direction: u8) {
        self.bells.insert(
            pos,
            BellAnim {
                ticks: 0,
                direction,
            },
        );
    }

    pub fn bell(&self, pos: &BlockPos) -> Option<&BellAnim> {
        self.bells.get(pos)
    }

    /// Set the open-viewer count for a container. >0 starts opening, 0 starts
    /// closing.
    pub fn set_open_count(&mut self, pos: BlockPos, count: u8) {
        let entry = self.containers.entry(pos).or_default();
        entry.opening = count > 0;
    }

    /// The containers whose lid went on opening in the last tick, with how
    /// far it was and is open.
    pub fn opening(&self) -> impl Iterator<Item = (BlockPos, f32, f32)> + '_ {
        self.containers
            .iter()
            .filter(|(_, anim)| anim.opening && anim.openness > anim.prev_openness)
            .map(|(&pos, anim)| (pos, anim.prev_openness, anim.openness))
    }

    pub fn container(&self, pos: &BlockPos) -> Option<&ContainerAnim> {
        self.containers.get(pos)
    }

    pub fn drop_chunk(&mut self, chunk_x: i32, chunk_z: i32) {
        self.containers
            .retain(|p, _| p.x.div_euclid(16) != chunk_x || p.z.div_euclid(16) != chunk_z);
        self.bells
            .retain(|p, _| p.x.div_euclid(16) != chunk_x || p.z.div_euclid(16) != chunk_z);
        self.pistons.drop_chunk(chunk_x, chunk_z);
    }
}
