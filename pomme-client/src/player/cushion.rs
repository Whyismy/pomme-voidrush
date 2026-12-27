//! Laying a cushion on a block as vanilla's client works it out
//! (`CushionItem.useOn`). Only the server uses the cushion up.

use azalea_inventory::ItemStackData;
use glam::DVec3;

use super::block_level::Level;
use super::block_use::{Clicker, SUCCESS, collisions, overlaps};
use super::entity_use::UseResult;
use super::interaction::{BlockHitResult, clip_shape};
use super::placement::PlaceContext;
use crate::physics::aabb::Aabb;
use crate::physics::block_shape::{self, CollisionContext};
use crate::position::BlockPos;
use crate::world::block::model::Direction;

/// How far under a cushion what holds it up may lie, and how much of it has
/// to be free.
const HOLD: f64 = 0.015625;

pub(super) fn lay(
    by: &Clicker,
    level: &Level,
    stack: &ItemStackData,
    hit: BlockHitResult,
) -> UseResult {
    let hit = on_collision_shape(by, level, hit);
    if hit.face != Direction::Up {
        return UseResult::Fail;
    }
    let at = PlaceContext::new(by, level, Some(stack), hit).pos;
    let feet = DVec3::new(
        f64::from(at.x) + 0.5,
        hit.hit_point.y,
        f64::from(at.z) + 0.5,
    );
    if can_lie(level, &Aabb::from_center(feet, 0.5, 0.125)) {
        SUCCESS
    } else {
        UseResult::Fail
    }
}

/// `recalculateContextForSpecialCollisionShapes`: a click on a block a
/// cushion can lie in meets what stops a player there.
fn on_collision_shape(by: &Clicker, level: &Level, hit: BlockHitResult) -> BlockHitResult {
    let pos = hit.block_pos;
    let block = level.block(pos);
    if !level.in_tag(block, "cushion_uses_collision_shape") {
        return hit;
    }
    let past = hit.hit_point + (hit.hit_point - by.eye).normalize_or_zero() * 0.001;
    let offset = block.data.collision_shape_position(pos.x, pos.y, pos.z);
    clip_shape(by.eye, past, offset, block.collision()).map_or(hit, |(hit_point, face, inside)| {
        BlockHitResult {
            block_pos: pos,
            face,
            hit_point,
            inside,
        }
    })
}

/// `Cushion.canBePlacedAt`.
fn can_lie(level: &Level, area: &Aabb) -> bool {
    has_anchor_below(level, area) && !walled_in(level, area) && !buried(level, area)
}

/// Every cell from the one `low` is in to `high`'s.
fn cells(low: DVec3, high: DVec3) -> impl Iterator<Item = BlockPos> {
    let (low, high) = (low.floor().as_ivec3(), high.floor().as_ivec3());
    (low.x..=high.x).flat_map(move |x| {
        (low.y..=high.y).flat_map(move |y| (low.z..=high.z).map(move |z| BlockPos { x, y, z }))
    })
}

/// `AABB.nextDeflated`: `area` less a hair on every side.
fn next_deflated(area: &Aabb) -> Aabb {
    Aabb::new(area.min.map(f64::next_up), area.max.map(f64::next_down))
}

/// `hasAnchorBelow`: a block whose outline, taken as one box, reaches under
/// it.
fn has_anchor_below(level: &Level, area: &Aabb) -> bool {
    let under = Aabb::new(
        area.min - DVec3::Y * HOLD,
        DVec3::new(area.max.x.next_down(), area.min.y, area.max.z.next_down()),
    );
    cells(under.min - DVec3::Y * 0.125, under.max).any(|pos| {
        let data = level.block(pos).data;
        let offset = data.outline_shape_position(pos.x, pos.y, pos.z);
        !data.is_air()
            && block_shape::outline_shape(data)
                .iter()
                .map(|local| Aabb::from_local(*local, offset))
                .reduce(|whole, part| whole.minmax(&part))
                .is_some_and(|whole| whole.intersects(&under))
    })
}

/// `isCoveredBySuffocatingBlocks`.
fn walled_in(level: &Level, area: &Aabb) -> bool {
    let inner = next_deflated(area);
    cells(inner.min, inner.max).all(|pos| block_shape::is_suffocating(level.block(pos).data))
}

/// `isAnchorBuried`: blocks take up all of its underside.
fn buried(level: &Level, area: &Aabb) -> bool {
    let floor = next_deflated(&Aabb::new(
        area.min,
        DVec3::new(area.max.x, area.min.y + HOLD, area.max.z),
    ));
    filled(floor, &collisions(level, &floor, &CollisionContext::EMPTY))
}

/// Whether `boxes` leave none of `area` free.
fn filled(mut area: Aabb, boxes: &[Aabb]) -> bool {
    let Some((first, others)) = boxes.split_first() else {
        return false;
    };
    if !overlaps(first, &area) {
        return filled(area, others);
    }
    // What of the area sticks out of the first box, side by side.
    let mut free = Vec::new();
    for axis in 0..3 {
        if area.min[axis] < first.min[axis] {
            let mut below = area;
            below.max[axis] = first.min[axis];
            area.min[axis] = first.min[axis];
            free.push(below);
        }
        if area.max[axis] > first.max[axis] {
            let mut above = area;
            above.min[axis] = first.max[axis];
            area.max[axis] = first.max[axis];
            free.push(above);
        }
    }
    free.retain(|part| overlaps(part, part));
    free.into_iter().all(|part| filled(part, others))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use azalea_registry::builtin::ItemKind;

    use super::*;
    use crate::entity::components::LookDirection;
    use crate::recipe::ItemTags;
    use crate::world::block::{BlockStateTable, block_tags_for_test};
    use crate::world::chunk::ChunkStore;

    /// Where a block is, its name and its properties.
    type Placed<'a> = ([i32; 3], &'a str, &'a [(&'a str, &'a str)]);

    /// Lays a cushion on `face` of the block at 8, 104, 8 with a click at
    /// `at`, among `blocks`.
    fn lay_on(blocks: &[Placed], face: Direction, at: [f64; 3]) -> UseResult {
        let table = BlockStateTable::for_protocol(777);
        let chunks = ChunkStore::with_origin_chunk();
        for ([x, y, z], id, properties) in blocks {
            let state = properties
                .iter()
                .fold(table.default_state(id).unwrap(), |state, (key, value)| {
                    table.with_property(state, key, value).unwrap()
                });
            chunks.set_block_state(*x, *y, *z, state, table);
        }
        let block_tags = block_tags_for_test(
            table,
            &[(
                "cushion_uses_collision_shape",
                &["cauldron", "hopper", "composter"],
            )],
        );
        let stack = ItemStackData::new(ItemKind::RedCushion, 1);
        let by = Clicker {
            protocol: 777,
            table,
            chunks: &chunks,
            block_tags: &block_tags,
            item_tags: &ItemTags::from_entries(Vec::new()),
            campfire_inputs: &HashSet::new(),
            look: LookDirection::new(0.0, 90.0),
            view: LookDirection::new(0.0, 90.0),
            eye: DVec3::new(8.5, 107.0, 8.5),
            aabb: Aabb::from_center(DVec3::new(8.5, 105.38, 8.5), 0.3, 0.9),
            sneaking: false,
            creative: false,
            adventure: false,
            spectator: false,
            game_master: false,
            food: 20,
            gliding: false,
            hands: [Some(&stack), None],
            reach: 4.5,
            entities: &[],
            dimension: "minecraft:overworld",
            creaking_active: false,
        };
        let hit = BlockHitResult {
            block_pos: BlockPos { x: 8, y: 104, z: 8 },
            face,
            hit_point: DVec3::from_array(at),
            inside: false,
        };
        lay(&by, &Level::new(table, &chunks, &block_tags), &stack, hit)
    }

    #[test]
    fn a_cushion_lies_on_top_of_a_block() {
        const TOP: [f64; 3] = [8.5, 105.0, 8.5];
        let stone = ([8, 104, 8], "stone", &[][..]);
        assert_eq!(lay_on(&[stone], Direction::Up, TOP), SUCCESS);
        let side = [8.5, 104.5, 8.0];
        assert_eq!(lay_on(&[stone], Direction::North, side), UseResult::Fail);
        let slab = ([8, 104, 8], "oak_slab", &[("type", "bottom")][..]);
        assert_eq!(lay_on(&[slab], Direction::Up, [8.5, 104.5, 8.5]), SUCCESS);
        // A post leaves some of its underside free, what fills the cell's
        // floor doesn't.
        let post = ([8, 105, 8], "oak_fence", &[][..]);
        assert_eq!(lay_on(&[stone, post], Direction::Up, TOP), SUCCESS);
        for id in ["stone", "oak_slab", "oak_stairs"] {
            let above = ([8, 105, 8], id, &[][..]);
            assert_eq!(
                lay_on(&[stone, above], Direction::Up, TOP),
                UseResult::Fail,
                "{id}"
            );
        }
    }

    /// A click inside one has the face of its open top, wherever it meets it.
    #[test]
    fn a_cushion_lies_on_the_floor_of_a_cauldron() {
        let cauldron = ([8, 104, 8], "cauldron", &[][..]);
        let on = |at| lay_on(&[cauldron], Direction::Up, at);
        assert_eq!(on([8.5, 104.25, 8.5]), SUCCESS);
        assert_eq!(on([8.5, 104.6, 8.125]), UseResult::Fail);
    }

    #[test]
    fn boxes_fill_an_area_together() {
        let area = Aabb::new(DVec3::ZERO, DVec3::ONE);
        let half = |x: f64| Aabb::new(DVec3::X * x, DVec3::new(x + 0.5, 1.0, 1.0));
        assert!(!filled(area, &[]));
        assert!(!filled(area, &[half(0.0)]));
        assert!(!filled(area, &[half(0.0), half(0.25)]));
        assert!(filled(area, &[half(0.0), half(0.5)]));
        assert!(filled(area, &[half(0.25), half(0.0), half(0.5)]));
        assert!(filled(area, &[Aabb::new(-DVec3::ONE, DVec3::splat(2.0))]));
    }
}
