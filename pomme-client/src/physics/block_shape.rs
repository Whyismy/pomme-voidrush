//! Per-block-state collision and interaction-outline shapes. Every version's
//! table carries vanilla's own `VoxelShape` AABBs under
//! `CollisionContext.empty()`. Boxes are block-local; callers translate them
//! through the shape offset helpers.
//!
//! [`collision_shape`] and [`outline_shape_holding_data`] layer the
//! entity-context branches of `ScaffoldingBlock`, `PowderSnowBlock` and
//! `LightBlock` on top. TODO: `LiquidBlock.getCollisionShape`'s
//! `canStandOnFluid` branch.

use crate::world::block::{BlockStateData, SpecialCollision};

/// A block-local axis-aligned box: `[min_x, min_y, min_z, max_x, max_y,
/// max_z]`.
pub type LocalBox = [f64; 6];

/// Cached collision boxes for resolved data: `None` for a full cube,
/// `Some(&[])` for no collision, `Some(boxes)` for a partial shape.
pub fn partial_shape(block_state_data: &BlockStateData) -> Option<&'static [LocalBox]> {
    block_state_data.collision_boxes()
}

const FULL_CUBE_SHAPE: &[LocalBox] = &[[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]];

/// `ScaffoldingBlock.SHAPE_UNSTABLE_BOTTOM`.
const SCAFFOLDING_UNSTABLE_BOTTOM: &[LocalBox] = &[[0.0, 0.0, 0.0, 1.0, 2.0 / 16.0, 1.0]];

/// `PowderSnowBlock.FALLING_COLLISION_SHAPE`.
const POWDER_SNOW_FALLING: &[LocalBox] = &[[0.0, 0.0, 0.0, 1.0, 0.9_f32 as f64, 1.0]];

/// Vanilla `EntityCollisionContext`, reduced to what block shapes read.
#[derive(Clone, Copy, Debug)]
pub struct CollisionContext {
    /// The entity's feet Y; `None` for `CollisionContext.empty()`.
    entity_bottom: Option<f64>,
    descending: bool,
    walks_on_powder_snow: bool,
    fall_distance: f64,
}

impl CollisionContext {
    pub const EMPTY: Self = Self {
        entity_bottom: None,
        descending: false,
        walks_on_powder_snow: false,
        fall_distance: 0.0,
    };

    /// `CollisionContext.of(entity)`: `descending` is `isDescending` (the
    /// shift key for players), `walks_on_powder_snow` is
    /// `PowderSnowBlock.canEntityWalkOnPowderSnow`.
    pub fn entity(bottom: f64, descending: bool, walks_on_powder_snow: bool) -> Self {
        Self {
            entity_bottom: Some(bottom),
            descending,
            walks_on_powder_snow,
            fall_distance: 0.0,
        }
    }

    /// The entity's `fallDistance`, which powder snow reads.
    pub fn with_fall_distance(self, fall_distance: f64) -> Self {
        Self {
            fall_distance,
            ..self
        }
    }

    /// `CollisionContext.positionContext(y)`: never descending, and not an
    /// entity context, so powder snow stays empty.
    pub fn position(y: f64) -> Self {
        Self::entity(y, false, false)
    }

    /// `isAbove(shape, pos, default)` for a shape whose top is `shape_max_y`.
    fn is_above(&self, shape_max_y: f64, pos_y: i32, default: bool) -> bool {
        self.entity_bottom.map_or(default, |bottom| {
            bottom > f64::from(pos_y) + shape_max_y - f64::from(1.0e-5_f32)
        })
    }
}

/// `context.getCollisionShape(state, level, pos)` in `partial_shape`'s
/// encoding. Scaffolding is `noCollision()` but overrides the shape anyway.
pub fn collision_shape(
    block_state_data: &BlockStateData,
    pos_y: i32,
    ctx: &CollisionContext,
) -> Option<&'static [LocalBox]> {
    match block_state_data.special_collision() {
        // `ScaffoldingBlock.getCollisionShape`: the table holds SHAPE_STABLE.
        SpecialCollision::Scaffolding => {
            if ctx.is_above(1.0, pos_y, true) && !ctx.descending {
                return partial_shape(block_state_data);
            }
            let props = block_state_data.properties();
            if props.get("distance") != Some("0")
                && props.get("bottom") == Some("true")
                && ctx.is_above(0.0, pos_y, true)
            {
                Some(SCAFFOLDING_UNSTABLE_BOTTOM)
            } else {
                Some(&[])
            }
        }
        // `PowderSnowBlock.getCollisionShape`.
        SpecialCollision::PowderSnow => {
            if ctx.fall_distance > 2.5 {
                return Some(POWDER_SNOW_FALLING);
            }
            let walkable =
                ctx.walks_on_powder_snow && ctx.is_above(1.0, pos_y, false) && !ctx.descending;
            if walkable { None } else { Some(&[]) }
        }
        // Explicit shapes beat `noCollision` (`PitcherCropBlock`,
        // `WallHangingSignBlock`); only the full-cube default needs the flag.
        _ => match partial_shape(block_state_data) {
            None if !block_state_data.has_collision() => Some(&[]),
            shape => shape,
        },
    }
}

/// Vanilla `isCollisionShapeFullBlock`: the empty-context collision shape
/// fills the cell.
pub fn is_collision_shape_full_block(block_state_data: &BlockStateData) -> bool {
    collision_shape(block_state_data, 0, &CollisionContext::EMPTY).is_none()
}

/// Vanilla `BlockState.isSuffocating`: a whole block that stops movement,
/// but for the see-through ones, and the few that count without being whole.
pub fn is_suffocating(block_state_data: &BlockStateData) -> bool {
    let id = block_state_data.id();
    match id {
        "farmland" | "dirt_path" | "soul_sand" | "mud" => true,
        "glass" | "tinted_glass" | "mangrove_roots" | "moving_piston" => false,
        _ if id.ends_with("_leaves")
            || id.ends_with("stained_glass")
            || id.ends_with("copper_grate") =>
        {
            false
        }
        _ => block_state_data.blocks_motion() && is_collision_shape_full_block(block_state_data),
    }
}

/// Vanilla `getVisualShape`, which the third-person camera stops at: the
/// collision shape, but glass, bars and powder snow let the camera through
/// (`TransparentBlock`, `IronBarsBlock`, `PowderSnowBlock`), a fence and
/// snow are their outlines, and mud and soul sand are whole blocks.
pub fn visual_shape(block_state_data: &BlockStateData) -> &'static [LocalBox] {
    let id = block_state_data.id();
    let see_through = matches!(id, "glass" | "tinted_glass" | "iron_bars" | "powder_snow")
        || id.ends_with("stained_glass")
        || id.ends_with("glass_pane")
        || id.ends_with("copper_grate")
        || id.ends_with("copper_bars");
    if see_through {
        &[]
    } else if matches!(id, "mud" | "soul_sand") {
        FULL_CUBE_SHAPE
    } else if id == "snow" || id.ends_with("_fence") {
        outline_shape(block_state_data)
    } else {
        collision_shape(block_state_data, 0, &CollisionContext::EMPTY).unwrap_or(FULL_CUBE_SHAPE)
    }
}

/// Boxes the interaction raycast clips against (vanilla `getShape`). Unlike
/// `partial_shape` the full-cube case is already resolved, so an empty slice
/// means "not targetable" rather than "no collision".
pub fn outline_shape(block_state_data: &BlockStateData) -> &'static [LocalBox] {
    block_state_data.outline_boxes().unwrap_or(FULL_CUBE_SHAPE)
}

/// [`outline_shape`] under a player's context: `LightBlock` and
/// `ScaffoldingBlock.getShape` fill the cell while their own item is held.
/// Uses already resolved session metadata.
pub(crate) fn outline_shape_holding_data(
    block_state_data: &BlockStateData,
    held_item: Option<&str>,
) -> &'static [LocalBox] {
    let id = block_state_data.id();
    if matches!(id, "light" | "scaffolding") && held_item == Some(id) {
        FULL_CUBE_SHAPE
    } else {
        outline_shape(block_state_data)
    }
}

/// Vanilla `BlockBehaviour.getInteractionShape`: a click that meets this
/// shape before the block's outline has the face it met there. Empty for all
/// but these few hollow blocks.
pub(crate) fn interaction_shape(block_state_data: &BlockStateData) -> &'static [LocalBox] {
    /// The bowl of a hopper, and with it the spout's end by its facing.
    const BOWL: LocalBox = [0.125, 0.6875, 0.125, 0.875, 1.0, 0.875];
    match block_state_data.id() {
        "composter" | "scaffolding" => FULL_CUBE_SHAPE,
        "cauldron" | "water_cauldron" | "lava_cauldron" | "powder_snow_cauldron" => {
            &[[0.125, 0.25, 0.125, 0.875, 1.0, 0.875]]
        }
        "hopper" => match block_state_data.properties().get("facing") {
            Some("north") => &[BOWL, [0.375, 0.5, 0.0, 0.625, 0.625, 0.25]],
            Some("south") => &[BOWL, [0.375, 0.5, 0.75, 0.625, 0.625, 1.0]],
            Some("west") => &[BOWL, [0.0, 0.5, 0.375, 0.25, 0.625, 0.625]],
            Some("east") => &[BOWL, [0.75, 0.5, 0.375, 1.0, 0.625, 0.625]],
            _ => &[BOWL],
        },
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The camera passes glass and plants, and stops at a slab's own
    /// height, a fence's outline and the whole of a block of mud.
    #[test]
    fn the_camera_stops_at_visual_shapes() {
        let table = crate::world::block::BlockStateTable::native();
        let shape = |name: &str, props: &[(&str, &str)]| {
            visual_shape(table.block_state_data(table.find_state(name, props)))
        };
        assert!(shape("glass", &[]).is_empty());
        assert!(shape("red_stained_glass", &[]).is_empty());
        assert!(shape("glass_pane", &[]).is_empty());
        assert!(shape("iron_bars", &[]).is_empty());
        assert!(shape("powder_snow", &[]).is_empty());
        assert!(shape("short_grass", &[]).is_empty());
        assert_eq!(shape("stone", &[]), FULL_CUBE_SHAPE);
        assert_eq!(shape("mud", &[]), FULL_CUBE_SHAPE);
        assert_eq!(shape("soul_sand", &[]), FULL_CUBE_SHAPE);
        assert_eq!(shape("oak_leaves", &[]), FULL_CUBE_SHAPE);
        let slab = shape("oak_slab", &[("type", "bottom")]);
        assert_eq!(slab.len(), 1);
        assert!(slab != FULL_CUBE_SHAPE);
        // A fence's outline is a block tall, where its collision is one and
        // a half.
        let fence = table.block_state_data(table.find_state("oak_fence", &[]));
        assert_eq!(visual_shape(fence), outline_shape(fence));
    }

    #[test]
    fn held_item_fills_light_and_scaffolding_outlines() {
        let block_state_table = crate::world::block::BlockStateTable::native();
        let outline_shape_holding = |state, held_item| {
            outline_shape_holding_data(block_state_table.block_state_data(state), held_item)
        };
        let light = block_state_table.find_state("light", &[]);
        assert!(outline_shape_holding(light, None).is_empty());
        assert!(outline_shape_holding(light, Some("scaffolding")).is_empty());
        assert_eq!(outline_shape_holding(light, Some("light")), FULL_CUBE_SHAPE);

        let scaffolding = block_state_table.find_state("scaffolding", &[]);
        assert_ne!(outline_shape_holding(scaffolding, None), FULL_CUBE_SHAPE);
        assert_eq!(
            outline_shape_holding(scaffolding, Some("scaffolding")),
            FULL_CUBE_SHAPE
        );
    }
}
