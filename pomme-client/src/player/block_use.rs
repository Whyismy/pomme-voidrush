//! A right click on a block as vanilla's client answers it:
//! `MultiPlayerGameMode.performUseItemOn` from after the packet is sent.
//! The block's own use comes first, then `ItemStack.useOn` for the held
//! item, with the block changes the client shows before the server answers.

use std::collections::HashSet;

use azalea_inventory::components::{
    BannerPatterns, BlockStateValueMatcher, BlocksAttacks, CanPlaceOn, Consumable, DyedColor,
    JukeboxPlayable, LodestoneTracker, PotionContents,
};
use azalea_inventory::default_components::DefaultableComponent;
use azalea_inventory::{ItemStack, ItemStackData};
use azalea_registry::builtin::{EntityKind, ItemKind, Potion};
use azalea_registry::{HolderSet, Registry};
use glam::DVec3;

use super::block_level::{Block, HORIZONTAL, Level, counter_clockwise, is_horizontal};
use super::block_rules::{growth, has_face, is_cross, is_dot, is_fence_gate, wire_cross};
use super::entity_use::UseResult;
use super::held_after::HeldAfter;
use super::interaction::{BlockHitResult, stack_component};
use super::item_use;
use super::placement::{Changes, PlaceContext, horizontal_direction, place, placed_block};
use crate::entity::components::LookDirection;
use crate::physics::aabb::Aabb;
use crate::physics::block_shape::{self, CollisionContext};
use crate::position::BlockPos;
use crate::recipe::ItemTags;
use crate::world::block::model::Direction;
use crate::world::block::{BlockStateTable, BlockTags, FluidKind};
use crate::world::chunk::ChunkStore;

/// `InteractionResult.SUCCESS`.
pub(super) const SUCCESS: UseResult = UseResult::Success { swing: true };
/// `CONSUME` and `SUCCESS_SERVER`: done, but the arm stays still.
pub(super) const CONSUME: UseResult = UseResult::Success { swing: false };

/// `Shapes.EPSILON`: how deep two boxes may meet without touching.
const EPSILON: f64 = 1.0e-7;

/// The protocol of 26.3, whose tools change blocks on the client too.
const V26_3: i32 = 777;

/// Who clicks, and what of the world the click can depend on.
#[derive(Clone, Copy)]
pub struct Clicker<'a> {
    /// The server's protocol, where vanilla's versions part.
    pub protocol: i32,
    pub table: BlockStateTable,
    pub chunks: &'a ChunkStore,
    pub block_tags: &'a BlockTags,
    pub item_tags: &'a ItemTags,
    /// `RecipePropertySet.CAMPFIRE_INPUT`, as item ids.
    pub campfire_inputs: &'a HashSet<u32>,
    pub look: LookDirection,
    /// [`super::LocalPlayer::view_dir`].
    pub view: LookDirection,
    pub eye: DVec3,
    pub aabb: Aabb,
    /// `isSecondaryUseActive`.
    pub sneaking: bool,
    pub creative: bool,
    pub adventure: bool,
    pub spectator: bool,
    /// May use game master blocks as far as permissions go
    /// (`Permissions.COMMANDS_GAMEMASTER`); creative mode is asked for here.
    pub game_master: bool,
    pub food: u32,
    /// `isFallFlying`.
    pub gliding: bool,
    /// Main hand and offhand.
    pub hands: [Option<&'a ItemStackData>; 2],
    /// The block interaction range.
    pub reach: f64,
    /// The entities near enough to be in the way, but for the player.
    pub entities: &'a [NearEntity],
    /// The level's dimension, as `minecraft:overworld`.
    pub dimension: &'a str,
    /// `EnvironmentAttributes.CREAKING_ACTIVE`: a creaking heart placed now
    /// would be awake.
    pub creaking_active: bool,
}

/// An entity by the player, as far as clicks care.
#[derive(Debug, Clone, Copy)]
pub struct NearEntity {
    pub kind: EntityKind,
    pub aabb: Aabb,
    /// `Entity.blocksBuilding`.
    pub blocks_building: bool,
    /// `canBeCollidedWith`: boats and shulkers.
    pub solid: bool,
    /// `isPushable`.
    pub pushable: bool,
    /// `getPickRadius`, where `isPickable`.
    pub pick_radius: Option<f64>,
    /// `HangingEntity.getDirection` of a painting or item frame.
    pub facing: Option<Direction>,
}

impl NearEntity {
    /// An entity of `kind` as its class has it.
    pub fn new(kind: EntityKind, aabb: Aabb) -> Self {
        let name = kind.to_string();
        let id = name.trim_start_matches("minecraft:");
        let boat = id.ends_with("_boat") || id.ends_with("_raft");
        let minecart = id.ends_with("minecart");
        // `Projectile.isPickable`: the ones that can be hit back.
        let redirectable = matches!(id, "fireball" | "wind_charge" | "breeze_wind_charge");
        let pickable = boat
            || minecart
            || redirectable
            || matches!(
                id,
                "end_crystal"
                    | "falling_block"
                    | "glow_item_frame"
                    | "interaction"
                    | "item_frame"
                    | "leash_knot"
                    | "painting"
                    | "shulker_bullet"
                    | "tnt"
            );
        // Everything else without health; what is left is a `LivingEntity`.
        let living = !pickable
            && !id.ends_with("_display")
            && !id.ends_with("arrow")
            && !matches!(
                id,
                "area_effect_cloud"
                    | "dragon_fireball"
                    | "egg"
                    | "ender_pearl"
                    | "evoker_fangs"
                    | "experience_bottle"
                    | "experience_orb"
                    | "eye_of_ender"
                    | "firework_rocket"
                    | "fishing_bobber"
                    | "item"
                    | "lightning_bolt"
                    | "lingering_potion"
                    | "llama_spit"
                    | "marker"
                    | "ominous_item_spawner"
                    | "small_fireball"
                    | "snowball"
                    | "splash_potion"
                    | "trident"
                    | "wither_skull"
            );
        Self {
            kind,
            aabb,
            blocks_building: living
                || boat
                || minecart
                || matches!(id, "end_crystal" | "tnt" | "falling_block"),
            solid: boat || id == "shulker",
            pushable: boat || minecart || (living && !matches!(id, "armor_stand" | "bat")),
            pick_radius: (living || pickable).then_some(if redirectable { 1.0 } else { 0.0 }),
            facing: None,
        }
    }

    /// A painting or an item frame, which also share walls by facing.
    fn is_hanging(&self) -> bool {
        matches!(
            self.kind,
            EntityKind::Painting | EntityKind::ItemFrame | EntityKind::GlowItemFrame
        )
    }
}

/// What a click on a block came to.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockUse {
    pub result: UseResult,
    /// The blocks the client shows changed, in no order that matters: each
    /// position is there once.
    pub changes: Changes,
    /// The ticks of the use it began (a brush, food that can't be planted
    /// here), as `getUseDuration` has them.
    pub starts_use: Option<i32>,
    /// The held stack, which vanilla changes at once.
    pub held: HeldAfter,
    /// A game master block's own screen opens.
    pub opens_screen: bool,
}

impl BlockUse {
    fn new(result: UseResult) -> Self {
        Self {
            result,
            changes: Vec::new(),
            starts_use: None,
            held: HeldAfter::Same,
            opens_screen: false,
        }
    }
}

/// One hand's click on a block.
#[derive(Clone, Copy)]
pub struct BlockClick<'a> {
    pub by: &'a Clicker<'a>,
    pub hit: BlockHitResult,
    pub main_hand: bool,
    /// The held item is on cooldown.
    pub cooldown: bool,
}

/// What a block's `useItemOn` said.
enum BlockAnswer {
    Done(UseResult),
    /// `TRY_WITH_EMPTY_HAND`.
    TryEmptyHand,
}

use BlockAnswer::{Done, TryEmptyHand};

/// `MultiPlayerGameMode.performUseItemOn`, once its packet is on the way.
pub fn use_block(click: &BlockClick) -> BlockUse {
    let by = click.by;
    if by.spectator {
        return BlockUse::new(CONSUME);
    }
    let mut level = Level::new(by.table, by.chunks, by.block_tags);
    let mut used = BlockUse::new(UseResult::Pass);
    let stack = click.stack();
    let suppressed = by.sneaking && by.hands.iter().any(Option::is_some);
    if !suppressed {
        let answer = click.use_item_on(&mut level, &mut used);
        used.result = match answer {
            Done(result) => result,
            TryEmptyHand if click.main_hand => click.use_without_item(&mut level, &mut used),
            TryEmptyHand => UseResult::Pass,
        };
    }
    if !matches!(used.result, UseResult::Success { .. }) {
        used.result = match stack {
            Some(stack) if !click.cooldown => click.use_on(&mut level, stack, &mut used),
            _ => UseResult::Pass,
        };
    }
    used.changes = level.into_changes();
    used
}

impl Clicker<'_> {
    /// `Abilities.mayBuild`.
    pub(super) fn may_build(&self) -> bool {
        !self.adventure && !self.spectator
    }

    /// `Player.canUseGameMasterBlocks`.
    pub(super) fn is_game_master(&self) -> bool {
        self.creative && self.game_master
    }

    /// `Player.canEat`.
    pub(super) fn can_eat(&self, always: bool) -> bool {
        self.creative || self.spectator || always || self.food < 20
    }

    /// `ItemStack.consume(1)`.
    pub(super) fn uses_one(&self) -> HeldAfter {
        if self.creative {
            HeldAfter::Same
        } else {
            HeldAfter::Used(1)
        }
    }

    /// `ItemUtils.createFilledResult`.
    pub(super) fn turns_into(&self, stack: ItemStackData) -> HeldAfter {
        let stack = Box::new(stack);
        if self.creative {
            HeldAfter::Gains {
                stack,
                unless_owned: true,
            }
        } else {
            HeldAfter::Becomes(stack)
        }
    }

    /// `ItemStack.is(tag)`.
    pub(super) fn item_in(&self, stack: Option<&ItemStackData>, tag: &str) -> bool {
        stack.is_some_and(|stack| {
            self.item_tags
                .get(&format!("minecraft:{tag}"))
                .is_some_and(|items| items.contains(&stack.kind.to_u32()))
        })
    }

    /// Whether anything that blocks building stands in `part`, the player
    /// included (`EntityGetter.isUnobstructed`).
    pub(super) fn is_occupied(&self, part: &Aabb) -> bool {
        (!self.spectator && overlaps(&self.aabb, part))
            || self
                .entities
                .iter()
                .any(|e| e.blocks_building && overlaps(&e.aabb, part))
    }

    /// `Level.getEntities(null, box)`: any entity at all.
    fn has_entities(&self, area: &Aabb) -> bool {
        self.aabb.intersects(area) || self.entities.iter().any(|e| e.aabb.intersects(area))
    }

    /// `EntityGetter.getEntityCollisions`: a solid entity, which is in the
    /// way as soon as it touches.
    pub(super) fn touches_solid(&self, area: &Aabb) -> bool {
        let around = area.deflate(-1.0e-7);
        self.entities
            .iter()
            .any(|e| e.solid && e.aabb.intersects(&around))
    }

    /// `Player.mayUseItemAt`: `pos` is beside the block that was clicked on
    /// its `face`.
    pub(super) fn may_use_at(
        &self,
        level: &Level,
        pos: BlockPos,
        face: Direction,
        stack: &ItemStackData,
    ) -> bool {
        self.may_build() || can_place_on(level, stack, pos.relative(face.opposite()))
    }
}

/// `Shapes.joinIsNotEmpty` for two boxes.
fn overlaps(a: &Aabb, b: &Aabb) -> bool {
    let low = a.min.max(b.min);
    let high = a.max.min(b.max);
    (high - low).min_element() > EPSILON
}

/// `Level.noBlockCollision`: whether `area` is clear of blocks.
pub(super) fn is_clear_of_blocks(level: &Level, area: &Aabb, context: &CollisionContext) -> bool {
    let low = (area.min - EPSILON).floor().as_ivec3() - 1;
    let high = (area.max + EPSILON).floor().as_ivec3() + 1;
    for x in low.x..=high.x {
        for y in low.y..=high.y {
            for z in low.z..=high.z {
                let data = level.block(BlockPos { x, y, z }).data;
                if data.is_air() {
                    continue;
                }
                let offset = data.collision_shape_position(x, y, z);
                let hit = match block_shape::collision_shape(data, y, context) {
                    None => overlaps(&Aabb::block(x, y, z), area),
                    Some(boxes) => boxes
                        .iter()
                        .any(|b| overlaps(&Aabb::from_local(*b, offset), area)),
                };
                if hit {
                    return false;
                }
            }
        }
    }
    true
}

/// The item's name without its namespace.
pub(super) fn item_id(kind: ItemKind) -> String {
    super::inventory::item_resource_name(kind)
}

/// `ItemStack.get`: the stack's own component, or its item's default unless
/// the stack has it taken away.
pub(super) fn component<T: DefaultableComponent + Clone>(stack: &ItemStackData) -> Option<T> {
    let removed = stack
        .component_patch
        .iter()
        .any(|(kind, component)| kind == T::KIND && component.is_none());
    if removed {
        None
    } else {
        stack_component(stack)
    }
}

/// `ItemStack.canPlaceOnBlockInAdventureMode`. A predicate on the block
/// entity's data is taken to match.
fn can_place_on(level: &Level, stack: &ItemStackData, pos: BlockPos) -> bool {
    let block = level.block(pos);
    let Some(allowed) = stack.component_patch.get::<CanPlaceOn>() else {
        return false;
    };
    allowed.predicate.predicates.iter().any(|predicate| {
        let named = predicate.blocks.as_ref().is_none_or(|blocks| match blocks {
            HolderSet::Direct { contents } => contents
                .iter()
                .any(|kind| kind.to_string().trim_start_matches("minecraft:") == block.id()),
            HolderSet::Named { key, .. } => level.tags.contains(&key.to_string(), block.id()),
        });
        named
            && predicate.properties.iter().flatten().all(|wanted| {
                let value = block.get(&wanted.name);
                match &wanted.value_matcher {
                    BlockStateValueMatcher::Exact { value: exact } => value == exact,
                    BlockStateValueMatcher::Range { min, max } => {
                        let Ok(value) = value.parse::<i32>() else {
                            return false;
                        };
                        let bound = |bound: &Option<String>| {
                            bound.as_ref().and_then(|b| b.parse::<i32>().ok())
                        };
                        bound(min).is_none_or(|min| value >= min)
                            && bound(max).is_none_or(|max| value <= max)
                    }
                }
            })
    })
}

/// `ItemTags.DYEABLE` things in the colour they were dyed.
fn is_dyed(stack: &ItemStackData) -> bool {
    component::<DyedColor>(stack).is_some()
}

fn is_water_potion(stack: &ItemStackData) -> bool {
    component::<PotionContents>(stack).is_some_and(|p| p.potion == Some(Potion::Water))
}

/// `SignApplicator`: what can be put on a sign.
fn is_sign_applicator(id: &str) -> bool {
    id.ends_with("_dye") || matches!(id, "ink_sac" | "glow_ink_sac" | "honeycomb")
}

/// Blocks whose `useWithoutItem` opens a menu, or does as much.
fn opens_menu(id: &str) -> bool {
    matches!(
        id,
        "crafting_table"
            | "furnace"
            | "blast_furnace"
            | "smoker"
            | "chest"
            | "trapped_chest"
            | "ender_chest"
            | "barrel"
            | "hopper"
            | "dispenser"
            | "dropper"
            | "crafter"
            | "enchanting_table"
            | "grindstone"
            | "cartography_table"
            | "smithing_table"
            | "brewing_stand"
            | "stonecutter"
            | "loom"
            | "beacon"
            | "anvil"
            | "chipped_anvil"
            | "damaged_anvil"
            | "dragon_egg"
            | "lever"
            | "decorated_pot"
            | "note_block"
    ) || id.ends_with("shulker_box")
        || id.ends_with("copper_chest")
}

/// `GameMasterBlock`s with a screen.
pub(super) fn is_game_master_block(id: &str) -> bool {
    crate::ui::game_master::is_game_master_block(id)
        || matches!(id, "test_block" | "test_instance_block")
}

impl BlockClick<'_> {
    fn stack(&self) -> Option<&ItemStackData> {
        self.by.hands[usize::from(!self.main_hand)]
    }

    fn pos(&self) -> BlockPos {
        self.hit.block_pos
    }

    /// `SelectableSlotContainer.getHitSlot` of `rows` by three slots.
    fn hit_slot(&self, facing: Option<Direction>, rows: i32) -> Option<i32> {
        if facing != Some(self.hit.face) {
            return None;
        }
        let pos = self.pos();
        let x = self.hit.hit_point.x - f64::from(pos.x);
        let y = self.hit.hit_point.y - f64::from(pos.y);
        let z = self.hit.hit_point.z - f64::from(pos.z);
        let across = match self.hit.face {
            Direction::North => 1.0 - x,
            Direction::South => x,
            Direction::West => z,
            Direction::East => 1.0 - z,
            _ => return None,
        } as f32;
        // `getSection`.
        let section = |at: f32, parts: i32| {
            let part = 16.0 / parts as f32;
            ((at * 16.0 / part).floor() as i32).clamp(0, parts - 1)
        };
        Some(section(across, 3) + section(1.0 - y as f32, rows) * 3)
    }

    /// `BlockState.useItemOn`, block by block.
    #[allow(clippy::too_many_lines)]
    fn use_item_on(&self, level: &mut Level, used: &mut BlockUse) -> BlockAnswer {
        let by = self.by;
        let pos = self.pos();
        let block = level.block(pos);
        let id = block.id();
        let stack = self.stack();
        let item = stack.map_or_else(|| "air".to_owned(), |stack| item_id(stack.kind));
        let item = item.as_str();
        let lights = matches!(item, "flint_and_steel" | "fire_charge");
        let success_or_pass = |success: bool| Done(if success { SUCCESS } else { UseResult::Pass });
        match id {
            "cauldron" | "water_cauldron" | "lava_cauldron" | "powder_snow_cauldron" => {
                match stack.and_then(|stack| fill_cauldron(level, block, pos, stack)) {
                    Some(result) => Done(result),
                    None => TryEmptyHand,
                }
            }
            "beehive" | "bee_nest" if block.int("honey_level") >= 5 && item == "glass_bottle" => {
                level.set_block(pos, block.with("honey_level", "0"), 3);
                // Creative mode has its bottle taken as well.
                used.held = HeldAfter::Becomes(Box::new(ItemKind::HoneyBottle.into()));
                Done(SUCCESS)
            }
            "cake" if block.get("bites") == "0" && by.item_in(stack, "candles") => {
                match level.default_of(&format!("{item}_cake")) {
                    Some(cake) => {
                        level.set_block(pos, cake, 3);
                        used.held = by.uses_one();
                        Done(SUCCESS)
                    }
                    None => TryEmptyHand,
                }
            }
            "campfire" | "soul_campfire" => {
                let cooks = stack.is_some_and(|s| by.campfire_inputs.contains(&s.kind.to_u32()));
                if cooks {
                    Done(CONSUME)
                } else if by.protocol >= V26_3
                    && block.on("lit")
                    && by.item_in(stack, "douses_campfires")
                {
                    level.set_block(pos, block.with_on("lit", false), 3);
                    Done(SUCCESS)
                } else {
                    TryEmptyHand
                }
            }
            "chiseled_bookshelf" if by.item_in(stack, "bookshelf_books") => {
                match self.hit_slot(block.facing(), 2) {
                    None => Done(UseResult::Pass),
                    Some(slot) if block.on(&format!("slot_{slot}_occupied")) => TryEmptyHand,
                    Some(_) => Done(SUCCESS),
                }
            }
            "composter" if block.int("level") < 8 && is_compostable(item) => Done(SUCCESS),
            "decorated_pot" => Done(SUCCESS),
            "flower_pot" => match self.potted(level) {
                Some(potted) => {
                    level.set_block(pos, potted, 3);
                    used.held = by.uses_one();
                    Done(SUCCESS)
                }
                None => TryEmptyHand,
            },
            "jukebox" => {
                let plays = stack.is_some_and(|s| component::<JukeboxPlayable>(s).is_some());
                if plays && !block.on("has_record") {
                    Done(SUCCESS)
                } else {
                    TryEmptyHand
                }
            }
            "lectern" if block.on("has_book") => TryEmptyHand,
            "lectern" if by.item_in(stack, "lectern_books") => Done(SUCCESS),
            "lectern" if stack.is_none() && self.main_hand => Done(UseResult::Pass),
            "note_block"
                if self.hit.face == Direction::Up
                    && by.item_in(stack, "noteblock_top_instruments") =>
            {
                Done(UseResult::Pass)
            }
            "pumpkin" if item == "shears" => Done(SUCCESS),
            "redstone_ore" | "deepslate_redstone_ore" => {
                let places = stack.is_some_and(|stack| {
                    placed_block(level, stack.kind).is_some()
                        && PlaceContext::new(by, level, Some(stack), self.hit).can_place(level)
                });
                success_or_pass(!places)
            }
            "respawn_anchor" => {
                let charges = block.int("charges");
                let fuel =
                    |s: Option<&ItemStackData>| s.is_some_and(|s| s.kind == ItemKind::Glowstone);
                if fuel(stack) && charges < 4 {
                    level.set_block(pos, block.with_int("charges", charges + 1), 3);
                    used.held = by.uses_one();
                    Done(SUCCESS)
                } else if self.main_hand && fuel(by.hands[1]) && charges < 4 {
                    Done(UseResult::Pass)
                } else {
                    TryEmptyHand
                }
            }
            "sweet_berry_bush" if block.int("age") != 3 && item == "bone_meal" => {
                Done(UseResult::Pass)
            }
            "tnt" if lights => Done(SUCCESS),
            "vault" if stack.is_some() && block.get("vault_state") == "active" => Done(CONSUME),
            _ if id.ends_with("candle_cake") => {
                if lights {
                    return Done(UseResult::Pass);
                }
                let on_candle = self.hit.hit_point.y - f64::from(pos.y) > 0.5;
                if on_candle && stack.is_none() && block.on("lit") {
                    level.set_block(pos, block.with_on("lit", false), 11);
                    Done(SUCCESS)
                } else {
                    TryEmptyHand
                }
            }
            _ if block.has("candles") => {
                if stack.is_none() && by.may_build() && block.on("lit") {
                    level.set_block(pos, block.with_on("lit", false), 11);
                    Done(SUCCESS)
                } else {
                    TryEmptyHand
                }
            }
            _ if id.ends_with("_sign") => {
                if id.ends_with("_hanging_sign") && self.chains_sign(block, item) {
                    return Done(UseResult::Pass);
                }
                let applies = is_sign_applicator(item) && by.may_build();
                let waxed = || {
                    by.chunks
                        .block_entities
                        .get(&pos)
                        .and_then(|sign| sign.nbt.byte("is_waxed"))
                        .is_some_and(|waxed| waxed != 0)
                };
                Done(if applies || waxed() { SUCCESS } else { CONSUME })
            }
            _ if id.ends_with("copper_golem_statue") => {
                let axe = by.item_in(stack, "axes");
                if id == "copper_golem_statue" && axe {
                    // `removeStatue`: the golem comes back to life.
                    let water = block.on("waterlogged");
                    if let Some(left) = level.default_of(if water { "water" } else { "air" }) {
                        level.set_block(pos, left, 3);
                    }
                    return Done(SUCCESS);
                }
                if axe || (item == "honeycomb" && !id.starts_with("waxed_")) {
                    return Done(UseResult::Pass);
                }
                // `CopperGolemStatueBlock.Pose.getNextPose`.
                let next = match block.get("copper_golem_pose") {
                    "standing" => "sitting",
                    "sitting" => "running",
                    "running" => "star",
                    _ => "standing",
                };
                level.set_block(pos, block.with("copper_golem_pose", next), 3);
                Done(SUCCESS)
            }
            _ if id.ends_with("_shelf") => {
                let slot = self.hit_slot(block.facing(), 1);
                success_or_pass(self.main_hand && slot.is_some() && stack.is_some())
            }
            _ if id.starts_with("potted_") => match self.potted(level) {
                Some(_) => Done(CONSUME),
                None => TryEmptyHand,
            },
            _ => TryEmptyHand,
        }
    }

    /// The pot with the held plant in it (`FlowerPotBlock.POTTED_BY_CONTENT`).
    fn potted(&self, level: &Level) -> Option<Block> {
        let plant = placed_block(level, self.stack()?.kind)?;
        let bush = if plant.ends_with("azalea") {
            "_bush"
        } else {
            ""
        };
        level.default_of(&format!("potted_{plant}{bush}"))
    }

    /// `shouldTryToChainAnotherHangingSign`: another sign to go under this
    /// one, or at its end.
    fn chains_sign(&self, sign: Block, item: &str) -> bool {
        if !item.ends_with("_hanging_sign") {
            return false;
        }
        let face = self.hit.face;
        if sign.id().ends_with("_wall_hanging_sign") {
            // `!isHittingEditableSide`.
            sign.facing().is_some_and(|f| f.axis() != face.axis())
        } else {
            face == Direction::Down
        }
    }

    /// `BlockState.useWithoutItem`, block by block.
    #[allow(clippy::too_many_lines)]
    fn use_without_item(&self, level: &mut Level, used: &mut BlockUse) -> UseResult {
        let by = self.by;
        let pos = self.pos();
        let block = level.block(pos);
        let id = block.id();
        let mut set = |block: Block, flags: u32| {
            level.set_block(pos, block, flags);
            SUCCESS
        };
        let when = |success: bool| if success { SUCCESS } else { UseResult::Pass };
        match id {
            _ if opens_menu(id) => SUCCESS,
            _ if is_game_master_block(id) => {
                used.opens_screen = by.is_game_master();
                when(used.opens_screen)
            }
            _ if id.ends_with("_bed") || id == "light" => CONSUME,
            "bell" => when(self.rings(block)),
            _ if id.ends_with("_button") => {
                if block.on("powered") {
                    CONSUME
                } else {
                    set(block.with_on("powered", true), 3)
                }
            }
            "cake" => {
                if by.can_eat(false) {
                    eat_cake(level, pos, block)
                } else if by.hands[0].is_none() {
                    CONSUME
                } else {
                    UseResult::Pass
                }
            }
            _ if id.ends_with("candle_cake") => match level.default_of("cake") {
                Some(cake) if by.can_eat(false) => eat_cake(level, pos, cake),
                _ => UseResult::Pass,
            },
            // Only the server picks the berries.
            "cave_vines" | "cave_vines_plant" if block.on("berries") => SUCCESS,
            "chiseled_bookshelf" => match self.hit_slot(block.facing(), 2) {
                None => UseResult::Pass,
                Some(slot) if block.on(&format!("slot_{slot}_occupied")) => SUCCESS,
                Some(_) => CONSUME,
            },
            "comparator" if by.may_build() => {
                let next = if block.get("mode") == "compare" {
                    "subtract"
                } else {
                    "compare"
                };
                level.set_block(pos, block.with("mode", next), 2);
                level.refresh_comparator(pos);
                SUCCESS
            }
            "repeater" if by.may_build() => {
                set(block.with_int("delay", block.int("delay") % 4 + 1), 3)
            }
            "composter" if block.int("level") == 8 => set(block.with("level", "0"), 3),
            "daylight_detector" => when(by.may_build()),
            _ if id.ends_with("_door") && id != "iron_door" => {
                set(block.with_on("open", !block.on("open")), 10)
            }
            _ if id.ends_with("_trapdoor") && id != "iron_trapdoor" => {
                set(block.with_on("open", !block.on("open")), 2)
            }
            _ if is_fence_gate(block) => {
                let ahead = horizontal_direction(by.look.y_rot_deg());
                let open = block.on("open");
                let gate = if !open && block.facing() == Some(ahead.opposite()) {
                    block.with_dir("facing", ahead)
                } else {
                    block
                };
                set(gate.with_on("open", !open), 10)
            }
            "flower_pot" => CONSUME,
            _ if id.starts_with("potted_") => {
                if let Some(pot) = level.default_of("flower_pot") {
                    level.set_block(pos, pot, 3);
                }
                let plant = id.trim_start_matches("potted_");
                let plant = match plant.strip_suffix("_bush") {
                    Some(azalea) if azalea.ends_with("azalea") => azalea,
                    _ => plant,
                };
                if let Ok(plant) = format!("minecraft:{plant}").parse::<ItemKind>() {
                    used.held = HeldAfter::Gains {
                        stack: Box::new(plant.into()),
                        unless_owned: false,
                    };
                }
                SUCCESS
            }
            "jukebox" => when(block.on("has_record")),
            "lectern" if block.on("has_book") => SUCCESS,
            "lectern" => CONSUME,
            "redstone_wire" if by.may_build() && (is_cross(block) || is_dot(block)) => {
                let turned = if is_cross(block) {
                    HORIZONTAL
                        .iter()
                        .fold(block, |wire, dir| wire.with(dir.name(), "none"))
                } else {
                    wire_cross(block)
                };
                let turned = level.wire_connections(turned, pos);
                if turned == block {
                    UseResult::Pass
                } else {
                    level.set_block(pos, turned, 3);
                    SUCCESS
                }
            }
            "respawn_anchor" if block.int("charges") > 0 => CONSUME,
            "sweet_berry_bush" if block.int("age") > 1 => SUCCESS,
            _ => UseResult::Pass,
        }
    }

    /// `BellBlock.isProperHit`.
    fn rings(&self, bell: Block) -> bool {
        let face = self.hit.face;
        let height = self.hit.hit_point.y - f64::from(self.pos().y);
        if !is_horizontal(face) || height > f64::from(0.8124_f32) {
            return false;
        }
        let along = bell.facing().is_some_and(|f| f.axis() == face.axis());
        match bell.get("attachment") {
            "floor" => along,
            "ceiling" => true,
            _ => !along,
        }
    }

    /// `ItemStack.useOn`.
    fn use_on(&self, level: &mut Level, stack: &ItemStackData, used: &mut BlockUse) -> UseResult {
        if !self.by.may_build() && !can_place_on(level, stack, self.pos()) {
            return UseResult::Pass;
        }
        self.item_use_on(level, stack, used)
    }

    /// `Item.useOn`, item by item.
    #[allow(clippy::too_many_lines)]
    fn item_use_on(
        &self,
        level: &mut Level,
        stack: &ItemStackData,
        used: &mut BlockUse,
    ) -> UseResult {
        let by = self.by;
        let BlockHitResult {
            block_pos: pos,
            face,
            ..
        } = self.hit;
        let beside = pos.relative(face);
        let block = level.block(pos);
        let id = block.id();
        let name = item_id(stack.kind);
        let item = name.as_str();
        let when = |success: bool| if success { SUCCESS } else { UseResult::Pass };
        let open_above = level.above(pos).is_air();
        let used_up = |fits: bool, otherwise: UseResult, used: &mut BlockUse| {
            if !fits {
                return otherwise;
            }
            used.held = by.uses_one();
            SUCCESS
        };
        match item {
            // `PlaceOnWaterBlockItem.useOn`.
            "lily_pad" | "frogspawn" => UseResult::Pass,
            "armor_stand" => {
                let at = PlaceContext::new(by, level, Some(stack), self.hit).pos;
                let feet = DVec3::new(
                    f64::from(at.x) + 0.5,
                    f64::from(at.y),
                    f64::from(at.z) + 0.5,
                );
                let half = DVec3::new(0.25, 0.0, 0.25);
                let stand = Aabb::new(
                    feet - half,
                    feet + half + DVec3::new(0.0, 1.975_f32.into(), 0.0),
                );
                let fits = face != Direction::Down
                    && is_clear_of_blocks(level, &stand, &CollisionContext::EMPTY)
                    && !by.touches_solid(&stand)
                    && !by.has_entities(&stand);
                used_up(fits, UseResult::Fail, used)
            }
            "bone_meal" => when(
                self.grows(level, block, pos)
                    || (block.is_sturdy(face) && {
                        let water = level.block(beside);
                        water.is("water") && water.is_full_water()
                    }),
            ),
            "brush" => {
                if item_use::brushes_block(by, level) {
                    used.starts_use = Some(200);
                }
                CONSUME
            }
            "compass" => {
                if id == "lodestone" {
                    used.held = self.tracks_lodestone(stack);
                }
                when(id == "lodestone")
            }
            "debug_stick" => SUCCESS,
            "end_crystal" => {
                let above = pos.relative(Direction::Up);
                let low = Aabb::block(above.x, above.y, above.z);
                let room = Aabb::new(low.min, low.max + DVec3::Y);
                let fits =
                    matches!(id, "obsidian" | "bedrock") && open_above && !by.has_entities(&room);
                used_up(fits, UseResult::Fail, used)
            }
            "ender_eye" => when(id == "end_portal_frame" && !block.on("eye")),
            "filled_map" => when(level.in_tag(block, "banners")),
            "firework_rocket" => when(!by.gliding),
            "flint_and_steel" => self.light(level, block, beside),
            "fire_charge" => {
                let lit = self.light(level, block, beside) == SUCCESS;
                used_up(lit, UseResult::Fail, used)
            }
            "honeycomb" => match waxed(level, block) {
                Some(waxed) => {
                    level.set_block(pos, waxed, 11);
                    used_up(true, UseResult::Pass, used)
                }
                None => UseResult::Pass,
            },
            "item_frame" | "glow_item_frame" | "painting" => {
                let hung = if item == "painting" {
                    self.hang_painting(level, stack)
                } else {
                    self.hang_frame(level, stack)
                };
                used_up(hung == SUCCESS, hung, used)
            }
            "potion" | "splash_potion" | "lingering_potion" => {
                let wets = face != Direction::Down
                    && level.in_tag(block, "convertable_to_mud")
                    && is_water_potion(stack);
                if let Some(mud) = level.default_of("mud").filter(|_| wets) {
                    level.set_block(pos, mud, 3);
                    used.held = by.turns_into(ItemKind::GlassBottle.into());
                }
                when(wets)
            }
            "shears" => {
                let head = growth(id).is_some_and(|growth| growth.head == id);
                if head && block.int("age") < 25 {
                    level.set_block(pos, block.with("age", "25"), 3);
                    SUCCESS
                } else {
                    UseResult::Pass
                }
            }
            _ if item.ends_with("_spawn_egg") => SUCCESS,
            _ if item == "minecart" || item.ends_with("_minecart") => {
                used_up(level.in_tag(block, "rails"), UseResult::Fail, used)
            }
            _ if ["_axe", "_hoe", "_shovel"]
                .iter()
                .any(|t| item.ends_with(t)) =>
            {
                // `playerHasBlockingItemUseIntent`, at first asked of axes.
                let shields = self.main_hand
                    && !by.sneaking
                    && (item.ends_with("_axe") || by.protocol >= V26_3)
                    && by.hands[1].is_some_and(|s| component::<BlocksAttacks>(s).is_some());
                if shields {
                    UseResult::Pass
                } else if item.ends_with("_axe") {
                    match axed(level, block) {
                        Some(new) => {
                            level.set_block(pos, new, 11);
                            SUCCESS
                        }
                        None => UseResult::Pass,
                    }
                } else {
                    self.turn_ground(level, block, item.ends_with("_hoe"))
                }
            }
            _ => {
                let placed = place(by, level, stack, self.hit);
                let edible = placed == UseResult::Fail && component::<Consumable>(stack).is_some();
                if edible {
                    let (result, starts) = item_use::use_by_components(by, stack, None, false);
                    used.starts_use = starts;
                    if result == CONSUME && starts.is_none() {
                        used.held = by.uses_one();
                    }
                    return result;
                }
                if placed == SUCCESS {
                    // `SolidBucketItem.useOn`.
                    used.held = match item {
                        "powder_snow_bucket" if !by.creative => {
                            HeldAfter::Becomes(Box::new(ItemKind::Bucket.into()))
                        }
                        _ => by.uses_one(),
                    };
                }
                placed
            }
        }
    }

    /// `HoeItem.useOn` and `ShovelItem.useOn`. Before 26.3 the server alone
    /// turns the ground over.
    fn turn_ground(&self, level: &mut Level, ground: Block, tills: bool) -> UseResult {
        let id = ground.id();
        let data_driven = self.by.protocol >= V26_3;
        let open = self.hit.face != Direction::Down && level.above(self.pos()).is_air();
        let turned = match id {
            "grass_block" | "dirt_path" | "dirt" if tills && open => "farmland",
            "coarse_dirt" if tills && open => "dirt",
            "rooted_dirt" if tills => "dirt",
            "grass_block" | "dirt" | "podzol" | "coarse_dirt" | "mycelium" | "rooted_dirt"
                if !tills && open =>
            {
                "dirt_path"
            }
            _ if !tills
                && !data_driven
                && self.hit.face != Direction::Down
                && id.ends_with("campfire")
                && ground.on("lit") =>
            {
                return SUCCESS;
            }
            _ => return UseResult::Pass,
        };
        if data_driven && let Some(turned) = level.default_of(turned) {
            level.set_block(self.pos(), turned, 11);
        }
        SUCCESS
    }

    /// `CompassItem.useOn`: one of the stack points to the lodestone.
    fn tracks_lodestone(&self, stack: &ItemStackData) -> HeldAfter {
        let BlockPos { x, y, z } = self.pos();
        let target = azalea_core::position::GlobalPos {
            dimension: self.by.dimension.into(),
            pos: azalea_core::position::BlockPos { x, y, z },
        };
        let compass = ItemStack::Present(ItemStackData {
            count: 1,
            ..stack.clone()
        })
        .with_component(LodestoneTracker {
            target: Some(target),
            tracked: true,
        });
        let ItemStack::Present(compass) = compass else {
            return HeldAfter::Same;
        };
        let compass = Box::new(compass);
        if self.by.creative {
            HeldAfter::Gains {
                stack: compass,
                unless_owned: false,
            }
        } else {
            HeldAfter::Becomes(compass)
        }
    }

    /// `FlintAndSteelItem.useOn` and `FireChargeItem`'s.
    fn light(&self, level: &mut Level, block: Block, beside: BlockPos) -> UseResult {
        let id = block.id();
        let lightable = level.in_tag(block, "campfires")
            || level.in_tag(block, "candles")
            || level.in_tag(block, "candle_cakes")
            || id.ends_with("candle_cake");
        if lightable && block.get("lit") == "false" && !block.on("waterlogged") {
            level.set_block(self.pos(), block.with_on("lit", true), 11);
            return SUCCESS;
        }
        let Some(fire) = level.fire_at(beside) else {
            return UseResult::Fail;
        };
        // `BaseFireBlock.canBePlacedAt`.
        let takes = level.block(beside).is_air()
            && (level.can_survive(fire, beside) || self.lights_portal(level, beside));
        if !takes {
            return UseResult::Fail;
        }
        level.set_block(beside, fire, 11);
        SUCCESS
    }

    /// `BaseFireBlock.isPortal`: a whole frame round `pos`, across the way
    /// the player faces.
    fn lights_portal(&self, level: &Level, pos: BlockPos) -> bool {
        matches!(
            self.by.dimension,
            "minecraft:overworld" | "minecraft:the_nether"
        ) && Direction::VALUES
            .into_iter()
            .any(|dir| level.beside(pos, dir).is("obsidian"))
            && {
                let across = counter_clockwise(horizontal_direction(self.by.look.y_rot_deg()));
                let [first, second] = if across.axis() == 0 {
                    [Direction::West, Direction::South]
                } else {
                    [Direction::South, Direction::West]
                };
                portal_fits(level, pos, first) || portal_fits(level, pos, second)
            }
    }

    /// `ItemFrameItem` in `HangingEntityItem.useOn`.
    fn hang_frame(&self, level: &Level, stack: &ItemStackData) -> UseResult {
        let face = self.hit.face;
        let pos = self.pos().relative(face);
        if !level.is_inside_build_height(pos) || !self.by.may_use_at(level, pos, face, stack) {
            return UseResult::Fail;
        }
        // `ItemFrame.survives`.
        let behind = level.block(self.pos());
        let held = behind.is_solid()
            || (is_horizontal(face) && matches!(behind.id(), "repeater" | "comparator"));
        let area = hanging_box(pos, face, 0.75);
        let clear =
            held && is_clear_of_blocks(
                level,
                &area,
                &CollisionContext::entity(area.min.y, false, false),
            ) && !self.by.entities.iter().any(|e| {
                e.is_hanging() && e.facing.is_none_or(|f| f == face) && e.aabb.intersects(&area)
            });
        if clear { SUCCESS } else { CONSUME }
    }

    /// `Painting.create`: there is room for some painting where there is
    /// room for one of a single block.
    fn hang_painting(&self, level: &Level, stack: &ItemStackData) -> UseResult {
        let face = self.hit.face;
        let pos = self.pos().relative(face);
        if !is_horizontal(face) || !self.by.may_use_at(level, pos, face, stack) {
            return UseResult::Fail;
        }
        let behind = level.block(self.pos());
        let area = hanging_box(pos, face, 1.0);
        let clear = (behind.is_solid() || matches!(behind.id(), "repeater" | "comparator"))
            && is_clear_of_blocks(
                level,
                &area,
                &CollisionContext::entity(area.min.y, false, false),
            )
            && !self.by.entities.iter().any(|e| {
                e.is_hanging()
                    && (e.kind == EntityKind::Painting || e.facing.is_none_or(|f| f == face))
                    && e.aabb.intersects(&area)
            });
        if clear { SUCCESS } else { CONSUME }
    }

    /// `BonemealableBlock.isValidBonemealTarget`, block by block.
    #[allow(clippy::too_many_lines)]
    fn grows(&self, level: &Level, block: Block, pos: BlockPos) -> bool {
        let above = level.above(pos);
        let below = level.below(pos);
        let id = block.id();
        // `hasSpreadableNeighbourPos`.
        let spreads = |plant: Block| {
            HORIZONTAL.into_iter().any(|dir| {
                let side = pos.relative(dir);
                level.block(side).is_air() && level.can_survive(plant, side)
            })
        };
        // The end of a run of `body` above or below, where it is a `head`
        // (`BlockUtil.getTopConnectedBlock`).
        let end_of = |body: &str, head: &str, dir: Direction| {
            let mut at = pos.relative(dir);
            while level.block(at).is(body) {
                at = at.relative(dir);
            }
            level.block(at).is(head).then_some(at)
        };
        let dripleaf_fits = |at: BlockPos| {
            let block = level.block(at);
            level.is_inside_build_height(at)
                && (block.is_air() || matches!(block.id(), "water" | "small_dripleaf"))
        };
        match id {
            "azalea" | "flowering_azalea" => above.data.fluid().kind == FluidKind::Empty,
            "bamboo_sapling" | "moss_block" | "pale_moss_block" | "grass_block"
            | "crimson_nylium" | "warped_nylium" => above.is_air(),
            "bamboo" => {
                let run = |dir: Direction| {
                    let mut at = pos;
                    (0..16)
                        .take_while(|_| {
                            at = at.relative(dir);
                            level.block(at).is("bamboo")
                        })
                        .count() as i32
                };
                let up = run(Direction::Up);
                let top = BlockPos {
                    y: pos.y + up,
                    ..pos
                };
                up + run(Direction::Down) + 1 < 16 && level.block(top).get("stage") != "1"
            }
            "big_dripleaf" => dripleaf_fits(pos.relative(Direction::Up)),
            "big_dripleaf_stem" => end_of(id, "big_dripleaf", Direction::Up)
                .is_some_and(|top| dripleaf_fits(top.relative(Direction::Up))),
            "bush" | "firefly_bush" => spreads(block),
            "short_dry_grass" | "pink_petals" | "wildflowers" | "brown_mushroom"
            | "red_mushroom" | "small_dripleaf" | "sunflower" | "lilac" | "rose_bush" | "peony" => {
                true
            }
            "tall_dry_grass" => level.default_of("short_dry_grass").is_some_and(spreads),
            "cave_vines" | "cave_vines_plant" => !block.on("berries"),
            "cocoa" => block.int("age") < 2,
            "wheat" | "carrots" | "potatoes" => block.int("age") < 7,
            "beetroots" => block.int("age") < 3,
            "torchflower_crop" => true,
            "pumpkin_stem" | "melon_stem" => block.int("age") != 7,
            "crimson_fungus" => below.is("crimson_nylium"),
            "warped_fungus" => below.is("warped_nylium"),
            "glow_lichen" => lichen_spreads(level, block, pos),
            "pale_hanging_moss" => {
                let mut tip = pos.relative(Direction::Down);
                while level.block(tip).is(id) {
                    tip = tip.relative(Direction::Down);
                }
                level.block(tip).is_air()
            }
            "mangrove_leaves" | "rooted_dirt" => below.is_air(),
            "mangrove_propagule" => !block.on("hanging") || block.int("age") != 4,
            "pale_moss_carpet" => block.on("bottom") && self.moss_climbs(level, block, pos),
            "netherrack" => {
                above.data.light_props().propagates_skylight_down
                    && (-1..=1).any(|x| {
                        (-1..=1).any(|y| {
                            (-1..=1).any(|z| {
                                let at = BlockPos {
                                    x: pos.x + x,
                                    y: pos.y + y,
                                    z: pos.z + z,
                                };
                                level.in_tag(level.block(at), "nylium")
                            })
                        })
                    })
            }
            "pitcher_crop" => {
                let (at, lower) = if block.get("half") == "lower" {
                    (pos, block)
                } else {
                    (pos.relative(Direction::Down), below)
                };
                let age = lower.int("age");
                let over = level.above(at);
                lower.is(id)
                    && lower.get("half") == "lower"
                    && age < 4
                    && level.raw_brightness(at) >= 8
                    && (age + 1 < 3 || over.is_air() || over.is(id))
            }
            "sea_pickle" => block.on("waterlogged") && level.in_tag(below, "coral_blocks"),
            "seagrass" => above.is("water"),
            "sweet_berry_bush" => block.int("age") < 3,
            "short_grass" | "grass" | "fern" => {
                let tall = if id == "fern" {
                    "large_fern"
                } else {
                    "tall_grass"
                };
                above.is_air()
                    && level
                        .default_of(tall)
                        .is_some_and(|tall| level.can_survive(tall, pos))
            }
            _ if id.ends_with("_sapling") && !id.starts_with("potted_") => true,
            _ => growth(id).is_some_and(|growth| {
                let tip = if id == growth.head {
                    Some(pos)
                } else {
                    end_of(growth.body, growth.head, growth.dir)
                };
                tip.is_some_and(|tip| {
                    let next = level.beside(tip, growth.dir);
                    if growth.head == "kelp" {
                        next.is("water")
                    } else {
                        next.is_air()
                    }
                })
            }),
        }
    }

    /// `MossyCarpetBlock.createTopperWithSideChance` with every side let in.
    fn moss_climbs(&self, level: &Level, carpet: Block, pos: BlockPos) -> bool {
        let up = pos.relative(Direction::Up);
        let above = level.block(up);
        let own = above.same_block(carpet);
        if (own && above.on("bottom")) || (!own && !above.data.replaceable()) {
            return false;
        }
        let topper = level
            .default_of(carpet.id())
            .map(|carpet| level.updated_moss_carpet(carpet.with_on("bottom", false), up, true));
        topper.is_some_and(|topper| {
            topper != above
                && HORIZONTAL
                    .iter()
                    .any(|dir| topper.get(dir.name()) != "none")
        })
    }
}

/// `CakeBlock.eat`, for a player that can.
fn eat_cake(level: &mut Level, pos: BlockPos, cake: Block) -> UseResult {
    let bites = cake.int("bites");
    let left = if bites < 6 {
        cake.with_int("bites", bites + 1)
    } else {
        level.air()
    };
    level.set_block(pos, left, 3);
    SUCCESS
}

/// `CauldronInteraction`: `None` where the held item does nothing here. The
/// client changes no block of it.
fn fill_cauldron(
    level: &Level,
    cauldron: Block,
    pos: BlockPos,
    stack: &ItemStackData,
) -> Option<UseResult> {
    let name = item_id(stack.kind);
    let kind = cauldron.id();
    let full = cauldron.int("level") == 3;
    let done = |able: bool| able.then_some(SUCCESS);
    match name.as_str() {
        "water_bucket" => Some(SUCCESS),
        // Under water both are refused, and the click is spent.
        "lava_bucket" | "powder_snow_bucket" => Some(if level.above(pos).is_water() {
            CONSUME
        } else {
            SUCCESS
        }),
        "bucket" => match kind {
            "lava_cauldron" => Some(SUCCESS),
            "water_cauldron" | "powder_snow_cauldron" => done(full),
            _ => None,
        },
        "potion" => match kind {
            "cauldron" => done(is_water_potion(stack)),
            "water_cauldron" => done(!full && is_water_potion(stack)),
            _ => None,
        },
        _ if kind != "water_cauldron" => None,
        "glass_bottle" => Some(SUCCESS),
        "leather_helmet"
        | "leather_chestplate"
        | "leather_leggings"
        | "leather_boots"
        | "leather_horse_armor"
        | "wolf_armor" => done(is_dyed(stack)),
        name if name.ends_with("_banner") => {
            done(component::<BannerPatterns>(stack).is_some_and(|b| !b.patterns.is_empty()))
        }
        name if name.ends_with("_shulker_box") => Some(SUCCESS),
        _ => None,
    }
}

/// `HoneycombItem.WAXABLES`: every copper block has its waxed twin.
fn waxed(level: &Level, block: Block) -> Option<Block> {
    let waxed = level.default_of(&format!("waxed_{}", block.id()))?;
    Some(waxed.with_properties_of(block))
}

/// `AxeItem.evaluateNewBlockState`: stripped, scraped, or its wax off.
fn axed(level: &Level, block: Block) -> Option<Block> {
    let id = block.id();
    let younger = || {
        let young = if let Some(copper) = id.strip_prefix("oxidized_") {
            format!("weathered_{copper}")
        } else if let Some(copper) = id.strip_prefix("weathered_") {
            format!("exposed_{copper}")
        } else {
            match id.strip_prefix("exposed_")? {
                "copper" => "copper_block".to_owned(),
                copper => copper.to_owned(),
            }
        };
        level.default_of(&young)
    };
    level
        .default_of(&format!("stripped_{id}"))
        .or_else(younger)
        .or_else(|| level.default_of(id.strip_prefix("waxed_")?))
        .map(|new| new.with_properties_of(block))
}

/// `HangingEntity`'s box against the wall behind `pos`, `size` across.
fn hanging_box(pos: BlockPos, face: Direction, size: f64) -> Aabb {
    let [x, y, z] = face.offset().map(f64::from);
    let out = DVec3::new(x, y, z);
    let centre =
        DVec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)) + 0.5 - out * 0.46875;
    let half = DVec3::splat(size / 2.0) * (DVec3::ONE - out.abs()) + out.abs() * 0.03125;
    Aabb::new(centre - half, centre + half)
}

/// `PortalShape.findEmptyPortalShape` with `right` to one side of `pos`:
/// an obsidian frame with nothing but air and fire in it.
fn portal_fits(level: &Level, pos: BlockPos, right: Direction) -> bool {
    /// `MAX_WIDTH` and `MAX_HEIGHT`.
    const MAX: i32 = 21;
    let empty = |at: BlockPos| {
        let block = level.block(at);
        block.is_air() || level.in_tag(block, "fire") || block.is("nether_portal")
    };
    let frame = |at: BlockPos| level.block(at).is("obsidian");
    let along = |at: BlockPos, dir: Direction, by: i32| {
        let [x, y, z] = dir.offset();
        BlockPos {
            x: at.x + x * by,
            y: at.y + y * by,
            z: at.z + z * by,
        }
    };
    // `getDistanceUntilEdgeAboveFrame`.
    let to_edge = |from: BlockPos, dir: Direction| {
        for i in 0..=MAX {
            let at = along(from, dir, i);
            if !empty(at) {
                return if frame(at) { i } else { 0 };
            }
            if !frame(at.relative(Direction::Down)) {
                break;
            }
        }
        0
    };
    // `calculateBottomLeft`.
    let lowest = (pos.y - MAX).max(level.chunks.min_y());
    let mut floor = pos;
    while floor.y > lowest && empty(floor.relative(Direction::Down)) {
        floor = floor.relative(Direction::Down);
    }
    let left = to_edge(floor, right.opposite()) - 1;
    if left < 0 {
        return false;
    }
    let corner = along(floor, right.opposite(), left);
    let width = to_edge(corner, right);
    if !(2..=MAX).contains(&width) {
        return false;
    }
    // `getDistanceUntilTop`, with no portal already in it.
    let mut height = 0;
    while height < MAX {
        let row = along(corner, Direction::Up, height);
        if !frame(along(row, right, -1)) || !frame(along(row, right, width)) {
            break;
        }
        let cells = (0..width).map(|i| along(row, right, i));
        if !cells.clone().all(empty) {
            break;
        }
        if cells.clone().any(|at| level.block(at).is("nether_portal")) {
            return false;
        }
        height += 1;
    }
    let top = along(corner, Direction::Up, height);
    (3..=MAX).contains(&height) && (0..width).all(|i| frame(along(top, right, i)))
}

/// `GlowLichenBlock.isValidBonemealTarget`: a face it has can spread to one
/// beside it, on this block or round the corner (`MultifaceSpreader`).
fn lichen_spreads(level: &Level, lichen: Block, pos: BlockPos) -> bool {
    // `DefaultSpreaderConfig.canSpreadInto`.
    let takes = |at: BlockPos, face: Direction| {
        let block = level.block(at);
        let own = block.same_block(lichen);
        (block.is_air() || own || (block.is("water") && block.is_water_source()))
            && !(own && block.on(face.name()))
            && level.beside(at, face).attaches(face.opposite())
    };
    has_face(lichen)
        && Direction::VALUES
            .into_iter()
            .filter(|from| lichen.on(from.name()))
            .any(|from| {
                Direction::VALUES
                    .into_iter()
                    .filter(|to| to.axis() != from.axis() && !lichen.on(to.name()))
                    .any(|to| {
                        let side = pos.relative(to);
                        takes(pos, to)
                            || takes(side, from)
                            || takes(side.relative(from), to.opposite())
                    })
            })
}

/// `ComposterBlock.COMPOSTABLES`.
fn is_compostable(item: &str) -> bool {
    let ends = |suffixes: &[&str]| suffixes.iter().any(|s| item.ends_with(s));
    ends(&[
        "_leaves",
        "_sapling",
        "_tulip",
        "_eyeblossom",
        "_roots",
        "mushroom",
        "mushroom_block",
    ]) || matches!(
        item,
        "allium"
            | "apple"
            | "azalea"
            | "azure_bluet"
            | "baked_potato"
            | "beetroot"
            | "beetroot_seeds"
            | "big_dripleaf"
            | "blue_orchid"
            | "bread"
            | "bush"
            | "cactus"
            | "cactus_flower"
            | "cake"
            | "carrot"
            | "carved_pumpkin"
            | "cocoa_beans"
            | "cookie"
            | "cornflower"
            | "crimson_fungus"
            | "dandelion"
            | "dried_kelp"
            | "dried_kelp_block"
            | "fern"
            | "firefly_bush"
            | "flowering_azalea"
            | "glow_berries"
            | "glow_lichen"
            | "golden_dandelion"
            | "grass"
            | "hay_block"
            | "kelp"
            | "large_fern"
            | "leaf_litter"
            | "lilac"
            | "lily_of_the_valley"
            | "lily_pad"
            | "mangrove_propagule"
            | "melon"
            | "melon_seeds"
            | "melon_slice"
            | "moss_block"
            | "moss_carpet"
            | "mushroom_stem"
            | "nether_sprouts"
            | "nether_wart"
            | "nether_wart_block"
            | "oxeye_daisy"
            | "pale_hanging_moss"
            | "pale_moss_block"
            | "pale_moss_carpet"
            | "peony"
            | "pink_petals"
            | "pitcher_plant"
            | "pitcher_pod"
            | "poppy"
            | "potato"
            | "pumpkin"
            | "pumpkin_pie"
            | "pumpkin_seeds"
            | "rose_bush"
            | "sea_pickle"
            | "seagrass"
            | "short_dry_grass"
            | "short_grass"
            | "shroomlight"
            | "small_dripleaf"
            | "spore_blossom"
            | "sugar_cane"
            | "sunflower"
            | "sweet_berries"
            | "tall_dry_grass"
            | "tall_grass"
            | "torchflower"
            | "torchflower_seeds"
            | "twisting_vines"
            | "vine"
            | "warped_fungus"
            | "warped_wart_block"
            | "weeping_vines"
            | "wheat"
            | "wheat_seeds"
            | "wildflowers"
            | "wither_rose"
    )
}
