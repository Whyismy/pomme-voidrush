use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use azalea_block::BlockState;
use azalea_core::registry_holder::RegistryHolder;
use azalea_core::registry_holder::components::{PreventArmorChange, TridentSpinAttackStrength};
use azalea_core::registry_holder::value::ValueEffect;
use azalea_inventory::components::{
    self, AttackRange, BlocksAttacks, ChargedProjectiles, Consumable, Equippable, ItemUseAnimation,
    KineticWeapon, MinimumAttackCharge, PiercingWeapon, UseEffects,
};
use azalea_inventory::default_components::DefaultableComponent;
use azalea_inventory::{ItemStack, ItemStackData};
use azalea_protocol::packets::game::ServerboundGamePacket;
pub use azalea_protocol::packets::game::s_interact::InteractionHand;
use azalea_protocol::packets::game::s_player_action::{Action, ServerboundPlayerAction};
use azalea_protocol::packets::game::s_set_carried_item::ServerboundSetCarriedItem;
use azalea_protocol::packets::game::s_use_item::ServerboundUseItem;
use azalea_protocol::packets::game::s_use_item_on::{BlockHit, ServerboundUseItemOn};
use azalea_registry::builtin::{EntityKind, ItemKind};
use azalea_registry::{DataRegistry, HolderSet};
use glam::DVec3;
use pomme_protocol::wire;

use crate::app::input::{self, InputState};
use crate::attribute::{AttributeKind, AttributeMap};
use crate::audio::{AudioEngine, CATEGORY_BLOCKS, CATEGORY_PLAYERS, SoundRef};
use crate::entity::components::{LookDirection, Position};
use crate::entity::{EntityStore, LivingEntity, living_entity_aabb};
use crate::mob_effect::{ActiveMobEffects, MINING_FATIGUE};
use crate::net::sender::{EntityClick, PacketSender};
use crate::particle::ParticleStore;
use crate::physics::aabb::{self, Aabb, Axis, Face};
use crate::physics::block_shape::{self, LocalBox};
use crate::player::block_use::{BlockClick, Clicker, NearEntity, use_block};
use crate::player::cooldowns::{ItemCooldowns, cooldown_group};
use crate::player::entity_use::{EntityUse, Thing, UseResult};
use crate::player::inventory::{Inventory, item_resource_name};
use crate::player::item_use::{ItemClick, instrument_ticks, use_item};
use crate::position::BlockPos;
use crate::recipe::ItemTags;
use crate::renderer::entity_model::spear::KineticTimings;
use crate::renderer::pipelines::held_item::{HandRenderSelection, UseAnim};
use crate::tool::{LegacyMiningEnchantments, stack_tool, sword_instantly_mines_legacy};
use crate::world::block::block_registry::BlockRegistry;
use crate::world::block::model::Direction;
use crate::world::block::render_assets::BlockRenderView;
use crate::world::block::sound::block_sounds_for_id;
use crate::world::block::{BlockStateTable, FluidKind};
use crate::world::chunk::ChunkStore;

const DESTROY_COOLDOWN: u32 = 5;
/// `Minecraft.missTime` while a screen is up.
const SCREEN_MISS_TIME: u32 = 10000;
const MISS_COOLDOWN: u32 = 10;
const USE_DELAY: u32 = 4;
const SWING_DURATION: i32 = 6;
/// Vanilla `Consumable`: no bite effects during the first ~22% of the use,
/// then a burst every 4 ticks.
const CONSUME_EFFECTS_START_FRACTION: f32 = 0.21875;
const CONSUME_EFFECTS_INTERVAL: i32 = 4;

/// Handles the predicted-break effects need (vanilla level event 2001 spawns
/// break particles alongside the sound).
pub struct BreakEffects<'a> {
    pub particles: &'a mut ParticleStore,
    pub registry: BlockRenderView<'a>,
    pub biome_climate: &'a HashMap<u32, crate::renderer::chunk::mesher::BiomeClimate>,
}

#[derive(Debug, Clone, Copy)]
pub struct BlockHitResult {
    pub block_pos: BlockPos,
    pub face: Direction,
    pub hit_point: DVec3,
    /// The ray began inside the block's shape.
    pub inside: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct EntityHitResult {
    pub entity_id: i32,
    pub location: DVec3,
    pub entity_pos: DVec3,
    /// What it is, if not something living.
    pub thing: Option<Thing>,
    /// `Entity.hurtClient`: the client itself takes a hit on it as landed,
    /// as only another player and what has no health do.
    pub lands: bool,
    /// How far its box is from the eye.
    pub distance: f64,
}

#[derive(Debug, Clone, Copy)]
pub enum HitResult {
    Block(BlockHitResult),
    Entity(EntityHitResult),
}

/// Vanilla `InteractionHand.values()`, the order `startUseItem` tries them.
pub const HANDS: [InteractionHand; 2] = [InteractionHand::MainHand, InteractionHand::OffHand];

/// What a right click changes at once, and what of the world and the player
/// its outcome depends on.
pub struct UseWorld<'a> {
    pub inventory: &'a mut Inventory,
    pub cooldowns: &'a mut ItemCooldowns,
    pub registries: &'a RegistryHolder,
    pub item_tags: &'a ItemTags,
    /// `RecipePropertySet.CAMPFIRE_INPUT`.
    pub campfire_inputs: HashSet<u32>,
    pub entities: Vec<NearEntity>,
    pub dimension: &'a str,
    pub creaking_active: bool,
    pub water_evaporates: bool,
    pub adventure: bool,
    pub gliding: bool,
    pub climbing: bool,
    /// `isInWaterOrRain`.
    pub wet: bool,
    pub food: u32,
    /// [`super::LocalPlayer::view_dir`].
    pub view: LookDirection,
}

/// The clicks a tick has to answer, and the player's state as of the last
/// one, which is what vanilla goes by when it answers them.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClickKeys {
    pub attacks: u32,
    pub uses: u32,
    pub sneaking: bool,
    pub sprinting: bool,
    pub spectator: bool,
    /// Whether what the player aims at is inside the world border.
    pub in_border: bool,
    /// Whether the game mode lets the player dig what they aim at
    /// ([`block_action_restricted`]).
    pub may_dig: bool,
    /// Whether a key has just opened a screen, which lets go of the mouse in
    /// the middle of `Minecraft.handleKeybinds`.
    pub opened_screen: bool,
}

/// Vanilla `Player.blockActionRestricted`: a spectator digs nothing, and in
/// adventure mode only what the held item's `can_break` names.
pub fn block_action_restricted(
    game_mode: u8,
    held: Option<&ItemStackData>,
    state: BlockState,
    registry: &BlockRegistry,
) -> bool {
    match game_mode {
        3 => true,
        2 => !held
            .and_then(stack_component::<components::CanBreak>)
            .is_some_and(|can_break| {
                let predicates = &can_break.predicate.predicates;
                predicates.iter().any(|p| block_matches(p, state, registry))
            }),
        _ => false,
    }
}

/// Vanilla `BlockPredicate.matches` of a block in the world.
// TODO: a predicate over a block entity's data never matches.
fn block_matches(
    predicate: &components::BlockPredicate,
    state: BlockState,
    registry: &BlockRegistry,
) -> bool {
    let data = registry.block_state_data(state);
    let is_one = match &predicate.blocks {
        None => true,
        Some(HolderSet::Named { key, .. }) => registry.tags().contains(&key.to_string(), data.id()),
        Some(HolderSet::Direct { contents }) => contents
            .iter()
            .any(|kind| kind.to_str().trim_start_matches("minecraft:") == data.id()),
    };
    let has_properties = predicate.properties.iter().flatten().all(|matcher| {
        let Some(value) = data.properties().get(&matcher.name) else {
            return false;
        };
        match &matcher.value_matcher {
            components::BlockStateValueMatcher::Exact { value: wanted } => value == wanted,
            components::BlockStateValueMatcher::Range { min, max } => {
                let number = |s: &str| s.parse::<i32>().ok();
                let bound = |bound: &Option<String>, fits: fn(i32, i32) -> bool| {
                    bound.as_deref().is_none_or(|bound| {
                        matches!((number(value), number(bound)), (Some(v), Some(b)) if fits(v, b))
                    })
                };
                bound(min, |v, b| v >= b) && bound(max, |v, b| v <= b)
            }
        }
    });
    is_one && has_properties && predicate.nbt.is_none()
}

/// What a hand's swappable equippable would swap with, vanilla
/// `Equippable.swapWithEquipmentSlot`'s worn stack.
#[derive(Debug, Clone, Copy, Default)]
pub struct Worn<'a> {
    pub stack: Option<&'a ItemStackData>,
    /// Held by a `prevent_armor_change` enchantment outside creative.
    pub locked: bool,
}

/// Last server-known state for a locally-predicted block change, matching
/// vanilla `BlockStatePredictionHandler.ServerVerifiedState`.
struct ServerVerifiedState {
    seq: u32,
    state: BlockState,
    player_pos: DVec3,
}

/// An in-progress item use (eating/drinking), vanilla
/// `LivingEntity.useItem` + `useItemRemaining` plus the `Consumable`
/// component data resolved at start.
struct ActiveUse {
    /// Vanilla `LocalPlayer.usingItemHand`.
    hand: InteractionHand,
    kind: ItemKind,
    anim: ItemUseAnimation,
    /// Bundle entries left to drop, predicted like vanilla's local
    /// `removeOne`; `None` unless using a bundle.
    bundle: Option<usize>,
    sound: SoundRef,
    has_particles: bool,
    /// Atlas key for the crumb particles, e.g. `item/cooked_beef`.
    texture: String,
    use_effects: UseEffects,
    duration: i32,
    /// Counts down from `duration`; vanilla lets it run negative until the
    /// server completes the use.
    remaining: i32,
    /// A use that's held and let go (a bow drawn, a shield raised), with no
    /// consume sounds or crumbs.
    held: bool,
    /// A spear's charge: its `kinetic_weapon`'s timings.
    kinetic: Option<KineticTimings>,
}

impl ActiveUse {
    /// `stack` in use for `duration` ticks.
    fn new(hand: InteractionHand, stack: &ItemStackData, duration: i32) -> Self {
        let bundle = crate::ui::bundle::is_bundle(stack)
            .then(|| crate::ui::bundle::contents(stack).map_or(0, |c| c.items.len()));
        let held = held_animation(stack);
        let consumable =
            stack_component::<Consumable>(stack).filter(|_| held.is_none() && bundle.is_none());
        let consumed = consumable.is_some() || bundle.is_some();
        Self {
            hand,
            kind: stack.kind,
            // A bundle's BUNDLE animation is the plain swing pose, which
            // `None` already draws.
            anim: match &consumable {
                Some(consumable) => consumable.animation,
                None => held.unwrap_or(ItemUseAnimation::None),
            },
            sound: match &consumable {
                Some(consumable) => SoundRef::resolve(&consumable.sound),
                None if bundle.is_some() => SoundRef::event("item.bundle.drop_contents"),
                None => SoundRef::event("intentionally_empty"),
            },
            has_particles: consumable.is_some_and(|c| c.has_consume_particles),
            bundle,
            texture: format!("item/{}", item_resource_name(stack.kind)),
            use_effects: stack_component::<UseEffects>(stack).unwrap_or_default(),
            duration,
            remaining: duration,
            held: !consumed,
            kinetic: kinetic_weapon(stack).as_ref().map(KineticTimings::from),
        }
    }
}

pub struct InteractionState {
    pub target: Option<HitResult>,
    /// Whether the target is within the active item's `attack_range`
    /// (`AttackRange.isInRange`); true for an item that has none.
    pub target_in_attack_range: bool,
    /// Ticks since a spear's charge last landed (vanilla
    /// `LivingEntity.lastKineticHitFeedbackTime`).
    kinetic_hit_ticks: Option<u32>,
    /// Whether the main hand's item, then the off hand's, is on cooldown
    /// (`ItemCooldowns.isOnCooldown`), as of this tick.
    pub on_cooldown: [bool; 2],
    /// Vanilla `LocalPlayer.isHandsBusy`: rowing a boat, which neither
    /// attacks nor uses anything.
    pub hands_busy: bool,
    seq: u32,
    carried_slot: u8,
    /// The hotbar slot the player is on, which the server hears of at its
    /// next use.
    selected_slot: u8,
    /// A use the player just let go of: the hand and how long it lasted.
    released: Option<(InteractionHand, i32)>,
    last_teleport_seq: u32,
    pending_predictions: HashMap<BlockPos, ServerVerifiedState>,
    is_destroying: bool,
    /// The face the server knows the dug block is dug from.
    destroy_direction: Option<Direction>,
    destroy_pos: BlockPos,
    /// Held stack captured when the break started, vanilla `destroyingItem`;
    /// a mid-mine change of item or components restarts the break.
    destroying_item: Option<ItemStackData>,
    destroy_progress: f32,
    destroy_ticks: f32,
    destroy_delay: u32,
    miss_time: u32,
    /// `Player.causeExtraKnockback`: a hit just landed that breaks the
    /// attacker's run.
    attack_slows: bool,
    use_delay: u32,
    /// A book and quill was just used in this hand: the client opens it to
    /// write in (`WritableBookItem.use`), which the frame takes up.
    pub open_book_edit: Option<InteractionHand>,
    /// Vanilla `Player.canUseGameMasterBlocks`: an operator in creative
    /// mode, as the frame last found it.
    pub game_master: bool,
    /// A game master just used a block that has a screen of its own (a
    /// command block, say): the frame opens it.
    pub open_block_screen: Option<BlockPos>,
    using_item: Option<ActiveUse>,
    swinging: bool,
    swinging_arm: InteractionHand,
    swing_time: i32,
    attack_anim: f32,
    o_attack_anim: f32,
    /// The held item's swing length in ticks (vanilla
    /// `getCurrentSwingDuration`, its `swing_animation`; a spear's is slow).
    swing_duration: i32,
    /// Vanilla `Player.attackStrengthTicker`. The companion `itemSwapTicker`
    /// (hand-raise animation) is not tracked.
    attack_strength_ticker: u32,
    /// `Player.itemSwapTicker`: as the attack strength's, but a spear's jab
    /// leaves it running.
    item_swap_ticker: u32,
    /// Vanilla `Player.lastItemInMainHand`; `None` is the empty hand.
    last_item_in_main_hand: Option<ItemStackData>,
}

impl InteractionState {
    pub fn new() -> Self {
        Self {
            target: None,
            target_in_attack_range: true,
            kinetic_hit_ticks: None,
            on_cooldown: [false; 2],
            hands_busy: false,
            seq: 0,
            // Vanilla `MultiPlayerGameMode.carriedIndex` starts at 0, the slot
            // a fresh inventory selects, so a join sends nothing until it
            // changes.
            carried_slot: 0,
            selected_slot: 0,
            released: None,
            last_teleport_seq: 0,
            pending_predictions: HashMap::new(),
            is_destroying: false,
            destroy_direction: None,
            destroy_pos: BlockPos {
                x: -1,
                y: -1,
                z: -1,
            },
            destroying_item: None,
            destroy_progress: 0.0,
            destroy_ticks: 0.0,
            destroy_delay: 0,
            miss_time: 0,
            attack_slows: false,
            use_delay: 0,
            open_book_edit: None,
            game_master: false,
            open_block_screen: None,
            using_item: None,
            swinging: false,
            swinging_arm: InteractionHand::MainHand,
            swing_time: 0,
            attack_anim: 0.0,
            o_attack_anim: 0.0,
            swing_duration: SWING_DURATION,
            attack_strength_ticker: 0,
            item_swap_ticker: 0,
            last_item_in_main_hand: None,
        }
    }

    /// Vanilla `retainKnownServerState`: an existing entry only gets its
    /// sequence bumped, since its stored state is already the server's.
    fn retain_known_server_state(&mut self, pos: BlockPos, state: BlockState, player_pos: DVec3) {
        self.pending_predictions
            .entry(pos)
            .and_modify(|v| v.seq = self.seq)
            .or_insert(ServerVerifiedState {
                seq: self.seq,
                state,
                player_pos,
            });
    }

    /// Vanilla `updateKnownServerState`: a server block update for a predicted
    /// position only refreshes the stored state. Returns true if absorbed, in
    /// which case the caller must not apply the update to the world.
    pub fn update_known_server_state(&mut self, pos: &BlockPos, state: BlockState) -> bool {
        if let Some(v) = self.pending_predictions.get_mut(pos) {
            v.state = state;
            true
        } else {
            false
        }
    }

    /// A new `ClientLevel` predicts afresh: its sequence starts over.
    pub fn enter_level(&mut self) {
        self.seq = 0;
        self.last_teleport_seq = 0;
        self.pending_predictions.clear();
    }

    pub fn on_teleport(&mut self, sender: &PacketSender) {
        let protocol = crate::version::session_protocol();
        // `BlockStatePredictionHandler.onTeleport` came with 26.1.
        if protocol >= 775 {
            self.last_teleport_seq = self.seq;
        }
        // 26.3's `handleMovePlayer` also gives up the block being dug.
        if protocol >= 777 {
            self.stop_destroying(sender);
        }
    }

    /// Applies a predicted break locally: remembers the server state for
    /// rollback, clears the block, and plays the break effects.
    #[allow(clippy::too_many_arguments)]
    fn predict_destroy(
        &mut self,
        block_registry: &BlockRegistry,
        pos: BlockPos,
        state: BlockState,
        player_pos: DVec3,
        chunks: &ChunkStore,
        audio: &AudioEngine,
        effects: &mut BreakEffects,
        dirty_chunks: &mut Vec<BlockPos>,
    ) {
        let data = block_registry.block_state_data(state);
        if !self.game_master && crate::ui::game_master::is_game_master_block(data.id()) {
            return;
        }
        self.retain_known_server_state(pos, state, player_pos);
        // `FluidState.createLegacyBlock`: the water a block stood in stays.
        let fluid = data.fluid();
        let table = block_registry.block_state_table();
        let left = if fluid.kind == FluidKind::Water && fluid.amount == 8 {
            table.first_state_of("water").unwrap_or(BlockState::AIR)
        } else {
            BlockState::AIR
        };
        chunks.set_block_state(pos.x, pos.y, pos.z, left, table);
        mark_dirty(&pos, dirty_chunks);
        play_break_sound_for_id(audio, data.id(), pos);
        effects.particles.add_destroy_block_effect(
            pos,
            state,
            effects.registry,
            chunks,
            effects.biome_climate,
        );
    }

    /// Vanilla `endPredictionsUpTo` + `ClientLevel.syncBlockState`: resolves
    /// every prediction up to `seq` to the server-verified state, so rejected
    /// breaks pop back instead of desyncing the world. Returns the position to
    /// snap the player back to when a restored block overlaps them.
    pub fn acknowledge(
        &mut self,
        block_state_table: BlockStateTable,
        seq: u32,
        chunks: &ChunkStore,
        player: Aabb,
        dirty_chunks: &mut Vec<BlockPos>,
    ) -> Option<DVec3> {
        let snap_allowed = self.last_teleport_seq < seq;
        // Keep the lowest block pos among overlapping reverts so the chosen snap
        // is deterministic (HashMap iteration order is not).
        let mut snap_to: Option<((i32, i32, i32), DVec3)> = None;
        self.pending_predictions.retain(|pos, verified| {
            if verified.seq > seq {
                return true;
            }
            let current = chunks.get_block_state(pos.x, pos.y, pos.z);
            if current != verified.state {
                tracing::debug!(
                    "Server did not confirm block change at {pos:?}, reverting to {:?}",
                    verified.state
                );
                chunks.set_block_state(pos.x, pos.y, pos.z, verified.state, block_state_table);
                mark_dirty(pos, dirty_chunks);
                // Full-cube collision, as the engine has no per-shape voxels.
                if snap_allowed
                    && block_state_table
                        .block_state_data(verified.state)
                        .has_collision()
                {
                    let block = Aabb::block(pos.x, pos.y, pos.z);
                    let key = (pos.x, pos.y, pos.z);
                    if block.intersects(&player) && snap_to.is_none_or(|(best, _)| key < best) {
                        snap_to = Some((key, verified.player_pos));
                    }
                }
            }
            false
        });
        snap_to.map(|(_, pos)| pos)
    }

    pub fn destroy_stage(&self) -> Option<(BlockPos, u32)> {
        if !self.is_destroying || self.destroy_progress <= 0.0 {
            return None;
        }
        let stage = (self.destroy_progress * 10.0) as u32;
        Some((self.destroy_pos, stage.min(9)))
    }

    /// Vanilla `ItemInHandRenderer`'s attack value: `getAttackAnim` for the
    /// swinging arm's hand, 0 for the other.
    /// The hand whose item is in use (vanilla `getUsedItemHand`).
    /// Vanilla `Player.isScoping`: looking through a spyglass.
    pub fn is_scoping(&self) -> bool {
        self.using_item
            .as_ref()
            .is_some_and(|active| active.kind == ItemKind::Spyglass)
    }

    /// The item in use, where one is (vanilla `getUseItem`).
    pub fn using_kind(&self) -> Option<ItemKind> {
        self.using_item.as_ref().map(|active| active.kind)
    }

    pub fn using_hand(&self) -> Option<InteractionHand> {
        self.using_item.as_ref().map(|active| active.hand)
    }

    /// Vanilla `getTicksUsingItem(partialTicks)`: how long the item in use
    /// has been, or 0 when nothing is.
    pub fn ticks_using(&self, partial_tick: f32) -> f32 {
        self.using_item.as_ref().map_or(0.0, |active| {
            (active.duration - active.remaining) as f32 + partial_tick
        })
    }

    /// Whether the item in use blocks (`ArmPose.BLOCK`: a raised shield).
    pub fn blocking(&self) -> bool {
        self.using_item
            .as_ref()
            .is_some_and(|active| active.held && active.anim == ItemUseAnimation::BlockKind)
    }

    /// Vanilla `LivingEntity.attackAnim`: above 0 while an arm swings.
    pub fn attack_anim(&self) -> f32 {
        self.attack_anim
    }

    pub fn swing_progress(&self, hand: InteractionHand, partial_tick: f32) -> f32 {
        if hand != self.swinging_arm {
            return 0.0;
        }
        let mut diff = self.attack_anim - self.o_attack_anim;
        if diff < 0.0 {
            diff += 1.0;
        }
        self.o_attack_anim + diff * partial_tick
    }

    pub(crate) fn start_swing(&mut self, hand: InteractionHand) {
        if !self.swinging || self.swing_time >= self.swing_duration / 2 || self.swing_time < 0 {
            self.swing_time = -1;
            self.swinging = true;
            self.swinging_arm = hand;
        }
    }

    /// An attack or mining swing, always reported to the server.
    fn swing(&mut self, sender: &PacketSender) {
        self.start_swing(InteractionHand::MainHand);
        send_swing(sender, InteractionHand::MainHand);
    }

    /// A swing from using an item or entity, or one the server started; see
    /// [`send_use_swing`].
    pub(crate) fn swing_use(&mut self, sender: &PacketSender, hand: InteractionHand) {
        self.start_swing(hand);
        send_use_swing(sender, hand);
    }

    fn update_swing(&mut self) {
        self.o_attack_anim = self.attack_anim;
        if self.swinging {
            self.swing_time += 1;
            if self.swing_time >= self.swing_duration {
                self.swing_time = 0;
                self.swinging = false;
            }
        } else {
            self.swing_time = 0;
        }
        self.attack_anim = self.swing_time as f32 / self.swing_duration as f32;
    }

    /// Ports vanilla `LocalPlayer.pick`: block raycast first, entity ray
    /// truncated at the block hit, the entity wins only if strictly closer.
    /// An entity hit beyond entity reach is a miss, not a block fallback.
    /// The active item's own `attack_range` (a spear's) is tried first, as
    /// `LocalPlayer.raycastHitResult` does, the way the `head` faces;
    /// `movement` is the player's velocity, which carries that reach further
    /// ahead.
    #[allow(clippy::too_many_arguments)]
    pub fn update_target(
        &mut self,
        block_registry: &BlockRegistry,
        eye_pos: Position,
        view: LookDirection,
        head: LookDirection,
        chunks: &ChunkStore,
        entities: &EntityStore,
        pickables: &Pickables,
        attributes: &AttributeMap,
        creative: bool,
        held_item: Option<&str>,
        attack_range: Option<&AttackRange>,
        movement: DVec3,
    ) {
        self.target = attack_range
            .and_then(|range| {
                pick_in_attack_range(
                    range,
                    block_registry,
                    eye_pos,
                    head,
                    chunks,
                    entities,
                    pickables,
                    attributes,
                    creative,
                    held_item,
                    movement,
                )
            })
            .or_else(|| {
                pick_in_reach(
                    block_registry,
                    eye_pos,
                    view,
                    chunks,
                    entities,
                    pickables,
                    attributes,
                    creative,
                    held_item,
                )
            });
        self.target_in_attack_range = attack_range.is_none_or(|range| {
            let at = match self.target {
                Some(HitResult::Entity(hit)) => hit.location,
                Some(HitResult::Block(hit)) => hit.hit_point,
                None => return false,
            };
            in_attack_range(range, creative, DVec3::from(eye_pos).distance(at))
        });
    }

    /// Vanilla `MultiPlayerGameMode.tick` + `Minecraft.handleKeybinds`; runs
    /// before the entity tick, so its packets precede the movement packet.
    #[allow(clippy::too_many_arguments)]
    pub fn tick_actions(
        &mut self,
        block_registry: &BlockRegistry,
        input: &InputState,
        chunks: &ChunkStore,
        sender: &PacketSender,
        audio: &AudioEngine,
        player_pos: DVec3,
        player_aabb: Aabb,
        eye_pos: DVec3,
        look: LookDirection,
        on_ground: bool,
        creative: bool,
        selected_slot: u8,
        held_stack: Option<&ItemStackData>,
        keys: ClickKeys,
        world: &mut UseWorld,
        use_entity: &dyn Fn(&EntityHitResult, InteractionHand) -> EntityUse,
        attributes: &AttributeMap,
        mob_effects: &ActiveMobEffects,
        eyes_in_water: bool,
        legacy_mining: LegacyMiningEnchantments,
        effects: &mut BreakEffects,
    ) -> Vec<BlockPos> {
        let mut dirty_chunks = Vec::new();

        self.selected_slot = selected_slot;
        if self.use_delay > 0 {
            self.use_delay -= 1;
        }

        // With a screen up no key is read, and mining goes on as far as the
        // server knows; the first tick after it lets go of both. A screen a
        // key opened came up while the keys were read, and does so at once.
        if !input.is_cursor_captured() {
            if keys.opened_screen {
                if self.using_item.is_some() {
                    self.release_using_item(sender);
                }
                self.stop_destroying(sender);
            }
            self.miss_time = SCREEN_MISS_TIME;
            return dirty_chunks;
        }

        // Vanilla `handleKeybinds` drains attack clicks while an item is in
        // use, and `continueAttack` early-returns on `isUsingItem`.
        let using = self.using_item.is_some();

        for _ in 0..if using || self.hands_busy {
            0
        } else {
            keys.attacks
        } {
            self.start_attack(
                block_registry,
                chunks,
                sender,
                audio,
                input,
                keys,
                player_pos,
                on_ground,
                creative,
                held_stack,
                attributes,
                mob_effects,
                eyes_in_water,
                legacy_mining,
                effects,
                &mut dirty_chunks,
            );
        }

        // Vanilla `handleKeybinds`: while an item is in use, holding the use
        // key continues it and releasing sends RELEASE_USE_ITEM (an early
        // cancel; consumables finish on the server's own timer, never on
        // release).
        if using && !input.performing_action(input::Action::Use) {
            self.release_using_item(sender);
        }
        // Each click in turn, then the key held down, unless a click has
        // just begun to use the item.
        let mut clicks = if using { 0 } else { keys.uses };
        loop {
            if clicks > 0 {
                clicks -= 1;
            } else if !input.performing_action(input::Action::Use)
                || self.use_delay != 0
                || self.using_item.is_some()
            {
                break;
            }
            if self.is_destroying {
                // `startUseItem` returns before it sets the delay.
                break;
            }
            if self.hands_busy {
                // The click is spent, the hands being busy.
                self.use_delay = USE_DELAY;
                continue;
            }
            let success = self.start_use_item(
                block_registry,
                sender,
                audio,
                chunks,
                player_pos,
                player_aabb,
                eye_pos,
                look,
                world,
                creative,
                interaction_ranges(attributes, creative, block_registry.protocol()),
                keys,
                use_entity,
                effects,
                &mut dirty_chunks,
            );
            if success {
                let _ = input.weak_rumble_for_instant();
            }
        }

        // Vanilla checks `isUsingItem` once before the attack/use/pick loops,
        // so a use started above does not suppress a pick from the same tick.
        if !using && input.middle_just_pressed() {
            self.pick_block_or_entity(sender, input.ctrl_held());
        }

        let attack_down = input.performing_action(input::Action::Destroy);
        if !attack_down {
            self.miss_time = 0;
        }
        if self.using_item.is_none() {
            if attack_down {
                self.continue_attack(
                    block_registry,
                    keys,
                    chunks,
                    sender,
                    audio,
                    player_pos,
                    on_ground,
                    creative,
                    held_stack,
                    attributes,
                    mob_effects,
                    eyes_in_water,
                    legacy_mining,
                    effects,
                    &mut dirty_chunks,
                );
            } else {
                self.stop_destroying(sender);
            }
        }

        if self.is_destroying {
            let _ = input.strong_rumble_for_tick();
        }

        dirty_chunks
    }

    /// Post-movement player state: `Player.aiStep` swings after
    /// `super.aiStep`, still ahead of LocalPlayer's input/movement packets.
    pub fn tick_player_state(&mut self, cursor_captured: bool, held_stack: Option<&ItemStackData>) {
        if cursor_captured && self.miss_time > 0 {
            self.miss_time -= 1;
        }
        self.tick_attack_cooldown(held_stack);
        if let Some(ticks) = &mut self.kinetic_hit_ticks {
            *ticks = ticks.saturating_add(1);
        }
        self.swing_duration = swing_animation(held_stack).1;
        self.update_swing();
    }

    fn pick_block_or_entity(&self, sender: &PacketSender, include_data: bool) {
        match self.target {
            Some(HitResult::Block(hit)) => sender.send_raw(wire::encode_pick_item_from_block(
                hit.block_pos.x,
                hit.block_pos.y,
                hit.block_pos.z,
                include_data,
            )),
            Some(HitResult::Entity(hit)) => {
                sender.send_raw(wire::encode_pick_item_from_entity(
                    hit.entity_id,
                    include_data,
                ));
            }
            None => {}
        }
    }

    /// Vanilla `Player.tick`: advance the attack cooldown, and reset it when
    /// the main-hand item *type* changes; component or count changes only
    /// refresh the cache.
    fn tick_attack_cooldown(&mut self, held_stack: Option<&ItemStackData>) {
        self.attack_strength_ticker = self.attack_strength_ticker.saturating_add(1);
        self.item_swap_ticker = self.item_swap_ticker.saturating_add(1);
        // Vanilla `ItemStack.matches`: same item, components, and count.
        let matches = same_item_same_components(held_stack, self.last_item_in_main_hand.as_ref())
            && held_stack.map(|s| s.count) == self.last_item_in_main_hand.as_ref().map(|s| s.count);
        if !matches {
            let same_type = match (held_stack, &self.last_item_in_main_hand) {
                (None, None) => true,
                (Some(a), Some(b)) => a.kind == b.kind,
                _ => false,
            };
            if !same_type {
                self.reset_attack_strength();
            }
            self.last_item_in_main_hand = held_stack.cloned();
        }
    }

    /// Vanilla `Player.resetAttackStrengthTicker`: the attack strength and
    /// the first-person hand's rise both start over.
    fn reset_attack_strength(&mut self) {
        self.attack_strength_ticker = 0;
        self.item_swap_ticker = 0;
    }

    /// Vanilla `Player.getItemSwapScale(1.0)`: how far the main hand has
    /// come back up since the last attack or change of item.
    pub fn item_swap_scale(&self, delay: f32) -> f32 {
        ((self.item_swap_ticker as f32 + 1.0) / delay).clamp(0.0, 1.0)
    }

    /// Vanilla `Player.getAttackStrengthScale(0.0)` (the HUD passes no
    /// partial tick).
    pub fn attack_strength_scale(&self, delay: f32) -> f32 {
        (self.attack_strength_ticker as f32 / delay).clamp(0.0, 1.0)
    }

    /// `Minecraft.startAttack` on a miss: the wait before the next swing,
    /// which creative has none of (`MultiPlayerGameMode.hasMissTime`).
    fn miss(&mut self, creative: bool) {
        if !creative {
            self.miss_time = MISS_COOLDOWN;
        }
    }

    /// Whether `Player.attack` would push back what it hits, from the
    /// client's side of it: enchantments are the server's to count.
    fn knocks_back(&self, attributes: &AttributeMap, sprinting: bool) -> bool {
        let strength =
            (self.attack_strength_ticker as f32 + 0.5) / attack_strength_delay(attributes);
        player_attribute(attributes, AttributeKind::AttackDamage) > 0.0
            && (player_attribute(attributes, AttributeKind::AttackKnockback) > 0.0
                || (sprinting && strength > 0.9))
    }

    /// Whether a hit since the last call has broken the attacker's run
    /// (`Player.causeExtraKnockback`).
    pub fn take_attack_slows(&mut self) -> bool {
        std::mem::take(&mut self.attack_slows)
    }

    /// The swing `Minecraft.startAttack` ends in, which a spectator has not.
    fn swing_attack(&mut self, sender: &PacketSender, keys: ClickKeys) {
        if !keys.spectator {
            self.swing(sender);
        }
    }

    /// Vanilla `Player.cannotAttackWithItem(stack, 0)` (the one call site
    /// passes no tolerance); the ratio is unclamped, unlike the scale.
    fn cannot_attack_with_item(
        &self,
        held: Option<&ItemStackData>,
        attributes: &AttributeMap,
    ) -> bool {
        let required = held
            .and_then(stack_component::<MinimumAttackCharge>)
            .map_or(0.0, |c| c.value);
        required > 0.0
            && (self.attack_strength_ticker as f32 / attack_strength_delay(attributes)) < required
    }

    #[allow(clippy::too_many_arguments)]
    fn start_attack(
        &mut self,
        block_registry: &BlockRegistry,
        chunks: &ChunkStore,
        sender: &PacketSender,
        audio: &AudioEngine,
        input: &InputState,
        keys: ClickKeys,
        player_pos: DVec3,
        on_ground: bool,
        creative: bool,
        held_stack: Option<&ItemStackData>,
        attributes: &AttributeMap,
        mob_effects: &ActiveMobEffects,
        eyes_in_water: bool,
        legacy_mining: LegacyMiningEnchantments,
        effects: &mut BreakEffects,
        dirty_chunks: &mut Vec<BlockPos>,
    ) {
        if self.miss_time > 0 {
            return;
        }

        // From 26.1 a spectator's click has a packet of its own, and 26.2's
        // also tells of clicking nothing.
        if keys.spectator && block_registry.protocol() >= 775 {
            let entity = match self.target {
                Some(HitResult::Entity(hit)) => Some(hit.entity_id),
                _ => None,
            };
            sender.send_raw(wire::encode_spectator_action(entity));
            return;
        }

        if self.cannot_attack_with_item(held_stack, attributes) {
            return;
        }

        // Vanilla `Minecraft.startAttack`'s PIERCING_WEAPON branch: a spear
        // jabs along its own reach whatever the crosshair is on, and the
        // server finds what it pierces (and gives Lunge's push).
        if !keys.spectator
            && let Some(weapon) = held_stack.and_then(stack_component::<PiercingWeapon>)
        {
            self.sync_carried_slot(sender);
            sender.send_raw(wire::encode_stab());
            // `Player.stabAttack` resets only the attack strength: the
            // spear stays up through its jab (`resetOnlyAttackStrengthTicker`).
            self.attack_strength_ticker = 0;
            if let Some(sound) = &weapon.sound {
                audio.play_world_sound(
                    &SoundRef::resolve(sound),
                    CATEGORY_PLAYERS,
                    Position::new(player_pos.x, player_pos.y, player_pos.z),
                    1.0,
                    1.0,
                    fastrand::u64(..),
                );
            }
            // From 26.3 the jab itself says the arm swings.
            self.swing_use(sender, InteractionHand::MainHand);
            return;
        }

        let hit = match self.target {
            None => {
                // Vanilla `Minecraft.startAttack` MISS branch.
                self.miss(creative);
                self.reset_attack_strength();
                self.swing_attack(sender, keys);
                return;
            }
            // Out of the item's `attack_range`: the arm swings at nothing.
            Some(HitResult::Entity(_)) if !self.target_in_attack_range => {
                self.swing_attack(sender, keys);
                return;
            }
            Some(HitResult::Entity(hit)) => {
                self.sync_carried_slot(sender);
                sender.click_entity(EntityClick::Attack {
                    entity_id: hit.entity_id,
                    sneaking: keys.sneaking,
                });
                // The click makes the server show the world through it.
                if keys.spectator {
                    return;
                }
                self.attack_slows |= hit.lands && self.knocks_back(attributes, keys.sprinting);
                self.reset_attack_strength();
                // 26.3: a creative hit holds off the digging behind it.
                if creative && block_registry.protocol() >= 777 {
                    self.destroy_delay = DESTROY_COOLDOWN;
                }
                self.swing(sender);
                let _ = input.weak_rumble_for_instant();
                return;
            }
            Some(HitResult::Block(hit)) => hit,
        };

        let state = chunks.get_block_state(hit.block_pos.x, hit.block_pos.y, hit.block_pos.z);
        if block_registry.block_state_data(state).is_air() {
            self.miss(creative);
            self.reset_attack_strength();
            self.swing_attack(sender, keys);
            return;
        }

        self.start_destroy_block(
            block_registry,
            keys,
            hit,
            chunks,
            sender,
            audio,
            player_pos,
            on_ground,
            creative,
            held_stack,
            attributes,
            mob_effects,
            eyes_in_water,
            legacy_mining,
            effects,
            dirty_chunks,
        );
        self.swing_attack(sender, keys);
    }

    #[allow(clippy::too_many_arguments)]
    fn continue_attack(
        &mut self,
        block_registry: &BlockRegistry,
        keys: ClickKeys,
        chunks: &ChunkStore,
        sender: &PacketSender,
        audio: &AudioEngine,
        player_pos: DVec3,
        on_ground: bool,
        creative: bool,
        held_stack: Option<&ItemStackData>,
        attributes: &AttributeMap,
        mob_effects: &ActiveMobEffects,
        eyes_in_water: bool,
        legacy_mining: LegacyMiningEnchantments,
        effects: &mut BreakEffects,
        dirty_chunks: &mut Vec<BlockPos>,
    ) {
        if self.miss_time > 0 {
            return;
        }

        // A piercing weapon (a spear) never mines.
        if held_stack
            .and_then(stack_component::<PiercingWeapon>)
            .is_some()
        {
            return;
        }

        // Vanilla `continueAttack` only mines blocks; holding the button over
        // an entity does not re-attack it.
        let Some(HitResult::Block(hit)) = self.target else {
            self.stop_destroying(sender);
            return;
        };

        let state = chunks.get_block_state(hit.block_pos.x, hit.block_pos.y, hit.block_pos.z);
        if block_registry.block_state_data(state).is_air() {
            self.stop_destroying(sender);
            return;
        }

        self.sync_carried_slot(sender);
        let digging = self.continue_destroy_block(
            block_registry,
            keys,
            hit,
            chunks,
            sender,
            audio,
            player_pos,
            on_ground,
            creative,
            held_stack,
            attributes,
            mob_effects,
            eyes_in_water,
            legacy_mining,
            effects,
            dirty_chunks,
        );
        if digging {
            self.swing(sender);
        }
    }

    /// Vanilla `Minecraft.startUseItem`: each hand in turn tries the target
    /// and then its own item, stopping at the first success; a failed block
    /// use stops both. Returns `true` if a hand succeeded.
    #[allow(clippy::too_many_arguments)]
    fn start_use_item(
        &mut self,
        block_registry: &BlockRegistry,
        sender: &PacketSender,
        audio: &AudioEngine,
        chunks: &ChunkStore,
        player_pos: DVec3,
        player_aabb: Aabb,
        eye_pos: DVec3,
        look: LookDirection,
        world: &mut UseWorld,
        creative: bool,
        (block_reach, entity_reach): (f64, f64),
        keys: ClickKeys,
        use_entity: &dyn Fn(&EntityHitResult, InteractionHand) -> EntityUse,
        effects: &mut BreakEffects,
        dirty_chunks: &mut Vec<BlockPos>,
    ) -> bool {
        if self.is_destroying {
            return false;
        }

        self.use_delay = USE_DELAY;

        if self.target.is_some() && !keys.in_border {
            if let Some(HitResult::Block(_)) = self.target {
                self.sync_carried_slot(sender);
            }
            return false;
        }
        let table = block_registry.block_state_table();
        let selected = self.selected_slot;
        // A click before this one in the same tick may have changed them.
        let stacks = world
            .inventory
            .hand_stacks(selected)
            .map(Option::<&_>::cloned);
        let hands = stacks.each_ref().map(Option::as_ref);
        let by = Clicker {
            protocol: block_registry.protocol(),
            table,
            chunks,
            block_tags: block_registry.tags(),
            item_tags: world.item_tags,
            campfire_inputs: &world.campfire_inputs,
            look,
            view: world.view,
            eye: eye_pos,
            aabb: player_aabb,
            sneaking: keys.sneaking,
            creative,
            adventure: world.adventure,
            spectator: keys.spectator,
            game_master: self.game_master,
            food: world.food,
            gliding: world.gliding,
            hands,
            reach: block_reach,
            entities: &world.entities,
            dimension: world.dimension,
            creaking_active: world.creaking_active,
        };
        for (hand, stack) in HANDS.into_iter().zip(hands) {
            let main_hand = hand == InteractionHand::MainHand;
            let cooldown = stack.is_some_and(|stack| world.cooldowns.is_on_cooldown(stack));
            let result = match self.target {
                // The server does what comes of it (trading, feeding, leads);
                // the client works out only whether the click was spent.
                Some(HitResult::Entity(hit)) if hit.distance < entity_reach => {
                    let used = if keys.spectator {
                        EntityUse {
                            result: UseResult::Pass,
                            at: false,
                        }
                    } else {
                        use_entity(&hit, hand)
                    };
                    self.sync_carried_slot(sender);
                    sender.click_entity(EntityClick::Interact {
                        entity_id: hit.entity_id,
                        hand: hand as u32,
                        location: hit.location - hit.entity_pos,
                        sneaking: keys.sneaking,
                        at: used.at,
                    });
                    match used.result {
                        UseResult::Fail => UseResult::Pass,
                        result => result,
                    }
                }
                Some(HitResult::Block(hit)) => {
                    self.send_use_item_on(sender, hit, hand);
                    let used = use_block(&BlockClick {
                        by: &by,
                        hit,
                        main_hand,
                        cooldown,
                    });
                    self.predict_blocks(&used.changes, table, chunks, player_pos, dirty_chunks);
                    if used.opens_screen {
                        self.open_block_screen = Some(hit.block_pos);
                    }
                    if let (Some(ticks), Some(stack)) = (used.starts_use, stack) {
                        self.start_using(audio, player_pos, hand, stack, ticks);
                    }
                    used.held
                        .apply(world.inventory, selected, main_hand, creative);
                    used.result
                }
                _ => UseResult::Pass,
            };
            // A passing block use falls through to `useItem`, which is how
            // eating at the ground works.
            let result = match (result, stack) {
                (UseResult::Fail, _) => return false,
                (UseResult::Pass, Some(stack)) if !keys.spectator => {
                    self.send_use_item(sender, look, hand);
                    if cooldown {
                        continue;
                    }
                    let used = {
                        let inventory: Vec<&ItemStackData> = world
                            .inventory
                            .slots()
                            .iter()
                            .filter_map(ItemStack::as_present)
                            .collect();
                        use_item(&ItemClick {
                            by: &by,
                            stack,
                            worn: worn_for(
                                stack,
                                world.inventory,
                                selected,
                                creative,
                                world.registries,
                            ),
                            inventory: &inventory,
                            riptide: riptide_strength(stack, world.registries).is_some(),
                            wet: world.wet,
                            climbing: world.climbing,
                            water_evaporates: world.water_evaporates,
                        })
                    };
                    let success = matches!(used.result, UseResult::Success { .. });
                    if success && stack.kind == ItemKind::WritableBook {
                        self.open_book_edit = Some(hand);
                    }
                    self.predict_blocks(&used.changes, table, chunks, player_pos, dirty_chunks);
                    if let Some(ticks) = used.starts_use {
                        self.start_using(audio, player_pos, hand, stack, ticks);
                    } else if success && stack_component::<Consumable>(stack).is_some() {
                        // Vanilla `Consumable.startConsuming`: a zero-duration
                        // consumable skips the use timer and is consumed on
                        // the spot (`onConsume`).
                        emit_consume_effects(
                            &ActiveUse::new(hand, stack, 0),
                            16,
                            audio,
                            effects.particles,
                            player_pos,
                            eye_pos,
                            look,
                        );
                    }
                    if let Some(ticks) = used.cooldown {
                        world.cooldowns.set(cooldown_group(stack), ticks);
                    }
                    used.held
                        .apply(world.inventory, selected, main_hand, creative);
                    used.result
                }
                (result, _) => result,
            };
            if let UseResult::Success { swing } = result {
                if swing {
                    self.swing_use(sender, hand);
                }
                return true;
            }
        }
        false
    }

    /// The packet of `MultiPlayerGameMode.useItemOn`.
    fn send_use_item_on(
        &mut self,
        sender: &PacketSender,
        hit: BlockHitResult,
        hand: InteractionHand,
    ) {
        self.sync_carried_slot(sender);
        self.seq += 1;
        sender.send(ServerboundGamePacket::UseItemOn(ServerboundUseItemOn {
            hand,
            block_hit: BlockHit {
                block_pos: hit.block_pos.into(),
                direction: hit.face.into(),
                location: azalea_core::position::Vec3::new(
                    hit.hit_point.x,
                    hit.hit_point.y,
                    hit.hit_point.z,
                ),
                inside: hit.inside,
                world_border: false,
            },
            seq: self.seq,
        }));
    }

    /// The packet of `MultiPlayerGameMode.useItem`, which goes out for any
    /// held item, on cooldown or not.
    fn send_use_item(&mut self, sender: &PacketSender, look: LookDirection, hand: InteractionHand) {
        self.sync_carried_slot(sender);
        self.seq += 1;
        sender.send(ServerboundGamePacket::UseItem(ServerboundUseItem {
            hand,
            seq: self.seq,
            y_rot: look.y_rot_deg(),
            x_rot: look.x_rot_deg(),
        }));
    }

    /// Shows the blocks a click changed before the server has answered it.
    fn predict_blocks(
        &mut self,
        changes: &[(BlockPos, BlockState)],
        table: BlockStateTable,
        chunks: &ChunkStore,
        player_pos: DVec3,
        dirty_chunks: &mut Vec<BlockPos>,
    ) {
        for &(pos, state) in changes {
            let was = chunks.get_block_state(pos.x, pos.y, pos.z);
            self.retain_known_server_state(pos, was, player_pos);
            chunks.set_block_state(pos.x, pos.y, pos.z, state, table);
            mark_dirty(&pos, dirty_chunks);
        }
    }

    /// Vanilla `LivingEntity.startUsingItem`.
    fn start_using(
        &mut self,
        audio: &AudioEngine,
        player_pos: DVec3,
        hand: InteractionHand,
        stack: &ItemStackData,
        ticks: i32,
    ) {
        // `KineticWeapon.makeSound`: the server leaves the player's own to
        // the client.
        if let Some(sound) = kinetic_weapon(stack).and_then(|weapon| weapon.sound) {
            audio.play_world_sound(
                &SoundRef::resolve(&sound),
                CATEGORY_PLAYERS,
                Position::new(player_pos.x, player_pos.y, player_pos.z),
                1.0,
                1.0,
                fastrand::u64(..),
            );
        }
        self.using_item = Some(ActiveUse::new(hand, stack, ticks));
    }

    /// A respawn constructs a fresh LocalPlayer in vanilla. Reset only the
    /// transient player-owned animation/use state that Pomme keeps inside the
    /// longer-lived interaction controller; block prediction/sequences remain.
    pub fn reset_player_transients_for_respawn(&mut self) {
        self.using_item = None;
        self.swinging = false;
        self.swinging_arm = InteractionHand::MainHand;
        self.swing_time = 0;
        self.attack_anim = 0.0;
        self.o_attack_anim = 0.0;
        self.reset_attack_strength();
        self.last_item_in_main_hand = None;
    }

    /// Vanilla `LocalPlayer.onSyncedDataUpdated` for the living flags the
    /// server sent: its word that the player is using an item starts the use
    /// of what `hand` holds, even one just let go of, and its word that it
    /// isn't ends it.
    pub fn sync_using_item_flag(
        &mut self,
        using: bool,
        hand: InteractionHand,
        stack: Option<&ItemStackData>,
    ) {
        if !using {
            self.using_item = None;
        } else if self.using_item.is_none()
            && let Some(stack) = stack
        {
            self.using_item = Some(ActiveUse::new(hand, stack, use_duration(stack)));
        }
    }

    /// `LivingEntity.tick` → `updatingUsingItem`, which runs before `aiStep`
    /// (so before movement), dead or alive: only an already-active use
    /// advances.
    #[allow(clippy::too_many_arguments)]
    pub fn tick_using_item(
        &mut self,
        hand_stacks: [Option<&ItemStackData>; 2],
        sender: &PacketSender,
        audio: &AudioEngine,
        player_pos: DVec3,
        eye_pos: DVec3,
        look: LookDirection,
        effects: &mut BreakEffects,
    ) {
        self.update_using_item(
            hand_stacks,
            sender,
            audio,
            player_pos,
            eye_pos,
            look,
            effects,
        );
    }

    /// Remaining dead-player `Player.tick` state. Swing animation belongs to
    /// `Player.aiStep` and therefore stops on the tick-20 removal tick, while
    /// attack-strength ticking happens after `super.tick` and still advances
    /// once on that final local-player tick.
    pub fn tick_dead_player_state(
        &mut self,
        held_stack: Option<&ItemStackData>,
        advance_swing: bool,
    ) {
        if advance_swing {
            self.update_swing();
        }
        self.tick_attack_cooldown(held_stack);
    }

    /// Per-tick item-use heartbeat, vanilla `LivingEntity.updatingUsingItem`
    /// / `updateUsingItem`: stop silently if the used hand's stack changed,
    /// emit the periodic bite sound/particles, count the timer down.
    /// Completion is server-authoritative (entity event 9 →
    /// `complete_using`); the timer just runs negative until the server
    /// acts.
    #[allow(clippy::too_many_arguments)]
    fn update_using_item(
        &mut self,
        hand_stacks: [Option<&ItemStackData>; 2],
        sender: &PacketSender,
        audio: &AudioEngine,
        player_pos: DVec3,
        eye_pos: DVec3,
        look: LookDirection,
        effects: &mut BreakEffects,
    ) {
        let Some(active) = &self.using_item else {
            return;
        };
        let held_stack = hand_stacks[active.hand as usize];
        if held_stack.map(|s| s.kind) != Some(active.kind) {
            self.using_item = None;
            return;
        }
        // `BundleItem.onUseTick`: the first tick, then every other tick after
        // the tenth, drops one entry (`removeOne`'s sound, `Player.drop`'s
        // client swing). The server's copy of the stack catches up the count.
        let drop_tick = active.remaining == active.duration
            || active.remaining < active.duration - 10 && active.remaining % 2 == 0;
        if active.bundle.is_some() && drop_tick {
            let held = held_stack
                .and_then(crate::ui::bundle::contents)
                .map_or(0, |c| c.items.len());
            let dropped = self
                .using_item
                .as_mut()
                .and_then(|a| a.bundle.as_mut())
                .is_some_and(|left| {
                    *left = (*left).min(held);
                    let dropped = *left > 0;
                    *left = left.saturating_sub(1);
                    dropped
                });
            if dropped {
                crate::ui::bundle::Sound::RemoveOne.play(audio, player_pos.into());
                self.swing(sender);
            }
        }
        let Some(active) = &self.using_item else {
            return;
        };
        // `Consumable.shouldEmitParticlesAndSounds`.
        let elapsed = active.duration - active.remaining;
        let wait = (active.duration as f32 * CONSUME_EFFECTS_START_FRACTION) as i32;
        if active.bundle.is_none()
            && !active.held
            && elapsed > wait
            && active.remaining % CONSUME_EFFECTS_INTERVAL == 0
        {
            emit_consume_effects(
                active,
                5,
                audio,
                effects.particles,
                player_pos,
                eye_pos,
                look,
            );
        }
        if let Some(active) = &mut self.using_item {
            active.remaining -= 1;
        }
    }

    /// Vanilla `MultiPlayerGameMode.releaseUsingItem`: an early release just
    /// cancels a consume; nothing finishes on release for food.
    fn release_using_item(&mut self, sender: &PacketSender) {
        self.sync_carried_slot(sender);
        self.released = self
            .using_item
            .as_ref()
            .map(|using| (using.hand, using.duration - using.remaining));
        send_action(
            sender,
            Action::ReleaseUseItem,
            BlockPos { x: 0, y: 0, z: 0 },
            Direction::Down,
            0,
        );
        self.using_item = None;
    }

    /// The use let go of since the last call, for what the client does about
    /// it (`Item.releaseUsing`).
    pub fn take_released(&mut self) -> Option<(InteractionHand, i32)> {
        self.released.take()
    }

    /// Client `LivingEntity.completeUsingItem` (entity event 9) →
    /// `Consumable.onConsume`: the final 16-crumb burst plus one more consume
    /// sound. Food, saturation, the burp, and the shrunk stack all arrive as
    /// separate server packets.
    pub fn complete_using(
        &mut self,
        audio: &AudioEngine,
        particles: &mut ParticleStore,
        player_pos: DVec3,
        eye_pos: DVec3,
        look: LookDirection,
    ) {
        let Some(active) = self.using_item.take() else {
            return;
        };
        // A bundle isn't a `Consumable`: finishing it plays nothing.
        if active.bundle.is_some() {
            return;
        }
        emit_consume_effects(&active, 16, audio, particles, player_pos, eye_pos, look);
    }

    /// Vanilla `LocalPlayer.itemUseSpeedMultiplier`: the in-use item's
    /// `UseEffects` movement-input scale (1.0 when nothing is in use).
    pub fn use_speed_multiplier(&self) -> f32 {
        self.using_item
            .as_ref()
            .map_or(1.0, |a| a.use_effects.speed_multiplier)
    }

    /// Vanilla `LocalPlayer.isSlowDueToUsingItem`, which gates sprinting.
    pub fn slow_due_to_using_item(&self) -> bool {
        self.using_item
            .as_ref()
            .is_some_and(|a| !a.use_effects.can_sprint)
    }

    /// Which hands first person draws for these held stacks.
    pub fn hands_to_render(
        &self,
        main: Option<&ItemStackData>,
        off: Option<&ItemStackData>,
    ) -> HandRenderSelection {
        let using = self
            .using_item
            .as_ref()
            .map(|active| (active.hand, active.kind));
        hand_render_selection(main, off, using)
    }

    /// First-person use-animation state for the held-item renderer: the
    /// inputs of vanilla `ItemInHandRenderer.applyEatTransform` and
    /// `SpearAnimations.firstPersonUse`. `None` unless `hand` is eating,
    /// drinking or charging a spear with ticks remaining.
    // TODO: the other uses' poses (bow, crossbow, trident, shield, brush).
    pub fn use_animation(&self, hand: InteractionHand, partial_tick: f32) -> Option<UseAnim> {
        let active = self.using_item.as_ref()?;
        if active.hand != hand || active.remaining <= 0 {
            return None;
        }
        let curr_usage_time = active.remaining as f32 - partial_tick + 1.0;
        let duration = active.duration as f32;
        if let Some(weapon) = active.kinetic {
            return Some(UseAnim::Spear {
                weapon,
                time_held: duration - curr_usage_time,
                hit_ticks: self.ticks_since_kinetic_hit(partial_tick),
            });
        }
        matches!(active.anim, ItemUseAnimation::Eat | ItemUseAnimation::Drink).then_some(
            UseAnim::Eat {
                curr_usage_time,
                duration,
            },
        )
    }

    /// Vanilla `LivingEntity.getTicksSinceLastKineticHitFeedback`: 0 before
    /// the first hit.
    pub fn ticks_since_kinetic_hit(&self, partial_tick: f32) -> f32 {
        self.kinetic_hit_ticks
            .map_or(0.0, |ticks| ticks as f32 + partial_tick)
    }

    /// Entity event 2 on the local player (`LivingEntity.onKineticHit`): the
    /// charge landed. Whether the hit is to be heard.
    pub fn on_kinetic_hit(&mut self) -> bool {
        crate::entity::start_kinetic_hit(&mut self.kinetic_hit_ticks)
    }

    /// Vanilla `MultiPlayerGameMode.startDestroyBlock`; `false` when the
    /// player may not dig there, which the server is not told of.
    #[allow(clippy::too_many_arguments)]
    fn start_destroy_block(
        &mut self,
        block_registry: &BlockRegistry,
        keys: ClickKeys,
        hit: BlockHitResult,
        chunks: &ChunkStore,
        sender: &PacketSender,
        audio: &AudioEngine,
        player_pos: DVec3,
        on_ground: bool,
        creative: bool,
        held_stack: Option<&ItemStackData>,
        attributes: &AttributeMap,
        mob_effects: &ActiveMobEffects,
        eyes_in_water: bool,
        legacy_mining: LegacyMiningEnchantments,
        effects: &mut BreakEffects,
        dirty_chunks: &mut Vec<BlockPos>,
    ) -> bool {
        if !keys.may_dig || !keys.in_border {
            return false;
        }
        let state = chunks.get_block_state(hit.block_pos.x, hit.block_pos.y, hit.block_pos.z);
        let broken = if creative {
            self.destroy_delay = DESTROY_COOLDOWN;
            // `Item.canDestroyBlock`: the click is sent all the same.
            held_stack
                .and_then(|stack| stack_tool(stack, block_registry.protocol()))
                .is_none_or(|tool| tool.can_destroy_blocks_in_creative)
        } else {
            if self.is_destroying {
                if self.same_destroy_target(hit.block_pos, held_stack) {
                    return true;
                }
                send_action(
                    sender,
                    Action::AbortDestroyBlock,
                    self.destroy_pos,
                    hit.face,
                    0,
                );
            }
            let progress = destroy_progress(
                block_registry,
                state,
                on_ground,
                creative,
                held_stack,
                attributes,
                mob_effects,
                eyes_in_water,
                legacy_mining,
            );
            if progress < 1.0 {
                self.is_destroying = true;
                self.destroy_pos = hit.block_pos;
                self.destroy_direction = Some(hit.face);
                self.destroying_item = held_stack.cloned();
                self.destroy_progress = 0.0;
                self.destroy_ticks = 0.0;
            }
            progress >= 1.0
        };
        self.seq += 1;
        if broken && !block_registry.block_state_data(state).is_air() {
            self.predict_destroy(
                block_registry,
                hit.block_pos,
                state,
                player_pos,
                chunks,
                audio,
                effects,
                dirty_chunks,
            );
        }
        send_action(
            sender,
            Action::StartDestroyBlock,
            hit.block_pos,
            hit.face,
            self.seq,
        );
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn continue_destroy_block(
        &mut self,
        block_registry: &BlockRegistry,
        keys: ClickKeys,
        hit: BlockHitResult,
        chunks: &ChunkStore,
        sender: &PacketSender,
        audio: &AudioEngine,
        player_pos: DVec3,
        on_ground: bool,
        creative: bool,
        held_stack: Option<&ItemStackData>,
        attributes: &AttributeMap,
        mob_effects: &ActiveMobEffects,
        eyes_in_water: bool,
        legacy_mining: LegacyMiningEnchantments,
        effects: &mut BreakEffects,
        dirty_chunks: &mut Vec<BlockPos>,
    ) -> bool {
        if self.destroy_delay > 0 {
            self.destroy_delay -= 1;
            return true;
        }

        if creative || !self.same_destroy_target(hit.block_pos, held_stack) {
            return self.start_destroy_block(
                block_registry,
                keys,
                hit,
                chunks,
                sender,
                audio,
                player_pos,
                on_ground,
                creative,
                held_stack,
                attributes,
                mob_effects,
                eyes_in_water,
                legacy_mining,
                effects,
                dirty_chunks,
            );
        }

        let state = chunks.get_block_state(hit.block_pos.x, hit.block_pos.y, hit.block_pos.z);
        let block_state_data = block_registry.block_state_data(state);
        if block_state_data.is_air() {
            self.is_destroying = false;
            return false;
        }

        self.destroy_progress += destroy_progress(
            block_registry,
            state,
            on_ground,
            creative,
            held_stack,
            attributes,
            mob_effects,
            eyes_in_water,
            legacy_mining,
        );
        if self.destroy_ticks % 4.0 == 0.0 {
            play_hit_sound(audio, block_state_data.id(), hit.block_pos);
        }
        self.destroy_ticks += 1.0;

        if self.destroy_progress >= 1.0 {
            self.seq += 1;
            let seq = self.seq;
            send_action(
                sender,
                Action::StopDestroyBlock,
                hit.block_pos,
                hit.face,
                seq,
            );
            self.predict_destroy(
                block_registry,
                hit.block_pos,
                state,
                player_pos,
                chunks,
                audio,
                effects,
                dirty_chunks,
            );
            self.is_destroying = false;
            self.destroy_progress = 0.0;
            self.destroy_ticks = 0.0;
            self.destroy_delay = DESTROY_COOLDOWN;
            self.destroy_direction = None;
        } else if block_registry.protocol() >= 777 && self.destroy_direction != Some(hit.face) {
            // 26.3 tells the server of a turn to another face of the block.
            self.destroy_direction = Some(hit.face);
            sender.send_raw(wire::encode_change_destroy_direction(
                [hit.block_pos.x, hit.block_pos.y, hit.block_pos.z],
                hit.face as u32,
            ));
        }
        true
    }

    /// Ports vanilla `MultiPlayerGameMode.ensureHasSentCarriedItem`: tell the
    /// server which hotbar slot is selected whenever it changes, so it resolves
    /// interactions against the item we're actually holding.
    pub fn ensure_has_sent_carried_item(&mut self, sender: &PacketSender, selected_slot: u8) {
        if selected_slot != self.carried_slot {
            self.carried_slot = selected_slot;
            sender.send(ServerboundGamePacket::SetCarriedItem(
                ServerboundSetCarriedItem {
                    slot: selected_slot as u16,
                },
            ));
        }
    }

    fn sync_carried_slot(&mut self, sender: &PacketSender) {
        self.ensure_has_sent_carried_item(sender, self.selected_slot);
    }

    /// Vanilla `MultiPlayerGameMode.sameDestroyTarget`: still mining the same
    /// block with the same item.
    fn same_destroy_target(&self, pos: BlockPos, held: Option<&ItemStackData>) -> bool {
        self.destroy_pos == pos && same_item_same_components(held, self.destroying_item.as_ref())
    }

    fn stop_destroying(&mut self, sender: &PacketSender) {
        if self.is_destroying {
            send_action(
                sender,
                Action::AbortDestroyBlock,
                self.destroy_pos,
                Direction::Down,
                0,
            );
            self.is_destroying = false;
            self.destroy_progress = 0.0;
            // Vanilla `MultiPlayerGameMode.stopDestroyBlock`.
            self.reset_attack_strength();
        }
    }
}

fn player_attribute(attributes: &AttributeMap, attribute: AttributeKind) -> f64 {
    attributes
        .value(attribute)
        .or_else(|| attribute.player_base_value())
        .unwrap_or(attribute.definition().default_value)
}

fn interaction_ranges(attributes: &AttributeMap, creative: bool, protocol: i32) -> (f64, f64) {
    if protocol <= 765 {
        // Fixed block/entity pick ranges before the 1.20.5 range attributes.
        if creative { (5.0, 6.0) } else { (4.5, 3.0) }
    } else {
        (
            player_attribute(attributes, AttributeKind::BlockInteractionRange),
            player_attribute(attributes, AttributeKind::EntityInteractionRange),
        )
    }
}

/// Vanilla `Player.getCurrentItemAttackStrengthDelay`, in ticks. Equipment
/// and enchantment modifiers are applied server-side and arrive in the synced
/// `ATTACK_SPEED` attribute snapshot.
pub fn attack_strength_delay(attributes: &AttributeMap) -> f32 {
    let speed = player_attribute(attributes, AttributeKind::AttackSpeed);
    if speed <= 0.0 {
        f32::INFINITY
    } else {
        (1.0 / speed * 20.0) as f32
    }
}

/// Vanilla `ItemStack.isSameItemSameComponents`: item type and components,
/// never the count. `None` is the empty hand.
fn same_item_same_components(a: Option<&ItemStackData>, b: Option<&ItemStackData>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.is_same_item_and_components(b),
        _ => false,
    }
}

/// What `stack` would swap with, if it's a swappable equippable.
fn worn_for<'a>(
    stack: &ItemStackData,
    inventory: &'a Inventory,
    selected: u8,
    creative: bool,
    registries: &RegistryHolder,
) -> Worn<'a> {
    let Some(equippable) = stack_component::<Equippable>(stack).filter(|e| e.swappable) else {
        return Worn::default();
    };
    let worn = inventory.equipped(equippable.slot, selected);
    let locked = !creative
        && worn
            .and_then(|w| w.get_component::<components::Enchantments>())
            .is_some_and(|e| {
                e.levels.keys().any(|enchantment| {
                    registries
                        .enchantment
                        .map
                        .get_index(enchantment.protocol_id() as usize)
                        .is_some_and(|(_, data)| data.get::<PreventArmorChange>().is_some())
                })
            });
    Worn {
        stack: worn,
        locked,
    }
}

/// `EnchantmentHelper.getTridentSpinAttackStrength`; `None` without Riptide.
pub(crate) fn riptide_strength(stack: &ItemStackData, registries: &RegistryHolder) -> Option<f32> {
    if stack.kind != ItemKind::Trident {
        return None;
    }
    let enchantments = stack.get_component::<components::Enchantments>()?;
    let mut strength = 0.0;
    for (enchantment, &level) in &enchantments.levels {
        let id = enchantment.protocol_id() as usize;
        let effects = registries
            .enchantment
            .map
            .get_index(id)
            .and_then(|(_, data)| data.get::<TridentSpinAttackStrength>());
        for effect in effects.into_iter().flatten() {
            strength = enchanted_value(&effect.0, level, strength);
        }
    }
    (strength > 0.0).then_some(strength)
}

/// `EnchantmentValueEffect.process`, but for the chance `RemoveBinomial`
/// takes, which only the server rolls.
fn enchanted_value(effect: &ValueEffect, level: i32, value: f32) -> f32 {
    match effect {
        ValueEffect::Set { value } => value.calculate(level),
        ValueEffect::Add { value: more } => value + more.calculate(level),
        ValueEffect::Multiply { factor } => value * factor.calculate(level),
        ValueEffect::RemoveBinomial { .. } => value,
        ValueEffect::AllOf { effects } => effects
            .iter()
            .fold(value, |value, effect| enchanted_value(effect, level, value)),
        ValueEffect::Exponential { base, exponent } => {
            (f64::from(value)
                * f64::from(base.calculate(level)).powf(f64::from(exponent.calculate(level))))
                as f32
        }
    }
}

/// Vanilla `BlockBehaviour.getDestroyProgress` with `Player.getDestroySpeed`
/// as the numerator: the held tool's mining speed over hardness, divided by 30
/// with the correct tool for drops and 100 without.
#[allow(clippy::too_many_arguments)]
fn destroy_progress(
    block_registry: &BlockRegistry,
    state: BlockState,
    on_ground: bool,
    creative: bool,
    held_stack: Option<&ItemStackData>,
    attributes: &AttributeMap,
    mob_effects: &ActiveMobEffects,
    eyes_in_water: bool,
    legacy_mining: LegacyMiningEnchantments,
) -> f32 {
    if creative {
        return 1.0;
    }
    let block_state_data = block_registry.block_state_data(state);
    let block_data = block_registry.block(state).block_data();
    let tags = block_registry.tags();
    let protocol = block_registry.protocol();
    let block_name = block_state_data.id();
    if held_stack
        .is_some_and(|stack| sword_instantly_mines_legacy(stack.kind, block_name, protocol))
    {
        return 1.0;
    }
    let hardness = block_data.destroy_time;

    if hardness < 0.0 {
        return 0.0;
    }
    if hardness == 0.0 {
        return 1.0;
    }

    let tool = held_stack.and_then(|stack| stack_tool(stack, protocol));
    let speed = destroy_speed(
        tool.as_deref()
            .map_or(1.0, |tool| tool.mining_speed(block_name, tags)),
        on_ground,
        attributes,
        mob_effects,
        eyes_in_water,
        protocol,
        legacy_mining,
    );

    let correct_tool = !block_data.requires_correct_tool_for_drops
        || tool
            .as_deref()
            .is_some_and(|tool| tool.correct_for_drops(block_name, tags, protocol));
    let divisor = if correct_tool { 30.0 } else { 100.0 };
    speed / hardness / divisor
}

/// Vanilla 26.2 `Player.getDestroySpeed` modifier chain after the held
/// `Tool` component has supplied its base speed for the targeted block.
fn destroy_speed(
    mut speed: f32,
    on_ground: bool,
    attributes: &AttributeMap,
    mob_effects: &ActiveMobEffects,
    eyes_in_water: bool,
    protocol: i32,
    legacy_mining: LegacyMiningEnchantments,
) -> f32 {
    if speed > 1.0 {
        if protocol <= 766 {
            if legacy_mining.efficiency > 0 {
                speed += (legacy_mining.efficiency * legacy_mining.efficiency + 1) as f32;
            }
        } else {
            speed += player_attribute(attributes, AttributeKind::MiningEfficiency) as f32;
        }
    }

    if let Some(amplifier) = mob_effects.dig_speed_amplifier() {
        speed *= 1.0 + (amplifier + 1) as f32 * 0.2;
    }

    if let Some(amplifier) = mob_effects.amplifier(MINING_FATIGUE) {
        speed *= match amplifier {
            _ if protocol >= 777 => 0.3_f64.powf(f64::from(amplifier + 1)) as f32,
            0 => 0.3,
            1 => 0.09,
            2 => 0.0027,
            _ => 0.00081,
        };
    }

    if protocol >= 766 {
        speed *= player_attribute(attributes, AttributeKind::BlockBreakSpeed) as f32;
    }
    if eyes_in_water {
        if protocol <= 766 {
            if !legacy_mining.aqua_affinity {
                speed /= 5.0;
            }
        } else {
            speed *= player_attribute(attributes, AttributeKind::SubmergedMiningSpeed) as f32;
        }
    }
    if !on_ground {
        speed /= 5.0;
    }
    speed
}

/// Plays a block's mining hit sound, matching vanilla
/// `MultiPlayerGameMode.continueDestroyBlock`: volume `(volume + 1) / 8`, pitch
/// `pitch * 0.5`.
fn play_hit_sound(audio: &AudioEngine, id: &str, pos: BlockPos) {
    let s = block_sounds_for_id(id);
    play_block_sound(
        audio,
        &s.hit_event,
        pos,
        (s.volume + 1.0) / 8.0,
        s.pitch * 0.5,
    );
}

/// Plays a block's break sound, matching vanilla `LevelEventHandler` event
/// 2001: volume `(volume + 1) / 2`, pitch `pitch * 0.8`.
pub(crate) fn play_break_sound_for_id(audio: &AudioEngine, id: &str, pos: BlockPos) {
    let s = block_sounds_for_id(id);
    play_block_sound(
        audio,
        &s.break_event,
        pos,
        (s.volume + 1.0) / 2.0,
        s.pitch * 0.8,
    );
}

/// Vanilla `ItemInHandRenderer.evaluateWhichHandsToRender` and
/// `selectionUsingItemWhileHoldingBowLike`, plus `submitArmWithItem`'s
/// `isScoping` early return, which hides both hands. `using` is the used hand
/// and item while an item use is active.
fn hand_render_selection(
    main: Option<&ItemStackData>,
    off: Option<&ItemStackData>,
    using: Option<(InteractionHand, ItemKind)>,
) -> HandRenderSelection {
    if using.is_some_and(|(_, kind)| kind == ItemKind::Spyglass) {
        return HandRenderSelection::NONE;
    }
    let holds = |kind| [main, off].iter().flatten().any(|s| s.kind == kind);
    if !holds(ItemKind::Bow) && !holds(ItemKind::Crossbow) {
        return HandRenderSelection::BOTH;
    }
    if let Some((hand, kind)) = using {
        if matches!(kind, ItemKind::Bow | ItemKind::Crossbow) {
            return match hand {
                InteractionHand::MainHand => HandRenderSelection::MAIN_ONLY,
                InteractionHand::OffHand => HandRenderSelection::OFF_ONLY,
            };
        }
        return if hand == InteractionHand::MainHand && off.is_some_and(is_charged_crossbow) {
            HandRenderSelection::MAIN_ONLY
        } else {
            HandRenderSelection::BOTH
        };
    }
    if main.is_some_and(is_charged_crossbow) {
        return HandRenderSelection::MAIN_ONLY;
    }
    HandRenderSelection::BOTH
}

/// Vanilla `ItemInHandRenderer.isChargedCrossbow` / `CrossbowItem.isCharged`.
/// The use a held-and-released item starts (vanilla `getUseAnimation` and
/// `getUseDuration`), or `None` for one that acts at once: a loaded
/// crossbow shoots on the click.
/// Whether `stack` blocks while used (vanilla `BLOCKS_ATTACKS`).
pub(crate) fn blocks_attacks(stack: &ItemStackData) -> bool {
    stack_component::<BlocksAttacks>(stack).is_some()
}

/// `ItemStack.getUseDuration`.
fn use_duration(stack: &ItemStackData) -> i32 {
    match stack.kind {
        ItemKind::Bow | ItemKind::Crossbow | ItemKind::Trident => 72_000,
        ItemKind::Spyglass => 1_200,
        ItemKind::Brush => 200,
        ItemKind::GoatHorn => stack_component::<components::Instrument>(stack)
            .map_or(0, |horn| instrument_ticks(&horn)),
        _ if crate::ui::bundle::is_bundle(stack) => 200,
        _ => match stack_component::<Consumable>(stack) {
            Some(consumable) => (consumable.consume_seconds * 20.0) as i32,
            None if held_animation(stack).is_some() => 72_000,
            None => 0,
        },
    }
}

/// `getUseAnimation` of an item that's held in use and let go of, rather
/// than used up.
fn held_animation(stack: &ItemStackData) -> Option<ItemUseAnimation> {
    match stack.kind {
        ItemKind::Bow => return Some(ItemUseAnimation::Bow),
        ItemKind::Brush => return Some(ItemUseAnimation::Brush),
        ItemKind::Crossbow => return Some(ItemUseAnimation::Crossbow),
        ItemKind::Trident => return Some(ItemUseAnimation::Trident),
        ItemKind::Spyglass => return Some(ItemUseAnimation::Spyglass),
        ItemKind::GoatHorn => return Some(ItemUseAnimation::TootHorn),
        _ => {}
    }
    if stack_component::<Consumable>(stack).is_some() {
        None
    } else if stack_component::<BlocksAttacks>(stack).is_some() {
        Some(ItemUseAnimation::BlockKind)
    } else if stack_component::<KineticWeapon>(stack).is_some() {
        Some(ItemUseAnimation::Spear)
    } else {
        None
    }
}

pub(crate) fn is_charged_crossbow(stack: &ItemStackData) -> bool {
    stack.kind == ItemKind::Crossbow
        && stack_component::<ChargedProjectiles>(stack).is_some_and(|c| !c.items.is_empty())
}

/// The stack's component override if the server set one, else the item's
/// default.
/// Vanilla `ItemStack.getSwingAnimation`: whether the stack stabs (a spear)
/// rather than whacks, and how many ticks its swing takes.
pub(crate) fn swing_animation(stack: Option<&ItemStackData>) -> (bool, i32) {
    use azalea_inventory::components::{SwingAnimation, SwingAnimationKind};
    stack
        .and_then(stack_component::<SwingAnimation>)
        .map_or((false, SWING_DURATION), |swing| {
            (
                matches!(swing.kind, SwingAnimationKind::Stab),
                swing.duration.max(1),
            )
        })
}

/// The stack's `attack_range` (a spear's reach), if it has its own.
pub(crate) fn attack_range(stack: &ItemStackData) -> Option<AttackRange> {
    stack_component::<AttackRange>(stack)
}

/// The stack's `kinetic_weapon` (a spear's charge), if it has one.
pub(crate) fn kinetic_weapon(stack: &ItemStackData) -> Option<KineticWeapon> {
    stack_component::<KineticWeapon>(stack)
}

/// `ItemStack.get`: the stack's own component, or its item's default unless
/// the stack has it taken away.
pub(crate) fn stack_component<T: DefaultableComponent + Clone>(stack: &ItemStackData) -> Option<T> {
    stack.get_component::<T>().map(Cow::into_owned)
}

/// Vanilla `Consumable.emitParticlesAndSounds`: the shared bite / final-gulp
/// burst of item crumbs plus the consume sound. The sound plays locally here
/// and again from the server's broadcast, doubling up for the eater exactly
/// like vanilla (MC-98310).
fn emit_consume_effects(
    active: &ActiveUse,
    particle_count: u32,
    audio: &AudioEngine,
    particles: &mut ParticleStore,
    player_pos: DVec3,
    eye_pos: DVec3,
    look: LookDirection,
) {
    if active.has_particles {
        particles.add_item_use_particles(
            particle_count,
            &active.texture,
            eye_pos,
            look.x_rot_deg(),
            look.y_rot_deg(),
        );
    }
    let (volume, pitch) = if matches!(active.anim, ItemUseAnimation::Drink) {
        (0.5, 0.9 + fastrand::f32() * 0.1)
    } else {
        (
            if fastrand::bool() { 0.5 } else { 1.0 },
            1.0 + 0.2 * (fastrand::f32() - fastrand::f32()),
        )
    };
    audio.play_world_sound(
        &active.sound,
        CATEGORY_PLAYERS,
        Position::new(player_pos.x, player_pos.y, player_pos.z),
        volume,
        pitch,
        fastrand::u64(..),
    );
}

/// Plays a block sound event at the block centre in the BLOCKS category with a
/// random variant. No-op for an empty event (a silent `SoundType` slot).
fn play_block_sound(audio: &AudioEngine, event: &str, pos: BlockPos, volume: f32, pitch: f32) {
    if event.is_empty() {
        return;
    }
    audio.play_world_sound(
        &SoundRef::event(event),
        CATEGORY_BLOCKS,
        Position::new(pos.x as f64 + 0.5, pos.y as f64 + 0.5, pos.z as f64 + 0.5),
        volume,
        pitch,
        fastrand::u64(..),
    );
}

/// Record an edited block. The caller (`core::dirty_sections_for_block`)
/// expands it into the affected 16³ sections, including neighbour
/// sections/columns when the block is on a boundary.
fn mark_dirty(pos: &BlockPos, dirty: &mut Vec<BlockPos>) {
    if !dirty.contains(pos) {
        dirty.push(*pos);
    }
}

/// `held_item` is the main-hand item id, which some outlines depend on.
pub fn raycast(
    from: DVec3,
    to: DVec3,
    chunks: &ChunkStore,
    block_state_table: BlockStateTable,
    held_item: Option<&str>,
) -> Option<BlockHitResult> {
    raycast_shapes(from, to, chunks, block_state_table, &|data| {
        block_shape::outline_shape_holding_data(data, held_item)
    })
}

/// The first block on the way `from`..`to` whose shape, as `shape_of` gives
/// it, the ray enters (vanilla `BlockGetter.clip` under a
/// `ClipContext.Block`, walking the cells as `traverseBlocks` does).
pub fn raycast_shapes(
    from: DVec3,
    to: DVec3,
    chunks: &ChunkStore,
    block_state_table: BlockStateTable,
    shape_of: &dyn Fn(&crate::world::block::BlockStateData) -> &'static [LocalBox],
) -> Option<BlockHitResult> {
    clip_cells(from, to, &|x, y, z| {
        let data = block_state_table.block_state_data(chunks.get_block_state(x, y, z));
        if data.is_air() {
            return None;
        }
        let offset = data.outline_shape_position(x, y, z);
        let (hit_point, mut face, inside) = clip_shape(from, to, offset, shape_of(data))?;
        // Vanilla `BlockGetter.clipWithInteractionOverride`.
        let interaction = block_shape::interaction_shape(data);
        if let Some((at, at_face, _)) = clip_shape(from, to, offset, interaction)
            && at.distance_squared(from) < hit_point.distance_squared(from)
        {
            face = at_face;
        }
        Some(BlockHitResult {
            block_pos: BlockPos { x, y, z },
            face,
            hit_point,
            inside,
        })
    })
}

/// Vanilla `BlockGetter.traverseBlocks`: the first hit `clip` finds in the
/// cells on the way `from`..`to`.
pub(super) fn clip_cells(
    from: DVec3,
    to: DVec3,
    clip: &dyn Fn(i32, i32, i32) -> Option<BlockHitResult>,
) -> Option<BlockHitResult> {
    if from == to {
        return None;
    }
    // Both ends are drawn out a hair, so a ray along a face picks a side.
    const OVERSHOOT: f64 = -1.0e-7;
    let end = to + (from - to) * OVERSHOOT;
    let start = from + (to - from) * OVERSHOOT;
    let mut cell = start.floor().as_ivec3();
    if let Some(hit) = clip(cell.x, cell.y, cell.z) {
        return Some(hit);
    }
    let delta = end - start;
    let axis = |delta: f64, start: f64| {
        let step = i32::from(delta > 0.0) - i32::from(delta < 0.0);
        let per_cell = if step == 0 {
            f64::MAX
        } else {
            f64::from(step) / delta
        };
        let within = start - start.floor();
        let first = per_cell * if step > 0 { 1.0 - within } else { within };
        (step, per_cell, first)
    };
    let (step_x, per_x, mut next_x) = axis(delta.x, start.x);
    let (step_y, per_y, mut next_y) = axis(delta.y, start.y);
    let (step_z, per_z, mut next_z) = axis(delta.z, start.z);
    while next_x <= 1.0 || next_y <= 1.0 || next_z <= 1.0 {
        if next_x < next_y && next_x < next_z {
            cell.x += step_x;
            next_x += per_x;
        } else if next_x >= next_y && next_y < next_z {
            cell.y += step_y;
            next_y += per_y;
        } else {
            cell.z += step_z;
            next_z += per_z;
        }
        if let Some(hit) = clip(cell.x, cell.y, cell.z) {
            return Some(hit);
        }
    }
    None
}

/// A non-living entity the crosshair can pick (vanilla `isPickable`): an
/// interaction, an end crystal.
pub struct Pickable {
    pub id: i32,
    pub aabb: Aabb,
    pub position: DVec3,
    pub thing: Thing,
}

/// What the crosshair can pick besides the living, and whom of the living it
/// passes over.
#[derive(Default)]
pub struct Pickables {
    pub things: Vec<Pickable>,
    pub passed_over: Vec<i32>,
    /// Whoever is on the same vehicle as the player, that included.
    pub on_board: Vec<i32>,
}

/// Vanilla `LocalPlayer.pick`: what is under the crosshair within the
/// player's ordinary block and entity reach.
#[allow(clippy::too_many_arguments)]
fn pick_in_reach(
    block_registry: &BlockRegistry,
    eye_pos: Position,
    look_dir: LookDirection,
    chunks: &ChunkStore,
    entities: &EntityStore,
    pickables: &Pickables,
    attributes: &AttributeMap,
    creative: bool,
    held_item: Option<&str>,
) -> Option<HitResult> {
    // Raycast blocks out to the larger normal interaction range, then filter
    // the winning hit by its own range.
    let (block_reach, entity_reach) =
        interaction_ranges(attributes, creative, block_registry.protocol());
    let max_dist = block_reach.max(entity_reach);

    let from: DVec3 = eye_pos.into();
    let look = look_dir.view_vector();
    let block_hit = raycast(
        from,
        from + look * max_dist,
        chunks,
        block_registry.block_state_table(),
        held_item,
    );

    let block_dist_sq = block_hit
        .map(|h| h.hit_point.distance_squared(from))
        .unwrap_or(max_dist * max_dist);
    let to = from + look * block_dist_sq.sqrt();

    // `ProjectileUtil.getEntityHitResult`: who is on board with the player is
    // only hit from inside, which a sulfur cube with a block in it can't be.
    let hits = |id: i32, aabb: &Aabb| {
        if aabb.contains(from) {
            let full = |cube: &LivingEntity| {
                cube.entity_type == EntityKind::SulfurCube
                    && cube.equipment(components::EquipmentSlot::Body).is_some()
            };
            !entities.living.get(&id).is_some_and(full)
        } else {
            !pickables.on_board.contains(&id)
        }
    };
    if let Some(hit) = nearest_entity_hit(from, entities, pickables, |id, aabb| {
        clip_entity_box(aabb, from, to).filter(|_| hits(id, aabb))
    }) {
        let dist_sq = hit.location.distance_squared(from);
        if dist_sq < block_dist_sq {
            return (dist_sq < entity_reach * entity_reach).then_some(HitResult::Entity(hit));
        }
    }

    block_hit
        .filter(|hit| hit.hit_point.distance_squared(from) < block_reach * block_reach)
        .map(HitResult::Block)
}

/// `AttackRange.effectiveMinRange` and `effectiveMaxRange` for a player.
fn attack_reach(range: &AttackRange, creative: bool) -> (f64, f64) {
    let (min, max) = if creative {
        (range.min_creative_reach, range.max_creative_reach)
    } else {
        (range.min_reach, range.max_reach)
    };
    (f64::from(min), f64::from(max))
}

/// Vanilla `AttackRange.isInRange` of a point `distance` from the eye.
fn in_attack_range(range: &AttackRange, creative: bool, distance: f64) -> bool {
    let (min, max) = attack_reach(range, creative);
    let margin = f64::from(range.hitbox_margin);
    (min - margin..=max + margin).contains(&distance)
}

/// Vanilla `AttackRange.getClosesetHit` (`ProjectileUtil.getHitEntitiesAlong`
/// against outlines): the nearest entity between the item's least and
/// greatest reach, the latter pushed on by how fast the player moves toward
/// it, or the block in its way. `None` is a miss, for the ordinary pick to
/// take over.
#[allow(clippy::too_many_arguments)]
fn pick_in_attack_range(
    range: &AttackRange,
    block_registry: &BlockRegistry,
    eye_pos: Position,
    look_dir: LookDirection,
    chunks: &ChunkStore,
    entities: &EntityStore,
    pickables: &Pickables,
    attributes: &AttributeMap,
    creative: bool,
    held_item: Option<&str>,
    movement: DVec3,
) -> Option<HitResult> {
    let (min, max) = attack_reach(range, creative);
    let eye: DVec3 = eye_pos.into();
    let look = look_dir.view_vector();
    let reach = max + movement.dot(look).max(0.0);
    let table = block_registry.block_state_table();
    let clip = |from: DVec3, to: DVec3| raycast(from, to, chunks, table, held_item);
    let block_hit = clip(eye, eye + look * reach);
    let block = block_hit
        .filter(|hit| {
            let (block_reach, _) =
                interaction_ranges(attributes, creative, block_registry.protocol());
            hit.hit_point.distance_squared(eye) < block_reach * block_reach
        })
        .map(HitResult::Block);
    if block_hit.is_some_and(|hit| hit.hit_point.distance_squared(eye) < min * min) {
        return block;
    }
    let from = eye + look * min;
    let to = block_hit.map_or(eye + look * reach, |hit| hit.hit_point);
    let margin = f64::from(range.hitbox_margin);
    let entity = nearest_entity_hit(eye, entities, pickables, |_, aabb| {
        clip_entity_box_within(aabb, from, to, margin, |from, to| {
            clip(from, to).map_or(to, |hit| hit.hit_point)
        })
    });
    entity.map(HitResult::Entity).or(block)
}

/// Where the ray `from`..`to` meets an entity's box; `from` itself when it
/// starts inside.
fn clip_entity_box(aabb: &Aabb, from: DVec3, to: DVec3) -> Option<DVec3> {
    if aabb.contains(from) {
        Some(from)
    } else {
        aabb.clip(from, to)
    }
}

/// Vanilla `ProjectileUtil.getManyEntityHitResult` for one entity: as
/// [`clip_entity_box`], but a ray passing within `margin` of the box hits it
/// too, provided no block stands between (`clear_to`: how far a line gets).
fn clip_entity_box_within(
    aabb: &Aabb,
    from: DVec3,
    to: DVec3,
    margin: f64,
    clear_to: impl Fn(DVec3, DVec3) -> DVec3,
) -> Option<DVec3> {
    if let Some(at) = clip_entity_box(aabb, from, to) {
        return Some(at);
    }
    if margin <= 0.0 {
        return None;
    }
    let near = aabb.deflate(-margin).clip(from, to)?;
    let center = (aabb.min + aabb.max) / 2.0;
    aabb.clip(near, clear_to(near, center))
}

/// The entity whose box `clip` hits nearest to `eye`: the living ones and
/// `pickables` (display entities aren't pickable).
fn nearest_entity_hit(
    eye: DVec3,
    entities: &EntityStore,
    pickables: &Pickables,
    clip: impl Fn(i32, &Aabb) -> Option<DVec3>,
) -> Option<EntityHitResult> {
    // `ArmorStand.isPickable`: never a marker.
    let living = entities
        .living
        .iter()
        .filter(|(id, entity)| {
            !entity.is_armor_stand_marker() && !pickables.passed_over.contains(id)
        })
        .map(|(&id, entity)| {
            let lands = entity.entity_type == EntityKind::Player;
            let position = entity.position.into();
            (id, living_entity_aabb(entity), position, None, lands)
        });
    let others = pickables
        .things
        .iter()
        .map(|p| (p.id, p.aabb, p.position, Some(p.thing), p.thing.lands()));
    let mut nearest_dist_sq = f64::MAX;
    let mut nearest = None;
    for (entity_id, aabb, entity_pos, thing, lands) in living.chain(others) {
        let Some(location) = clip(entity_id, &aabb) else {
            continue;
        };
        let dist_sq = location.distance_squared(eye);
        if dist_sq < nearest_dist_sq {
            nearest_dist_sq = dist_sq;
            nearest = Some(EntityHitResult {
                entity_id,
                location,
                entity_pos,
                thing,
                lands,
                distance: eye.distance(eye.clamp(aabb.min, aabb.max)),
            });
        }
    }
    nearest
}

/// How far along the ray vanilla `VoxelShape.clip` probes to decide whether it
/// started inside the shape.
const INSIDE_PROBE_FRACTION: f64 = 0.001;

/// Ports vanilla `VoxelShape.clip`: a ray starting inside the shape hits it at
/// the probe point, otherwise the nearest box entry wins. An empty shape is
/// never hit, so the caller walks on to the next block. Vanilla's
/// degenerate-ray guard is dropped; `raycast` always passes a scaled unit
/// direction.
pub(super) fn clip_shape(
    from: DVec3,
    to: DVec3,
    offset: DVec3,
    boxes: &[LocalBox],
) -> Option<(DVec3, Direction, bool)> {
    if boxes.is_empty() {
        return None;
    }
    let ray = to - from;
    let probe = from + ray * INSIDE_PROBE_FRACTION;

    let starts_inside = boxes
        .iter()
        .any(|&b| Aabb::from_local(b, offset).contains(probe));
    if starts_inside {
        return Some((probe, Direction::approximate_nearest(ray).opposite(), true));
    }

    let (t, face) = aabb::clip_boxes(boxes, offset, from, to)?;
    Some((from + ray * t, face_direction(face), false))
}

/// Vanilla `AABB.getDirection`: a ray entering a box's min face on an axis is
/// travelling positive along it, so the face it hit points back the other way.
fn face_direction(face: Face) -> Direction {
    match (face.axis, face.max) {
        (Axis::X, false) => Direction::West,
        (Axis::X, true) => Direction::East,
        (Axis::Y, false) => Direction::Down,
        (Axis::Y, true) => Direction::Up,
        (Axis::Z, false) => Direction::North,
        (Axis::Z, true) => Direction::South,
    }
}

fn send_action(
    sender: &PacketSender,
    action: Action,
    pos: BlockPos,
    direction: Direction,
    seq: u32,
) {
    sender.send(ServerboundGamePacket::PlayerAction(
        ServerboundPlayerAction {
            action,
            pos: pos.into(),
            direction: direction.into(),
            seq,
        },
    ));
}

/// Reports a swing from using an item, block or entity where the wire
/// version does (`Translation::reports_use_swings`).
pub(crate) fn send_use_swing(sender: &PacketSender, hand: InteractionHand) {
    if crate::net::translate::active().is_none_or(|t| t.reports_use_swings()) {
        send_swing(sender, hand);
    }
}

pub(crate) fn send_swing(sender: &PacketSender, hand: InteractionHand) {
    use azalea_protocol::packets::game::s_swing::ServerboundSwing;
    sender.send(ServerboundGamePacket::Swing(ServerboundSwing { hand }));
}

/// Q / Ctrl+Q, vanilla `LocalPlayer.drop`'s player-action packet.
pub(crate) fn send_drop(sender: &PacketSender, whole_stack: bool) {
    let action = if whole_stack {
        Action::DropAllItems
    } else {
        Action::DropItem
    };
    send_action(sender, action, BlockPos::default(), Direction::Down, 0);
}

/// F, vanilla `Minecraft.handleKeybinds`' offhand swap.
pub(crate) fn send_swap_offhand(sender: &PacketSender) {
    send_action(
        sender,
        Action::SwapItemWithOffhand,
        BlockPos::default(),
        Direction::Down,
        0,
    );
}

#[cfg(test)]
mod tests {
    use glam::dvec3;
    use pomme_protocol::version::NATIVE;

    use super::*;
    use crate::attribute::AttributeSnapshot;
    use crate::mob_effect::{CONDUIT_POWER, HASTE, MobEffectInstance};
    use crate::world::block::{BlockTags, block_tags_for_test};

    #[test]
    fn riptide_is_as_strong_as_its_enchantment_says() {
        use azalea_registry::data::Enchantment;
        let registries = crate::net::known_packs::filled_holder("enchantment");
        let trident = |name: &str, level| {
            let index = registries
                .enchantment
                .map
                .keys()
                .position(|id| id.to_string() == name)
                .expect(name);
            let enchantments = components::Enchantments {
                levels: HashMap::from([(Enchantment::new_raw(index as u32), level)]),
            };
            let stack = ItemStack::new(ItemKind::Trident, 1).with_component(enchantments);
            riptide_strength(stack.as_present().unwrap(), &registries)
        };
        assert_eq!(trident("minecraft:riptide", 1), Some(1.5));
        assert_eq!(trident("minecraft:riptide", 3), Some(3.0));
        assert_eq!(trident("minecraft:loyalty", 3), None);
    }

    #[test]
    fn carried_slot_starts_at_vanilla_zero_and_only_sends_on_change() {
        use crate::net::sender::Outbound;

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sender = PacketSender::new(tx);
        let mut state = InteractionState::new();

        state.ensure_has_sent_carried_item(&sender, 0);
        assert!(rx.try_recv().is_err());

        state.ensure_has_sent_carried_item(&sender, 5);
        let Outbound::Packet(packet) = rx.try_recv().expect("slot change packet") else {
            panic!("expected structured packet");
        };
        let ServerboundGamePacket::SetCarriedItem(packet) = *packet else {
            panic!("expected SetCarriedItem");
        };
        assert_eq!(packet.slot, 5);
    }

    #[test]
    fn hand_render_selection_matches_vanilla() {
        use azalea_inventory::ItemStack;

        let stack = |kind| ItemStackData::new(kind, 1);
        let charged = ItemStack::new(ItemKind::Crossbow, 1)
            .with_component(ChargedProjectiles {
                items: vec![ItemStack::new(ItemKind::Arrow, 1)],
            })
            .as_present()
            .cloned()
            .unwrap();
        let (stone, bow, crossbow, totem) = (
            stack(ItemKind::Stone),
            stack(ItemKind::Bow),
            stack(ItemKind::Crossbow),
            stack(ItemKind::TotemOfUndying),
        );
        let main = InteractionHand::MainHand;
        let off = InteractionHand::OffHand;
        let cases = [
            (&stone, &totem, None, HandRenderSelection::BOTH),
            (&charged, &totem, None, HandRenderSelection::MAIN_ONLY),
            (&crossbow, &totem, None, HandRenderSelection::BOTH),
            (&stone, &charged, None, HandRenderSelection::BOTH),
            (
                &stone,
                &charged,
                Some((main, ItemKind::Apple)),
                HandRenderSelection::MAIN_ONLY,
            ),
            (
                &stone,
                &bow,
                Some((off, ItemKind::Bow)),
                HandRenderSelection::OFF_ONLY,
            ),
            (
                &bow,
                &totem,
                Some((main, ItemKind::Bow)),
                HandRenderSelection::MAIN_ONLY,
            ),
            (
                &stack(ItemKind::Spyglass),
                &totem,
                Some((main, ItemKind::Spyglass)),
                HandRenderSelection::NONE,
            ),
        ];
        for (i, (main, off, using, expected)) in cases.into_iter().enumerate() {
            assert_eq!(
                hand_render_selection(Some(main), Some(off), using),
                expected,
                "case {i}"
            );
        }
    }

    /// `AttackRange` of a spear: 2 to 4.5 blocks, an eighth of a block
    /// either way, and a ray passing that near an entity's box hits it
    /// unless a block is between.
    #[test]
    fn a_spear_reaches_by_its_own_range() {
        let range = attack_range(&ItemStackData::new(ItemKind::IronSpear, 1)).unwrap();
        assert_eq!(attack_reach(&range, false), (2.0, 4.5));
        assert_eq!(attack_reach(&range, true), (2.0, 6.5));
        for (distance, survival, creative) in [
            (1.8, false, false),
            (1.9, true, true),
            (4.6, true, true),
            (4.7, false, true),
            (6.7, false, false),
        ] {
            assert_eq!(in_attack_range(&range, false, distance), survival);
            assert_eq!(in_attack_range(&range, true, distance), creative);
        }
        assert!(attack_range(&ItemStackData::new(ItemKind::IronSword, 1)).is_none());

        let aabb = Aabb::new(DVec3::new(0.0, 0.0, 3.0), DVec3::new(1.0, 1.0, 4.0));
        let (from, to) = (DVec3::new(1.1, 0.5, 2.0), DVec3::new(1.1, 0.5, 4.5));
        let open = |_, to| to;
        assert!(clip_entity_box(&aabb, from, to).is_none());
        let hit = clip_entity_box_within(&aabb, from, to, 0.125, open).unwrap();
        assert!((hit.z - 3.0).abs() < 0.2, "{hit}");
        assert!(clip_entity_box_within(&aabb, from, to, 0.05, open).is_none());
        assert!(clip_entity_box_within(&aabb, from, to, 0.125, |from, _| from).is_none());
    }

    /// `LivingEntity.onKineticHit`: a hit within ten ticks of the last is
    /// neither felt nor heard.
    #[test]
    fn a_landed_charge_is_felt_every_half_second() {
        let mut state = InteractionState::new();
        assert_eq!(state.ticks_since_kinetic_hit(0.5), 0.0);
        assert!(state.on_kinetic_hit());
        assert_eq!(state.ticks_since_kinetic_hit(0.5), 0.5);
        for _ in 0..10 {
            state.tick_player_state(true, None);
        }
        assert!(!state.on_kinetic_hit());
        state.tick_player_state(true, None);
        assert!(state.on_kinetic_hit());
    }

    fn eating_apple(hand: InteractionHand) -> ActiveUse {
        ActiveUse {
            hand,
            kind: ItemKind::Apple,
            anim: ItemUseAnimation::Eat,
            bundle: None,
            sound: SoundRef::event("entity.generic.eat"),
            has_particles: true,
            texture: "item/apple".to_string(),
            use_effects: UseEffects::default(),
            duration: 32,
            remaining: 12,
            held: false,
            kinetic: None,
        }
    }

    #[test]
    fn only_the_swinging_arm_swings() {
        let mut state = InteractionState::new();
        state.start_swing(InteractionHand::OffHand);
        state.update_swing();
        state.update_swing();
        assert!(state.swing_progress(InteractionHand::OffHand, 1.0) > 0.0);
        assert_eq!(state.swing_progress(InteractionHand::MainHand, 1.0), 0.0);
    }

    #[test]
    fn only_the_used_hand_animates() {
        let mut state = InteractionState::new();
        state.using_item = Some(eating_apple(InteractionHand::OffHand));
        assert!(state.use_animation(InteractionHand::OffHand, 0.0).is_some());
        assert!(
            state
                .use_animation(InteractionHand::MainHand, 0.0)
                .is_none()
        );
    }

    #[test]
    fn respawn_resets_player_owned_interaction_transients() {
        let mut state = InteractionState::new();
        state.swinging = true;
        state.swing_time = 4;
        state.attack_anim = 0.8;
        state.o_attack_anim = 0.6;
        state.attack_strength_ticker = 7;
        state.last_item_in_main_hand = Some(ItemStackData::new(ItemKind::Stone, 1));
        state.using_item = Some(eating_apple(InteractionHand::MainHand));

        state.reset_player_transients_for_respawn();

        assert!(!state.swinging);
        assert_eq!(state.swing_time, 0);
        assert_eq!(state.attack_anim, 0.0);
        assert_eq!(state.o_attack_anim, 0.0);
        assert_eq!(state.attack_strength_ticker, 0);
        assert!(state.last_item_in_main_hand.is_none());
        assert!(state.using_item.is_none());
    }

    /// Adventure mode digs only what the item in hand names, by id, by tag
    /// or by a property's value; spectators dig nothing, the rest anything.
    #[test]
    fn game_modes_restrict_digging() {
        use azalea_inventory::ItemStack;
        use components::{
            AdventureModePredicate, BlockPredicate, BlockStatePropertyMatcher,
            BlockStateValueMatcher, CanBreak,
        };

        let mut registry = BlockRegistry::native();
        let table = registry.block_state_table();
        let id_of = |name: &str| {
            (0..)
                .find(|&id| table.registry_name(id) == Some(name))
                .unwrap()
        };
        registry.replace_tags(vec![(
            "minecraft:logs".to_owned(),
            vec![id_of("oak_log") as i32],
        )]);
        let state = |name: &str| table.first_state_of(name).unwrap();
        let pickaxe = |blocks, properties| {
            let predicate = AdventureModePredicate {
                predicates: vec![BlockPredicate {
                    blocks,
                    properties,
                    nbt: None,
                }],
            };
            let stack =
                ItemStack::new(ItemKind::DiamondPickaxe, 1).with_component(CanBreak { predicate });
            stack.as_present().unwrap().clone()
        };
        let restricted = |mode, held: Option<&ItemStackData>, name: &str| {
            block_action_restricted(mode, held, state(name), &registry)
        };

        assert!(!restricted(0, None, "stone") && !restricted(1, None, "stone"));
        assert!(restricted(2, None, "stone") && restricted(3, None, "stone"));
        let stone = pickaxe(
            Some(HolderSet::Direct {
                contents: vec![azalea_registry::builtin::BlockKind::Stone],
            }),
            None,
        );
        assert!(!restricted(2, Some(&stone), "stone"));
        assert!(restricted(2, Some(&stone), "dirt"));
        assert!(restricted(3, Some(&stone), "stone"));
        let logs = pickaxe(
            Some(HolderSet::Named {
                key: "minecraft:logs".into(),
                contents: Vec::new(),
            }),
            None,
        );
        assert!(!restricted(2, Some(&logs), "oak_log"));
        assert!(restricted(2, Some(&logs), "stone"));
        let ripe = |min: &str| {
            pickaxe(
                None,
                Some(vec![BlockStatePropertyMatcher {
                    name: "age".to_owned(),
                    value_matcher: BlockStateValueMatcher::Range {
                        min: Some(min.to_owned()),
                        max: None,
                    },
                }]),
            )
        };
        assert!(!restricted(2, Some(&ripe("0")), "wheat"));
        assert!(restricted(2, Some(&ripe("1")), "wheat"));
        assert!(restricted(2, Some(&ripe("0")), "stone"));
    }

    #[test]
    fn synced_using_item_flag_clears_server_stopped_use() {
        let mut state = InteractionState::new();
        state.using_item = Some(eating_apple(InteractionHand::MainHand));

        let main = InteractionHand::MainHand;
        state.sync_using_item_flag(true, main, None);
        assert!(state.using_item.is_some());
        state.sync_using_item_flag(false, main, None);
        assert!(state.using_item.is_none());

        // The server's word on a use begins one, but not with an empty hand.
        state.sync_using_item_flag(true, main, None);
        assert!(state.using_item.is_none());
        let bow = ItemStackData::new(ItemKind::Bow, 1);
        state.sync_using_item_flag(true, InteractionHand::OffHand, Some(&bow));
        let using = state.using_item.as_ref().unwrap();
        assert_eq!(
            (using.hand, using.duration),
            (InteractionHand::OffHand, 72_000)
        );
    }

    #[test]
    fn dead_player_heartbeat_stops_swing_on_removal_tick_but_not_attack_cooldown() {
        let mut state = InteractionState::new();
        state.swinging = true;
        state.swing_time = 0;
        state.attack_strength_ticker = 0;

        state.tick_dead_player_state(None, true);
        assert_eq!(state.swing_time, 1);
        assert_eq!(state.attack_strength_ticker, 1);

        state.tick_dead_player_state(None, false);
        assert_eq!(
            state.swing_time, 1,
            "Player.aiStep must be skipped on the tick-20 removal tick"
        );
        assert_eq!(
            state.attack_strength_ticker, 2,
            "Player.tick state after super.tick still advances once on the removal tick"
        );
    }

    /// Vanilla `isSameItemSameComponents`: count never matters, the item type
    /// does, and the empty hand only matches itself.
    #[test]
    fn item_comparison_ignores_count() {
        let a = ItemStackData::new(ItemKind::Stone, 1);
        assert!(same_item_same_components(
            Some(&a),
            Some(&ItemStackData::new(ItemKind::Stone, 64))
        ));
        assert!(!same_item_same_components(
            Some(&a),
            Some(&ItemStackData::new(ItemKind::Dirt, 1))
        ));
        assert!(!same_item_same_components(Some(&a), None));
        assert!(same_item_same_components(None, None));
    }

    #[test]
    fn pick_dispatches_current_target_and_ignores_miss() {
        use crate::net::sender::Outbound;

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sender = PacketSender::new(tx);
        let mut interaction = InteractionState::new();

        interaction.target = Some(HitResult::Block(BlockHitResult {
            block_pos: BlockPos::new(-1, 64, 3),
            face: Direction::North,
            hit_point: DVec3::ZERO,
            inside: false,
        }));
        interaction.pick_block_or_entity(&sender, true);
        match rx.try_recv().expect("block pick packet") {
            Outbound::Raw(bytes) => {
                assert_eq!(bytes, wire::encode_pick_item_from_block(-1, 64, 3, true))
            }
            _ => panic!("pick packet must use raw encoding"),
        }

        interaction.target = Some(HitResult::Entity(EntityHitResult {
            entity_id: 300,
            location: DVec3::ZERO,
            entity_pos: DVec3::ZERO,
            thing: None,
            lands: false,
            distance: 1.0,
        }));
        interaction.pick_block_or_entity(&sender, false);
        match rx.try_recv().expect("entity pick packet") {
            Outbound::Raw(bytes) => {
                assert_eq!(bytes, wire::encode_pick_item_from_entity(300, false));
            }
            _ => panic!("pick packet must use raw encoding"),
        }

        interaction.target = None;
        interaction.pick_block_or_entity(&sender, false);
        assert!(matches!(
            rx.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));
    }

    #[test]
    fn ray_over_partial_block_misses_but_ray_onto_it_hits() {
        let slab_height = 0.5;
        let block = DVec3::ZERO;
        let bottom_slab: [LocalBox; 1] = [[0.0, 0.0, 0.0, 1.0, slab_height, 1.0]];
        let origin = dvec3(-1.0, 1.5, 0.5);

        let over_the_slab = origin + dvec3(4.0, -1.4, 0.0);
        let slab_hit = clip_shape(origin, over_the_slab, block, &bottom_slab);
        assert!(slab_hit.is_none());

        let onto_the_slab = origin + dvec3(3.0, -2.75, 0.0);
        let (hit_point, face, _) = clip_shape(origin, onto_the_slab, block, &bottom_slab).unwrap();
        let tolerance = 1e-9;
        let is_on_slab_surface = (hit_point.y - slab_height).abs() < tolerance;
        assert!(is_on_slab_surface, "hit {hit_point:?}");
        assert_eq!(face, Direction::Up);
    }

    /// Vanilla `VoxelShape.clip` reports the inside case at the probe point,
    /// not at the ray's origin.
    #[test]
    fn ray_starting_inside_partial_block_hits_immediately() {
        let block = DVec3::ZERO;
        let bottom_slab: [LocalBox; 1] = [[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]];
        let inside_the_slab = dvec3(0.5, 0.25, 0.5);
        let ray = dvec3(0.0, -4.0, 0.0);

        let (hit_point, face, inside) =
            clip_shape(inside_the_slab, inside_the_slab + ray, block, &bottom_slab).unwrap();
        assert!(inside);
        assert_eq!(hit_point, inside_the_slab + ray * INSIDE_PROBE_FRACTION);
        assert_eq!(face, Direction::Up);
    }

    /// Vanilla clips straight through an empty shape (`LiquidBlock.getShape`),
    /// so the caller walks on to the block behind it.
    /// Looking down into a cauldron, a click has the top's face although the
    /// ray ends on the inside of a wall, and into a composter as well.
    #[test]
    fn a_click_into_a_hollow_block_has_the_top_face() {
        let table = BlockStateTable::native();
        for (name, y) in [("cauldron", 0.9), ("composter", 0.6)] {
            let chunks = ChunkStore::with_origin_chunk();
            chunks.set_block_state(0, 0, 0, table.first_state_of(name).unwrap(), table);
            let from = dvec3(0.5, 2.0, 0.5);
            let on_wall = dvec3(0.875, y, 0.5);
            let to = from + (on_wall - from) * 1.5;
            let hit = raycast(from, to, &chunks, table, None).unwrap();
            assert_eq!(hit.face, Direction::Up, "{name}");
        }
    }

    #[test]
    fn ray_passes_through_an_empty_shape() {
        let block = DVec3::ZERO;
        let from = dvec3(0.5, 2.0, 0.5);
        assert!(clip_shape(from, from + dvec3(0.0, -4.0, 0.0), block, &[]).is_none());
    }

    fn set_attribute(attributes: &mut AttributeMap, attribute: AttributeKind, base: f64) {
        assert!(attributes.apply_snapshot(&AttributeSnapshot {
            attribute,
            base,
            modifiers: vec![],
        }));
    }

    fn effects(entries: &[(u32, i32)]) -> ActiveMobEffects {
        let mut effects = ActiveMobEffects::default();
        for &(effect_id, amplifier) in entries {
            effects.update(MobEffectInstance {
                effect_id,
                amplifier,
                duration: 200,
                ambient: false,
                show_icon: true,
            });
        }
        effects
    }

    /// `destroy_speed` on the ground, dry, on the native protocol.
    fn native_speed(speed: f32, attributes: &AttributeMap, effects: &ActiveMobEffects) -> f32 {
        destroy_speed(
            speed,
            true,
            attributes,
            effects,
            false,
            NATIVE.protocol,
            LegacyMiningEnchantments::default(),
        )
    }

    #[test]
    fn attack_delay_uses_synced_attack_speed_attribute() {
        let mut attributes = AttributeMap::player();
        set_attribute(&mut attributes, AttributeKind::AttackSpeed, 1.6);
        assert_eq!(attack_strength_delay(&attributes), 12.5);
    }

    #[test]
    fn destroy_speed_matches_vanilla_modifier_order() {
        let mut attributes = AttributeMap::player();
        set_attribute(&mut attributes, AttributeKind::MiningEfficiency, 3.0);
        set_attribute(&mut attributes, AttributeKind::BlockBreakSpeed, 2.0);
        let effects = effects(&[(HASTE, 1), (MINING_FATIGUE, 0)]);

        // (6 + 3) * haste 1.4 * fatigue 0.3 * break 2 * submerged 0.2 / airborne 5
        let speed = destroy_speed(
            6.0,
            false,
            &attributes,
            &effects,
            true,
            NATIVE.protocol,
            LegacyMiningEnchantments::default(),
        );
        assert!((speed - 0.3024).abs() < 1.0e-6, "speed={speed}");
    }

    #[test]
    fn mining_efficiency_only_applies_when_tool_speed_exceeds_one() {
        let mut attributes = AttributeMap::player();
        set_attribute(&mut attributes, AttributeKind::MiningEfficiency, 100.0);
        let effects = ActiveMobEffects::default();

        assert_eq!(native_speed(1.0, &attributes, &effects), 1.0);
        assert_eq!(native_speed(2.0, &attributes, &effects), 102.0);
    }

    #[test]
    fn conduit_power_uses_same_dig_speed_multiplier_as_haste() {
        let effects = effects(&[(CONDUIT_POWER, 2)]);
        assert_eq!(native_speed(2.0, &AttributeMap::player(), &effects), 3.2);
    }

    #[test]
    fn legacy_mining_uses_direct_efficiency_and_aqua_affinity() {
        let mut attributes = AttributeMap::player();
        set_attribute(&mut attributes, AttributeKind::BlockBreakSpeed, 2.0);
        let effects = ActiveMobEffects::default();
        let legacy = LegacyMiningEnchantments {
            efficiency: 3,
            aqua_affinity: false,
        };

        // (6 + 3^2 + 1) * break 2 / underwater 5
        assert_eq!(
            destroy_speed(6.0, true, &attributes, &effects, true, 766, legacy),
            6.4
        );
        assert_eq!(
            destroy_speed(
                6.0,
                true,
                &attributes,
                &effects,
                true,
                766,
                LegacyMiningEnchantments {
                    aqua_affinity: true,
                    ..legacy
                },
            ),
            32.0
        );
        // 1.20.4 predates BLOCK_BREAK_SPEED.
        assert_eq!(
            destroy_speed(6.0, true, &attributes, &effects, false, 765, legacy),
            16.0
        );
    }

    #[test]
    fn legacy_creative_entity_reach_is_preserved_before_range_attributes() {
        let attributes = AttributeMap::player();
        assert_eq!(interaction_ranges(&attributes, false, 765), (4.5, 3.0));
        assert_eq!(interaction_ranges(&attributes, true, 765), (5.0, 6.0));
        assert_eq!(
            interaction_ranges(&attributes, true, NATIVE.protocol),
            (4.5, 3.0)
        );
    }

    fn seed_standard_tool_tags(
        block_state_table: BlockStateTable,
    ) -> (BlockTags, Vec<(String, Vec<i32>)>) {
        let entries: &[(&str, &[&str])] = &[
            ("mineable/pickaxe", &["stone"]),
            ("mineable/shovel", &["dirt"]),
            ("mineable/axe", &["oak_log"]),
            ("mineable/hoe", &["hay_block"]),
            ("incorrect_for_wooden_tool", &[]),
            ("incorrect_for_stone_tool", &[]),
            ("incorrect_for_copper_tool", &[]),
            ("incorrect_for_iron_tool", &[]),
            ("incorrect_for_diamond_tool", &[]),
            ("incorrect_for_gold_tool", &[]),
            ("incorrect_for_netherite_tool", &[]),
            ("sword_instantly_mines", &[]),
            ("sword_efficient", &[]),
        ];
        let tags = block_tags_for_test(block_state_table, entries);
        let names: Vec<_> = (0..)
            .map_while(|id| block_state_table.registry_name(id))
            .collect();
        let raw_tags = entries
            .iter()
            .map(|(tag, blocks)| {
                let ids = blocks
                    .iter()
                    .map(|block| names.iter().position(|name| name == block).unwrap() as i32)
                    .collect();
                (format!("minecraft:{tag}"), ids)
            })
            .collect();
        (tags, raw_tags)
    }

    #[test]
    fn runtime_destroy_progress_differs_by_tool() {
        let block_state_table = BlockStateTable::native();
        let (_, tags) = seed_standard_tool_tags(block_state_table);
        let stone = block_state_table
            .first_state_of("stone")
            .expect("stone state");
        let mut block_registry = BlockRegistry::native();
        block_registry.replace_tags(tags);
        let attributes = AttributeMap::player();
        let effects = ActiveMobEffects::default();
        let progress = |kind: Option<ItemKind>| {
            let stack = kind.map(|kind| ItemStackData::new(kind, 1));
            destroy_progress(
                &block_registry,
                stone,
                true,
                false,
                stack.as_ref(),
                &attributes,
                &effects,
                false,
                LegacyMiningEnchantments::default(),
            )
        };
        let hand_progress = progress(None);
        let wooden_progress = progress(Some(ItemKind::WoodenPickaxe));
        let iron_progress = progress(Some(ItemKind::IronPickaxe));

        assert!(hand_progress < wooden_progress);
        assert!(wooden_progress < iron_progress);
    }

    #[test]
    fn standard_pickaxe_tiers_match_vanilla_26_2_speeds() {
        let (tags, _) = seed_standard_tool_tags(BlockStateTable::native());
        for (kind, expected) in [
            (ItemKind::WoodenPickaxe, 2.0),
            (ItemKind::StonePickaxe, 4.0),
            (ItemKind::CopperPickaxe, 5.0),
            (ItemKind::IronPickaxe, 6.0),
            (ItemKind::DiamondPickaxe, 8.0),
            (ItemKind::GoldenPickaxe, 12.0),
            (ItemKind::NetheritePickaxe, 9.0),
        ] {
            let stack = ItemStackData::new(kind, 1);
            let tool =
                stack_tool(&stack, NATIVE.protocol).expect("pickaxe has a native tool component");
            assert_eq!(tool.mining_speed("stone", &tags), expected, "{kind:?}");
        }
    }

    #[test]
    fn standard_tool_families_use_native_block_tags() {
        let (tags, _) = seed_standard_tool_tags(BlockStateTable::native());
        for (item, block_name, expected) in [
            (ItemKind::IronPickaxe, "stone", 6.0),
            (ItemKind::IronShovel, "dirt", 6.0),
            (ItemKind::IronAxe, "oak_log", 6.0),
            (ItemKind::IronHoe, "hay_block", 6.0),
            (ItemKind::IronSword, "cobweb", 15.0),
        ] {
            let stack = ItemStackData::new(item, 1);
            let tool = stack_tool(&stack, NATIVE.protocol)
                .expect("standard tool has a native tool component");
            assert_eq!(tool.mining_speed(block_name, &tags), expected, "{item:?}");
        }
    }

    #[test]
    fn iron_pickaxe_default_tool_uses_native_tags() {
        let (tags, _) = seed_standard_tool_tags(BlockStateTable::native());
        let pickaxe = ItemStackData::new(ItemKind::IronPickaxe, 1);
        let tool = stack_tool(&pickaxe, NATIVE.protocol)
            .expect("iron pickaxe has a native tool component");
        assert_eq!(tool.mining_speed("stone", &tags), 6.0);
        assert!(tool.correct_for_drops("stone", &tags, NATIVE.protocol));
        assert_eq!(tool.mining_speed("dirt", &tags), 1.0);
        assert!(!tool.correct_for_drops("dirt", &tags, NATIVE.protocol));
    }
}
