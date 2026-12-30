use std::collections::HashMap;

use azalea_registry::builtin::BlockEntityKind;
use simdnbt::owned::NbtCompound;

use crate::position::BlockPos;
use crate::world::block::BlockStateData;

#[derive(Clone)]
pub struct StoredBlockEntity {
    #[allow(dead_code)]
    pub kind: BlockEntityKind,
    #[allow(dead_code)]
    pub nbt: NbtCompound,
    /// A sign's two sides laid out, the first time it is drawn.
    pub sign: std::sync::OnceLock<[Option<SignLayout>; 2]>,
}

/// One side of a sign ready to draw: each line's layout (`None` when
/// blank), and whether the text glows.
#[derive(Clone)]
pub struct SignLayout {
    pub lines: [Option<std::sync::Arc<crate::entity::display::TextLayout>>; 4],
    pub glowing: bool,
    /// Glowing text's outline, line for line, and whether it shows from
    /// any distance.
    pub outline: [Option<std::sync::Arc<crate::entity::display::TextLayout>>; 4],
    pub outline_always: bool,
}

impl StoredBlockEntity {
    pub fn new(kind: BlockEntityKind, nbt: NbtCompound) -> Self {
        Self {
            kind,
            nbt,
            sign: std::sync::OnceLock::new(),
        }
    }
}

/// Blocks the block-entity pipeline draws in place of chunk geometry. The
/// chunk mesher skips these (their block models are particle-texture-only,
/// which would otherwise fall back to a full cube of that texture); other
/// block-entity blocks either have real block models or placeholder cubes.
pub fn rendered_kind(name: &str) -> Option<BlockEntityKind> {
    match name {
        "chest" => Some(BlockEntityKind::Chest),
        "trapped_chest" => Some(BlockEntityKind::TrappedChest),
        "ender_chest" => Some(BlockEntityKind::EnderChest),
        // Copper chests share vanilla's `chest` block entity type; the
        // weathering stage only picks the texture.
        s if s.ends_with("copper_chest") => Some(BlockEntityKind::Chest),
        s if s == "shulker_box" || s.ends_with("_shulker_box") => Some(BlockEntityKind::ShulkerBox),
        _ => None,
    }
}

/// Blocks that get a client entry from their state alone: [`rendered_kind`]'s,
/// and the bell, whose body the pipeline draws over its frame's block model.
fn synthesized_kind(name: &str) -> Option<BlockEntityKind> {
    rendered_kind(name)
        .or_else(|| (name == "bell").then_some(BlockEntityKind::Bell))
        .or_else(|| name.ends_with("_banner").then_some(BlockEntityKind::Banner))
        .or_else(|| (name == "decorated_pot").then_some(BlockEntityKind::DecoratedPot))
        .or_else(|| (name == "conduit").then_some(BlockEntityKind::Conduit))
        .or_else(|| {
            name.ends_with("copper_golem_statue")
                .then_some(BlockEntityKind::CopperGolemStatue)
        })
        // The server sends nothing for these; their books are the client's.
        .or_else(|| (name == "enchanting_table").then_some(BlockEntityKind::EnchantingTable))
        .or_else(|| (name == "lectern").then_some(BlockEntityKind::Lectern))
        // Nor for this one, whose geyser the client looks for.
        .or_else(|| (name == "potent_sulfur").then_some(BlockEntityKind::PotentSulfur))
}

/// Kinds [`synthesized_kind`] synthesizes entries for; used to detect entries
/// gone stale when the block at their position stops mapping to them.
fn is_rendered(kind: BlockEntityKind) -> bool {
    matches!(
        kind,
        BlockEntityKind::Chest
            | BlockEntityKind::TrappedChest
            | BlockEntityKind::EnderChest
            | BlockEntityKind::ShulkerBox
            | BlockEntityKind::Bell
            | BlockEntityKind::Banner
            | BlockEntityKind::DecoratedPot
            | BlockEntityKind::Conduit
            | BlockEntityKind::EnchantingTable
            | BlockEntityKind::Lectern
            | BlockEntityKind::CopperGolemStatue
            | BlockEntityKind::PotentSulfur
    )
}

/// Whether the client has any use for the server's entry of a block entity.
/// An end portal's says nothing (`world::end_portals` goes by the blocks), and
/// a floor of them would have everything that goes through the entries each
/// frame go through a hundred thousand more.
pub fn is_kept(kind: BlockEntityKind) -> bool {
    kind != BlockEntityKind::EndPortal
}

/// Sync the client-side entry for `pos` after a block update. The server sends
/// no block-entity data for e.g. a freshly placed chest, so blocks the BE
/// pipeline renders get an entry synthesized from the block state (vanilla
/// creates the client `BlockEntity` from the state the same way); a position
/// whose block is no longer a block entity drops its stale entry.
pub fn sync_block_entity(
    map: &mut HashMap<BlockPos, StoredBlockEntity>,
    pos: BlockPos,
    block_state_data: &BlockStateData,
) {
    let id = block_state_data.id();
    if let Some(kind) = synthesized_kind(id) {
        if map.get(&pos).is_none_or(|e| e.kind != kind) {
            map.insert(pos, StoredBlockEntity::new(kind, NbtCompound::default()));
        }
    } else if !is_block_entity_block(id) || map.get(&pos).is_some_and(|e| is_rendered(e.kind)) {
        // A synthesized entry is also stale when the block swaps directly to a
        // different block-entity block (e.g. /setblock chest -> sign).
        map.remove(&pos);
    }
}

/// Blocks vanilla backs with a block entity. Used to suppress missing-model
/// warnings and to detect stale block-entity map entries; the subset the BE
/// pipeline actually draws is [`rendered_kind`].
pub fn is_block_entity_block(name: &str) -> bool {
    rendered_kind(name).is_some() // chests, copper chests, shulker boxes
        || matches!(
        name,
        // Signs
        | "oak_sign" | "spruce_sign" | "birch_sign" | "jungle_sign" | "acacia_sign" | "dark_oak_sign"
        | "mangrove_sign" | "cherry_sign" | "pale_oak_sign" | "bamboo_sign"
        | "crimson_sign" | "warped_sign"
        | "oak_wall_sign" | "spruce_wall_sign" | "birch_wall_sign" | "jungle_wall_sign"
        | "acacia_wall_sign" | "dark_oak_wall_sign" | "mangrove_wall_sign" | "cherry_wall_sign"
        | "pale_oak_wall_sign" | "bamboo_wall_sign"
        | "crimson_wall_sign" | "warped_wall_sign"
        | "oak_hanging_sign" | "spruce_hanging_sign" | "birch_hanging_sign" | "jungle_hanging_sign"
        | "acacia_hanging_sign" | "dark_oak_hanging_sign" | "mangrove_hanging_sign"
        | "cherry_hanging_sign" | "pale_oak_hanging_sign" | "bamboo_hanging_sign"
        | "crimson_hanging_sign" | "warped_hanging_sign"
        | "oak_wall_hanging_sign" | "spruce_wall_hanging_sign" | "birch_wall_hanging_sign"
        | "jungle_wall_hanging_sign" | "acacia_wall_hanging_sign" | "dark_oak_wall_hanging_sign"
        | "mangrove_wall_hanging_sign" | "cherry_wall_hanging_sign" | "pale_oak_wall_hanging_sign"
        | "bamboo_wall_hanging_sign" | "crimson_wall_hanging_sign" | "warped_wall_hanging_sign"
        // Banners
        | "white_banner" | "orange_banner" | "magenta_banner" | "light_blue_banner"
        | "yellow_banner" | "lime_banner" | "pink_banner" | "gray_banner"
        | "light_gray_banner" | "cyan_banner" | "purple_banner" | "blue_banner"
        | "brown_banner" | "green_banner" | "red_banner" | "black_banner"
        | "white_wall_banner" | "orange_wall_banner" | "magenta_wall_banner" | "light_blue_wall_banner"
        | "yellow_wall_banner" | "lime_wall_banner" | "pink_wall_banner" | "gray_wall_banner"
        | "light_gray_wall_banner" | "cyan_wall_banner" | "purple_wall_banner" | "blue_wall_banner"
        | "brown_wall_banner" | "green_wall_banner" | "red_wall_banner" | "black_wall_banner"
        // Skulls / heads
        | "skeleton_skull" | "skeleton_wall_skull"
        | "wither_skeleton_skull" | "wither_skeleton_wall_skull"
        | "zombie_head" | "zombie_wall_head"
        | "player_head" | "player_wall_head"
        | "creeper_head" | "creeper_wall_head"
        | "dragon_head" | "dragon_wall_head"
        | "piglin_head" | "piglin_wall_head"
        // Misc block entities
        | "conduit" | "decorated_pot" | "end_portal" | "end_gateway"
        | "beacon" | "spawner" | "trial_spawner" | "vault"
        | "brewing_stand" | "lectern" | "campfire" | "soul_campfire"
        | "beehive" | "bee_nest" | "bell" | "suspicious_sand" | "suspicious_gravel"
        | "crafter"
    ) || name.ends_with("copper_golem_statue")
}

/// Vanilla `RenderShape.INVISIBLE`: blocks with no model of their own.
pub fn is_invisible_block(name: &str) -> bool {
    matches!(
        name,
        "air"
            | "cave_air"
            | "void_air"
            | "barrier"
            | "light"
            | "structure_void"
            | "moving_piston"
            | "water"
            | "lava"
            | "bubble_column"
            | "end_portal"
            | "end_gateway"
    )
}

pub fn is_fluid_block(name: &str) -> bool {
    matches!(name, "water" | "lava" | "bubble_column")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_beds_are_modeled_blocks_not_block_entities() {
        assert!(!is_block_entity_block("red_bed"));
        assert!(!is_block_entity_block("white_bed"));
        assert!(rendered_kind("red_bed").is_none());
    }
}
