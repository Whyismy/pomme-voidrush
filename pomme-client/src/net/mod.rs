mod advancement_wire;
#[cfg(test)]
mod azalea_compat;
mod block_wire;
pub(crate) mod capture;
pub(crate) mod chat;
pub(crate) mod chat_security;
pub mod chunk_batch;
pub(crate) mod chunk_wire;
pub mod commands;
pub mod conn;
pub mod connection;
mod container_wire;
pub(crate) mod cookies;
mod dialog;
mod entity_data;
mod entity_wire;
mod environment_wire;
pub mod handler;
pub(crate) mod http;
mod hud_wire;
pub mod item_codec;
#[cfg(test)]
mod join_order;
pub mod known_packs;
mod lifecycle_wire;
mod map_wire;
#[cfg(test)]
mod menu_corpus;
#[cfg(test)]
mod outbound_corpus;
mod player_info_wire;
mod player_wire;
mod recipe_wire;
mod registry_wire;
pub mod resolve;
mod scoreboard_wire;
pub mod sender;
mod session;
mod sound_wire;
pub mod stream;
pub mod translate;
#[cfg(test)]
mod wire_corpus;

use std::sync::Arc;

use azalea_block::BlockState;
use azalea_inventory::ItemStack;
use azalea_inventory::components::EquipmentSlot;
use azalea_registry::builtin::{BlockEntityKind, EntityKind};
use glam::DVec3;
use simdnbt::owned::NbtCompound;

use crate::entity::MetaValue;
use crate::entity::components::Position;
use crate::entity::villager::{VillagerKind, VillagerProfession};
use crate::position::{BlockPos, ChunkPos};
use crate::world::chunk::HeightmapKind;

/// A packet's per-column light payload (chunk load or standalone update):
/// present sections listed in `*_updates`, selected by `*_y_mask`, with
/// `empty_*_y_mask` marking explicitly-zero sections.
pub struct PacketLightData {
    pub sky_updates: Arc<Box<[Box<[u8]>]>>,
    pub block_updates: Arc<Box<[Box<[u8]>]>>,
    pub sky_y_mask: crate::world::light::BitSet,
    pub block_y_mask: crate::world::light::BitSet,
    pub empty_sky_y_mask: crate::world::light::BitSet,
    pub empty_block_y_mask: crate::world::light::BitSet,
}

/// Decodes a native game packet with `read`, which returns `None` for the
/// packets it doesn't own; a frame with bytes left over is malformed.
fn read_raw_packet<P>(
    packet_id: u32,
    payload: &[u8],
    read: impl FnOnce(
        &str,
        &mut pomme_protocol::codec::Reader,
    ) -> Option<pomme_protocol::codec::DecodeResult<P>>,
) -> Option<pomme_protocol::codec::DecodeResult<P>> {
    use pomme_protocol::{Direction, PacketTable, Phase};

    let name = PacketTable::native().name_of(Phase::Game, Direction::Clientbound, packet_id)?;
    let mut r = pomme_protocol::codec::Reader::new(payload);
    Some(read(name, &mut r)?.and_then(|packet| {
        r.ensure_eof()?;
        Ok(packet)
    }))
}

/// A `GameType` id as the client stores it; `GameType.byId` maps an unknown id
/// to SURVIVAL.
fn game_type(id: u32) -> u8 {
    if id <= 3 { id as u8 } else { 0 }
}

/// An optional field converted with `convert`, which failing drops the
/// packet.
fn present<T, U>(value: Option<T>, convert: impl FnOnce(T) -> Option<U>) -> Option<Option<U>> {
    match value {
        Some(value) => convert(value).map(Some),
        None => Some(None),
    }
}

/// `ClientboundGameEventPacket`'s weather changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Weather {
    StartRaining,
    StopRaining,
    RainLevel(f32),
    ThunderLevel(f32),
}

/// A dimension type's fields the client uses, from login and respawn.
pub struct DimensionInfo {
    pub height: u32,
    pub min_y: i32,
    pub has_skylight: bool,
    pub cardinal_light: crate::world::block::model::CardinalLightType,
    /// Dimension-type `ambient_light`, the lightmap's floor.
    pub ambient_light: f32,
    /// The `world_clock` driving this dimension's day time.
    pub default_clock: Option<String>,
    /// The level is superflat (`ClientLevelData.isFlat`), which drops its
    /// horizon and void darkness to the world's floor.
    pub flat: bool,
    /// The lightmap's and the sky's attribute layers.
    pub environment: Box<crate::world::environment::Environment>,
    /// The dimension a respawn names: whoever is in it already keeps the
    /// level (`handleRespawn`).
    pub respawn_in: Option<String>,
}

/// The events `next` hands out, those that came [`NetworkEvent::Together`]
/// singly as well.
pub struct OneByOne<F> {
    next: F,
    rest: std::vec::IntoIter<NetworkEvent>,
}

impl<F: FnMut() -> Option<NetworkEvent>> OneByOne<F> {
    pub fn new(next: F) -> Self {
        Self {
            next,
            rest: Vec::new().into_iter(),
        }
    }
}

impl<F: FnMut() -> Option<NetworkEvent>> Iterator for OneByOne<F> {
    type Item = NetworkEvent;

    fn next(&mut self) -> Option<NetworkEvent> {
        loop {
            if let Some(event) = self.rest.next() {
                return Some(event);
            }
            match (self.next)()? {
                NetworkEvent::Together(events) => self.rest = events.into_iter(),
                event => return Some(event),
            }
        }
    }
}

pub enum NetworkEvent {
    /// Everything one packet did, or a whole bundle of them, which no tick may
    /// fall into: vanilla handles a packet, and a `ClientboundBundlePacket`,
    /// in one go. Read by way of [`OneByOne`].
    Together(Vec<NetworkEvent>),
    /// A reply found on the network thread that vanilla gives from the main
    /// one, in turn with the packets around it.
    Answer(sender::Outbound),
    /// Ordered before login/configuration events on both transports.
    ProtocolSelected {
        protocol: i32,
    },
    Connected,
    Registries(Arc<azalea_core::registry_holder::RegistryHolder>),
    /// The `minecraft:dialog` registry with its tags, sent with `Registries`
    /// and again whenever a tag update replaces the dialog tags.
    DialogRegistry(Arc<crate::ui::server_dialog::DialogRegistry>),
    ItemTags(crate::recipe::ItemTags),
    /// The enchantments' tags, by protocol id.
    EnchantmentTags(std::collections::HashMap<String, Vec<usize>>),
    BlockTags {
        tags: Vec<(String, Vec<i32>)>,
    },
    BiomeColors {
        colors: std::collections::HashMap<u32, crate::renderer::chunk::mesher::BiomeClimate>,
    },
    /// `LEVEL_CHUNKS_LOAD_START`: the server has started sending the level.
    LevelChunksLoadStart,
    /// The way out of the End was taken; the server waits for a respawn.
    WinGame,
    /// The `immediate_respawn` game rule changed: whether dying shows a screen.
    ShowDeathScreen(bool),
    DimensionInfo(DimensionInfo),
    ChunkLoaded {
        pos: ChunkPos,
        data: Arc<Box<[u8]>>,
        heightmaps: Vec<(HeightmapKind, Box<[u64]>)>,
        light: PacketLightData,
    },
    /// Standalone server light correction (`ClientboundLightUpdate`).
    LightUpdate {
        pos: ChunkPos,
        light: PacketLightData,
    },
    ChunkUnloaded {
        pos: ChunkPos,
    },
    /// Each column's new biome containers, one per section.
    ChunkBiomes {
        chunks: Vec<(ChunkPos, Box<[u8]>)>,
    },
    ChunkCacheCenter {
        x: i32,
        z: i32,
    },
    Ping {
        id: u32,
    },
    PlayerPosition {
        /// Teleport id to acknowledge.
        id: u32,
        change: pomme_protocol::entity::PositionMoveRotation,
        relative: pomme_protocol::entity::Relative,
    },
    PlayerRotation {
        y_rot: f32,
        relative_y: bool,
        x_rot: f32,
        relative_x: bool,
    },
    /// `ClientboundSelectAdvancementsTabPacket`.
    SelectAdvancementsTab(Option<String>),
    /// `ClientboundAwardStatsPacket`: each stat's type, its value's id in
    /// the native registry, and its count.
    AwardStats(Vec<(crate::ui::stats::StatType, u32, i32)>),
    /// `ClientboundTickingStatePacket`.
    TickingState {
        tick_rate: f32,
        frozen: bool,
    },
    /// `ClientboundTickingStepPacket`.
    TickingStep {
        steps: u32,
    },
    /// One of the world border's packets.
    WorldBorder(crate::world::border::BorderUpdate),
    /// `ClientboundPlayerLookAtPacket`: face a point, or an entity.
    PlayerLookAt {
        from_eyes: bool,
        target: glam::DVec3,
        entity: Option<(i32, bool)>,
    },
    /// `ClientboundBlockDestructionPacket`: entity `id` has the block at
    /// `pos` broken to a stage (0 to 9), or no longer.
    BlockDestruction {
        id: i32,
        pos: BlockPos,
        progress: u8,
    },
    PlayerHealth {
        health: f32,
        food: u32,
        saturation: f32,
    },
    /// `ClientboundCooldownPacket`: see [`crate::player::cooldowns`].
    ItemCooldown {
        group: String,
        duration: i32,
    },
    PlayerExperience {
        progress: f32,
        level: i32,
    },
    UpdateMobEffect {
        entity_id: i32,
        effect: crate::mob_effect::MobEffectInstance,
    },
    RemoveMobEffect {
        entity_id: i32,
        effect_id: u32,
    },
    ClearMobEffects,
    SetPassengers {
        vehicle: i32,
        passengers: Vec<i32>,
    },
    EntityEquipment {
        entity_id: i32,
        slots: Vec<(EquipmentSlot, ItemStack)>,
    },
    Waypoint {
        operation: azalea_protocol::packets::game::c_waypoint::WaypointOperation,
        waypoint: azalea_protocol::packets::game::c_waypoint::TrackedWaypoint,
    },
    EntityAttributesUpdate {
        entity_id: i32,
        snapshots: Vec<crate::attribute::AttributeSnapshot>,
    },
    ContainerContent {
        container_id: i32,
        items: Vec<ItemStack>,
        carried: ItemStack,
        state_id: u32,
    },
    ContainerSlot {
        container_id: i32,
        index: u16,
        item: ItemStack,
        state_id: u32,
    },
    /// `SetPlayerInventory`, indexed by vanilla `Inventory` slot.
    PlayerInventorySlot {
        index: u32,
        item: ItemStack,
    },
    HeldSlot {
        slot: u8,
    },
    /// A menu data value (furnace lit/cook progress, etc.).
    ContainerData {
        container_id: i32,
        id: u16,
        value: u16,
    },
    /// Entity events 24 to 28 (`LocalPlayer.handleEntityEvent`): the
    /// permission level the server grants a player, 0 to 4.
    PermissionLevel {
        id: i32,
        level: u8,
    },
    /// An entity status the client answers with particles or a sound.
    EntityStatus {
        id: i32,
        status: crate::entity::status::EntityStatus,
    },
    /// `ClientboundMountScreenOpenPacket`: the inventory of the mount
    /// `entity`, three rows of `columns` after its saddle and armor.
    MountScreenOpen {
        container_id: i32,
        columns: u32,
        entity: i32,
    },
    /// `ClientboundOpenBookPacket`: read the book in that hand.
    OpenBook {
        off_hand: bool,
    },
    /// The open merchant menu's trades (`ClientboundMerchantOffersPacket`).
    MerchantOffers {
        container_id: i32,
        offers: Vec<crate::ui::merchant::Offer>,
        level: u32,
        xp: u32,
        show_progress: bool,
        can_restock: bool,
    },
    OpenScreen {
        container_id: i32,
        menu_type: azalea_registry::builtin::MenuKind,
        title: String,
    },
    ContainerClosed,
    CursorItem {
        item: ItemStack,
    },
    ChatMessage {
        /// Preserves keybind references for resolution using the app's current
        /// bindings.
        component: Box<crate::chat_component::Component>,
        /// Same bound chat type decorated from the signed body with unsigned
        /// content removed, for Vanilla's `onlyShowSecureChat` path.
        secure_component: Option<Box<crate::chat_component::Component>>,
        missing_profile_component: Option<Box<crate::chat_component::Component>>,
        signature: Option<[u8; 256]>,
        sender_uuid: Option<uuid::Uuid>,
        signed_body: Option<crate::net::chat_security::SignedChatBody>,
        source: crate::ui::chat::ChatMessageSource,
        tag: Option<crate::ui::chat::ChatMessageTag>,
    },
    DeleteChatMessage {
        signature: [u8; 256],
    },
    ActionBar {
        component: crate::chat_component::Component,
    },
    ServerLinks {
        links: Vec<crate::ui::server_dialog::ServerLink>,
    },
    ShowDialog {
        dialog: crate::ui::server_dialog::DialogReference,
    },
    ClearDialog,
    /// The configuration phase's code of conduct, waiting to be accepted.
    CodeOfConduct {
        text: String,
    },
    BossBarUpdate {
        id: uuid::Uuid,
        op: crate::ui::boss_bar::BossBarOp,
    },
    AdvancementsUpdate(Box<crate::ui::toast::AdvancementsUpdate>),
    RecipeBookAdd {
        entries: Vec<crate::recipe::RecipeBookAddEntry>,
        replace: bool,
    },
    RecipeBookRemove {
        ids: Vec<crate::recipe::RecipeDisplayId>,
    },
    RecipeBookSettings(crate::recipe::RecipeBookSettings),
    RecipeData(crate::recipe::RecipeData),
    GhostRecipe(Box<crate::recipe::GhostRecipe>),
    RecipeToastAdd {
        entries: Vec<crate::ui::toast::RecipeToastEntry>,
    },
    /// A map's markers and colours (`ClientboundMapItemDataPacket`).
    MapData(pomme_protocol::map::MapData),
    TitleText {
        spans: Vec<crate::ui::text::TextSpan>,
    },
    SubtitleText {
        spans: Vec<crate::ui::text::TextSpan>,
    },
    TitlesAnimation {
        fade_in: i32,
        stay: i32,
        fade_out: i32,
    },
    ClearTitles {
        reset_times: bool,
    },
    ScoreboardObjective {
        name: String,
        display: Option<Vec<crate::ui::text::TextSpan>>,
        number_format: Option<crate::ui::hud::ScoreNumberFormat>,
    },
    ScoreboardDisplay {
        name: Option<String>,
    },
    ScoreboardScore {
        owner: String,
        objective: String,
        score: i32,
        display: Option<Vec<crate::ui::text::TextSpan>>,
        number_format: Option<crate::ui::hud::ScoreNumberFormat>,
    },
    ScoreboardReset {
        owner: String,
        objective: Option<String>,
    },
    ScoreboardTeam {
        name: String,
        display_name: Vec<crate::ui::text::TextSpan>,
        prefix: Vec<crate::ui::text::TextSpan>,
        suffix: Vec<crate::ui::text::TextSpan>,
        color: [f32; 4],
        fill_color: Option<u32>,
        collision_rule: crate::ui::hud::CollisionRule,
        name_tag_visibility: crate::ui::hud::NameTagVisibility,
        see_friendly_invisibles: bool,
        members: Option<Vec<String>>,
    },
    ScoreboardTeamMembers {
        name: String,
        members: Vec<String>,
        join: bool,
    },
    ScoreboardTeamRemoved {
        name: String,
    },
    CommandTree {
        tree: commands::CommandTree,
    },
    /// The names of the registries and their tags changed.
    CommandWords(Arc<commands::Words>),
    CommandSuggestions {
        id: u32,
        /// The range they complete, in the text as sent (its leading `/`
        /// included) and in UTF-16 code units.
        start: usize,
        length: usize,
        options: Vec<crate::ui::chat::ChatSuggestion>,
    },
    /// `ClientSuggestionProvider.modifyCustomCompletions`.
    CustomChatCompletions {
        action: azalea_protocol::packets::game::c_custom_chat_completions::Action,
        entries: Vec<String>,
    },
    BlockUpdate {
        pos: BlockPos,
        state: BlockState,
    },
    BlockChangedAck {
        seq: u32,
    },
    SectionBlocksUpdate {
        updates: Vec<(BlockPos, BlockState)>,
    },
    BlockEntitySync {
        chunk_pos: ChunkPos,
        entries: Vec<(BlockPos, BlockEntityKind, NbtCompound)>,
    },
    BlockEntityUpdate {
        pos: BlockPos,
        kind: BlockEntityKind,
        nbt: NbtCompound,
    },
    BlockEvent {
        pos: BlockPos,
        action_id: u8,
        action_parameter: u8,
    },
    PlaySound {
        sound: crate::audio::SoundRef,
        category: u8,
        pos: Position,
        volume: f32,
        pitch: f32,
        seed: u64,
    },
    PlayEntitySound {
        sound: crate::audio::SoundRef,
        category: u8,
        entity_id: i32,
        volume: f32,
        pitch: f32,
        seed: u64,
    },
    StopSound {
        sound_id: Option<String>,
        category: Option<u8>,
    },
    TimeUpdate {
        game_time: u64,
        /// Every world clock by name.
        clocks: Vec<(String, pomme_protocol::lifecycle::ClockState)>,
    },
    WeatherUpdate(Weather),
    GameModeChanged {
        game_mode: u8,
        /// `Some` = authoritative previous mode from login/respawn (which may
        /// itself be absent); `None` = derive from the mode being replaced
        /// (the GameEvent packet carries no previous mode).
        previous: Option<Option<u8>>,
    },
    DimensionName {
        name: String,
    },
    PlayerAbilitiesChanged {
        flying: bool,
        can_fly: bool,
        flying_speed: f32,
        walking_speed: f32,
    },
    ServerViewDistance {
        distance: u32,
    },
    ServerSimulationDistance {
        distance: u32,
    },
    /// A mannequin's `ResolvableProfile`: whose skin it wears.
    MannequinProfile {
        id: i32,
        profile: Box<pomme_protocol::entity_data::Profile>,
    },
    /// A mannequin's description, the line under its name; `None` hides it.
    MannequinDescription {
        id: i32,
        spans: Option<Vec<crate::ui::text::TextSpan>>,
    },
    EntitySpawned {
        id: i32,
        uuid: uuid::Uuid,
        entity_type: EntityKind,
        position: Position,
        velocity: DVec3,
        y_rot_deg: f32,
        x_rot_deg: f32,
        head_y_rot_deg: f32,
        /// The spawn packet's per-type data: a falling block's state id.
        data: i32,
    },
    /// `ClientboundMoveEntityPacket`: moved, turned or both.
    EntityMoved {
        id: i32,
        delta: Option<DVec3>,
        /// Its yaw and pitch, in degrees.
        rotation: Option<(f32, f32)>,
        /// The way there (26.3), each step from the one before.
        path: Vec<pomme_protocol::entity::PathStep>,
        on_ground: bool,
    },
    EntityMotion {
        id: i32,
        velocity: DVec3,
    },
    /// `ClientboundProjectilePowerPacket`.
    ProjectilePower {
        id: i32,
        power: f64,
    },
    PlayerKnockback {
        delta: DVec3,
    },
    /// What `ClientboundExplodePacket` shows and plays: the blast's own
    /// particle and sound at its centre, and the particles thrown from the
    /// `block_count` blocks it blew within `radius`. Particles pomme doesn't
    /// draw are left out.
    Explosion {
        center: DVec3,
        radius: f32,
        block_count: i32,
        particle: Option<(
            crate::particle::ServerParticleKind,
            crate::particle::ParticleOptions,
        )>,
        sound: Option<crate::audio::SoundRef>,
        block_particles: Vec<crate::particle::ExplosionParticle>,
    },
    EntityTeleported {
        id: i32,
        position: Position,
        /// `TeleportEntity` applies the packet's velocity; `EntityPositionSync`
        /// doesn't (vanilla `setValuesFromPositionPacket` vs
        /// `handleEntityPositionSync`).
        velocity: Option<DVec3>,
        y_rot_deg: f32,
        x_rot_deg: f32,
        /// What of it is relative to where the entity is.
        relative: pomme_protocol::entity::Relative,
        /// The way to a synced position (26.3).
        path: Vec<pomme_protocol::entity::PathStep>,
        on_ground: bool,
    },
    LevelEvent {
        event_type: u32,
        pos: BlockPos,
        data: u32,
    },
    /// `ClientboundOpenSignEditorPacket`: write on a side of the sign there.
    OpenSignEditor {
        pos: BlockPos,
        front: bool,
    },
    /// `ClientboundLevelParticles`. The handler drops unimplemented particle
    /// kinds and the `always_show` flag (it only matters below
    /// `ParticleStatus::All`, and pomme has no particles setting).
    LevelParticles {
        kind: crate::particle::ServerParticleKind,
        options: crate::particle::ParticleOptions,
        override_limiter: bool,
        pos: DVec3,
        x_dist: f32,
        y_dist: f32,
        z_dist: f32,
        max_speed: f32,
        count: u32,
    },
    EntitiesRemoved {
        ids: Vec<i32>,
    },
    EntityItemData {
        id: i32,
        item_name: String,
        item_id: u32,
        damage: i32,
        count: i32,
        stack: azalea_inventory::ItemStackData,
    },
    /// An item frame's stack where [`NetworkEvent::EntityItemData`] doesn't
    /// carry it: taken out, or at the index newer versions keep it.
    FrameItemData {
        id: i32,
        stack: Option<azalea_inventory::ItemStackData>,
    },
    /// A display entity's non-scalar synched value (`Display` and its
    /// subclasses); scalars arrive as [`NetworkEvent::EntityData`].
    DisplayData {
        id: i32,
        index: u8,
        value: crate::entity::display::DisplayValue,
    },
    EntityHeadRotation {
        id: i32,
        head_y_rot_deg: f32,
    },
    /// A raw scalar entity-data value; `EntityStore::apply_entity_data`
    /// resolves its meaning per (kind, index) like vanilla's
    /// `onSyncedDataUpdated`.
    EntityData {
        id: i32,
        index: u8,
        value: MetaValue,
    },
    /// Vanilla `ClientboundMoveVehiclePacket`: the server puts the vehicle
    /// the client drives back where it says.
    VehicleMoved {
        position: glam::DVec3,
        y_rot: f32,
        x_rot: f32,
    },
    EntityPose {
        id: i32,
        is_crouching: bool,
        /// `Entity.DATA_POSE`'s id (`Pose`).
        pose: u32,
    },
    /// Vanilla `handleSetCamera`: view the world from entity `id`, which is
    /// the local player's own id when spectating ends.
    SetCamera {
        id: i32,
    },
    /// LivingEntity metadata index 14 (SLEEPING_POS): Some while in a bed.
    /// Vanilla `isSleeping()` is `getSleepingPos().isPresent()`.
    EntitySleepingPos {
        id: i32,
        pos: Option<BlockPos>,
    },
    /// `ClientboundAnimate` action 2: vanilla `handleAnimate` calls
    /// `stopSleepInBed(false, false)`, forcing the sleep counter to 100.
    EntityWakeUp {
        id: i32,
    },
    SheepEatStart {
        id: i32,
    },
    /// Entity event 9: the entity finished using its item (eating complete).
    FinishUseItem {
        id: i32,
    },
    /// Registry/wire variant slot; meaning is per-kind. `kind` is the mob
    /// the emitting arm resolved for, guarding overloaded metadata indices.
    /// An entity's particle (`AreaEffectCloud.DATA_PARTICLE`); `None` for
    /// one the client doesn't draw.
    EntityParticle {
        id: i32,
        particle: Option<(
            crate::particle::ServerParticleKind,
            crate::particle::ParticleOptions,
        )>,
    },
    /// `id` is leashed to `holder` (0 for nothing).
    EntityLeash {
        id: i32,
        holder: i32,
    },
    /// Entity event 17 on a firework rocket: it goes off.
    FireworkExplode {
        id: i32,
    },
    /// The entity a firework rocket is attached to
    /// (`FireworkRocketEntity.DATA_ATTACHED_TO_TARGET`): the glider it
    /// speeds along.
    RocketTarget {
        id: i32,
        target: Option<i32>,
    },
    /// An entity's optional block: the one a minecart is set to show in
    /// place of its own (`AbstractMinecart.DATA_ID_CUSTOM_DISPLAY_BLOCK`),
    /// or the one an enderman carries (`EnderMan.DATA_CARRY_STATE`).
    OptionalBlockState {
        id: i32,
        index: u8,
        state: Option<u32>,
    },
    /// A painting's variant (`Painting.DATA_PAINTING_VARIANT_ID`).
    PaintingVariant {
        id: i32,
        variant: crate::entity::painting::PaintingVariant,
    },
    EntityVariant {
        id: i32,
        kind: EntityKind,
        variant: u32,
    },
    WolfShaking {
        id: i32,
        shaking: bool,
    },
    RabbitJump {
        id: i32,
    },
    /// Entity event 63: a sniffer starts digging.
    SnifferDigging {
        id: i32,
    },
    /// Entity events 71 and 72 of 26.3 (`AbstractBoat.handleEntityEvent`): the
    /// bubble column under a boat pulls it down, or throws it up.
    BoatOverColumn {
        id: i32,
        launch: bool,
    },
    /// Entity event 45: a fox eats the food in its mouth.
    FoxEat {
        id: i32,
    },
    /// Entity event 64: an armadillo peeks out of its shell.
    ArmadilloPeek {
        id: i32,
    },
    /// Entity events 58 / 59: a goat starts / stops lowering its head to ram.
    GoatRam {
        id: i32,
        lowering: bool,
    },
    SquidTentacleReset {
        id: i32,
    },
    /// Entity event 4: iron golem punch.
    GolemPunch {
        id: i32,
    },
    /// Entity events 11 / 34: iron golem flower offer start / stop.
    GolemOfferFlower {
        id: i32,
        offering: bool,
    },
    VillagerData {
        id: i32,
        kind: VillagerKind,
        profession: VillagerProfession,
        level: u32,
    },
    EntityCustomName {
        id: i32,
        name: Option<String>,
        /// The name with its styles, for the name tag.
        spans: Option<Vec<crate::ui::text::TextSpan>>,
    },
    EntitySwing {
        id: i32,
        off_hand: bool,
    },
    EntityDamaged {
        id: i32,
    },
    EntityDied {
        id: i32,
    },
    HurtAnimation {
        id: i32,
        yaw: f32,
    },
    ItemPickedUp {
        item_id: i32,
        collector_id: i32,
        amount: i32,
    },
    PlayerLogin {
        entity_id: i32,
        hardcore: bool,
        show_death_screen: bool,
        online_mode: bool,
        /// The ids of the levels the server has.
        levels: Vec<String>,
    },
    SecureChatEnforced {
        enforced: bool,
    },
    PlayerScore {
        entity_id: i32,
        score: i32,
    },
    PlayerAbsorption {
        entity_id: i32,
        absorption: f32,
    },
    /// Vanilla `handleRespawn`: a fresh `LocalPlayer` is built, restoring old
    /// entity data / attribute modifiers only per the packet's keep flags.
    PlayerRespawned {
        keep_entity_data: bool,
        keep_attribute_modifiers: bool,
    },
    /// `CommonPlayerSpawnInfo.portalCooldown`: how long the portals of the
    /// level the player joins do nothing.
    PortalCooldown {
        ticks: u32,
    },
    PlayerDied {
        player_id: i32,
        message: String,
    },
    ResourcePackPush {
        id: uuid::Uuid,
        url: String,
        hash: String,
        required: bool,
    },
    ResourcePackPop {
        id: Option<uuid::Uuid>,
    },
    /// `ClientboundLowDiskSpaceWarningPacket`.
    LowDiskSpaceWarning,
    /// The sign-in was renewed while connecting (its day-long token had run
    /// out): what the client joins with from now on.
    SessionRenewed {
        access_token: String,
    },
    /// `ClientboundTransferPacket`: the server hands the client on to
    /// another, which it connects to in this one's place.
    Transfer {
        host: String,
        port: u16,
    },
    /// The server re-entered the configuration phase (a proxy transfer);
    /// world-scoped state resets like vanilla's `clearClientLevel`.
    Reconfiguring,
    Disconnected {
        reason: String,
    },
    PlayerInfoUpdate {
        actions: pomme_protocol::player_info::Actions,
        entries: Vec<crate::player::tab_list::PlayerInfoEntry>,
    },
    PlayerInfoRemove {
        uuids: Vec<uuid::Uuid>,
    },
    TabListHeaderFooter {
        header: Vec<crate::ui::text::TextSpan>,
        footer: Vec<crate::ui::text::TextSpan>,
    },
}

/// The settings a server is told of, besides the render distance.
#[derive(Clone, Copy, Debug)]
pub struct ClientOptions {
    pub chat: crate::ui::chat::ChatOptions,
    pub skin: crate::ui::menu::SkinOptions,
    /// Whether the server list may name this player.
    pub allow_listing: bool,
    pub particles: crate::particle::ParticleLevel,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            chat: Default::default(),
            skin: Default::default(),
            allow_listing: true,
            particles: Default::default(),
        }
    }
}

/// The client information pomme reports. The configuration and game phase
/// packets wrap the same struct under different field names, and 1.20.1 sends
/// it in the game phase only, so all three sites share this.
/// Vanilla `Options.buildPlayerInformation`.
pub fn client_information(
    view_distance: u8,
    options: &ClientOptions,
) -> azalea_protocol::common::client_information::ClientInformation {
    use azalea_entity::HumanoidArm;
    use azalea_protocol::common::client_information::*;
    let skin = &options.skin;
    let chat_visibility = match options.chat.visibility {
        crate::ui::chat::ChatVisibilitySetting::Full => ChatVisibility::Full,
        crate::ui::chat::ChatVisibilitySetting::System => ChatVisibility::System,
        crate::ui::chat::ChatVisibilitySetting::Hidden => ChatVisibility::Hidden,
    };
    ClientInformation {
        // The only language Pomme has.
        language: "en_us".into(),
        view_distance,
        chat_visibility,
        chat_colors: options.chat.colors,
        model_customization: ModelCustomization {
            cape: skin.cape,
            jacket: skin.jacket,
            left_sleeve: skin.left_sleeve,
            right_sleeve: skin.right_sleeve,
            left_pants: skin.left_pants,
            right_pants: skin.right_pants,
            hat: skin.hat,
        },
        main_hand: if skin.main_hand_right {
            HumanoidArm::Right
        } else {
            HumanoidArm::Left
        },
        // On only for an account Mojang filters text for.
        // TODO: read the account's `player/attributes`.
        text_filtering_enabled: false,
        allows_listing: options.allow_listing,
        particle_status: match options.particles {
            crate::particle::ParticleLevel::All => ParticleStatus::All,
            crate::particle::ParticleLevel::Decreased => ParticleStatus::Decreased,
            crate::particle::ParticleLevel::Minimal => ParticleStatus::Minimal,
        },
    }
}

/// The `minecraft:brand` payload pomme announces itself with. Sent from the
/// configuration phase, or the game phase on versions without one.
pub fn brand_payload() -> Vec<u8> {
    let mut out = Vec::new();
    pomme_protocol::wire::write_utf(&mut out, "pomme");
    out
}
