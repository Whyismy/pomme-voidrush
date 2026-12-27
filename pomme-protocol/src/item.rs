//! The item stack and data-component wire grammar, ported from vanilla's
//! `ItemStack` / `ItemStackTemplate` / `DataComponentPatch` stream codecs.
//!
//! Component values are not length-prefixed on the wire, so framing a stack
//! means knowing every component's layout. Each one is described by a
//! [`Shape`] built from the `ByteBufCodecs` combinators; values are kept as
//! their exact bytes and only validated, leaving interpretation to callers.

use std::sync::OnceLock;

use crate::codec::{DecodeResult, MAX_STRING_LENGTH, Reader};
use crate::entity_data::{SERIALIZERS_26_2, SERIALIZERS_26_3, Serializer};
use crate::registries::{ClientRegistry, RegistryRemaps, RegistryTable};
use crate::version::EMBEDDED;
use crate::wire::write_varint;

/// Nesting limit across shapes, items and components, so hostile input
/// fails before the stack does.
const MAX_DEPTH: u32 = 512;

/// `ByteBufCodecs.list()` / `map()` with no explicit limit.
const UNBOUNDED: usize = usize::MAX;

/// A component value's wire layout, mirroring a `StreamCodec`.
#[derive(Debug)]
pub enum Shape {
    /// `StreamCodec.unit`: no bytes.
    Unit,
    Bool,
    /// `ByteBufCodecs.INT`.
    Int,
    Long,
    Float,
    Double,
    VarInt,
    /// `ByteBufCodecs.stringUtf8(max)`.
    Utf(usize),
    Uuid,
    /// `ByteBufCodecs.TAG` / `fromCodecWithRegistries`: any NBT but `End`.
    Nbt,
    /// `ByteBufCodecs.COMPOUND_TAG`.
    Compound,
    /// `ByteBufCodecs.optional`: a bool, then the value when true.
    Optional(&'static Shape),
    /// `ByteBufCodecs.list(max)`.
    List(usize, &'static Shape),
    /// `ByteBufCodecs.map`.
    Map(&'static Shape, &'static Shape),
    /// `ByteBufCodecs.either`: a bool, true for the left value.
    Either(&'static Shape, &'static Shape),
    /// `StreamCodec.composite`: the fields in order.
    Struct(&'static [Shape]),
    /// A shared shape, so composites can reuse (and recurse into) statics.
    Ref(&'static Shape),
    /// `ByteBufCodecs.holder`: varint 0 then an inline value, else id + 1.
    Holder(&'static Shape),
    /// [`Shape::Holder`] over a static registry, whose ids shift between
    /// versions.
    RegistryHolder(ClientRegistry, &'static Shape),
    /// `ByteBufCodecs.registry`: a static registry's id.
    RegistryId(ClientRegistry),
    /// `ByteBufCodecs.registry` in a set: a count, then a static registry's
    /// ids.
    RegistryIds(ClientRegistry),
    /// `ByteBufCodecs.holderSet`: varint 0 then a tag id, else n + 1 ids.
    HolderSet,
    /// [`Shape::HolderSet`] over a static registry, whose ids shift between
    /// versions.
    RegistryHolderSet(ClientRegistry),
    /// An `idMapper` enum dispatch with `OutOfBoundsStrategy.ZERO`.
    ById(&'static [Shape]),
    /// `ByteBufCodecs.registry(..).dispatch`, by entry name.
    ByRegistry(ClientRegistry, &'static [(&'static str, Shape)]),
    /// [`Shape::ByRegistry`] where every unlisted entry shares the last shape.
    ByRegistryOr(
        ClientRegistry,
        &'static [(&'static str, Shape)],
        &'static Shape,
    ),
    /// `ItemStackTemplate.STREAM_CODEC`.
    ItemTemplate,
    /// `TypedDataComponent.STREAM_CODEC`: a component id and its value.
    TypedComponent,
    /// Through 1.21.11, `ItemStack.STREAM_CODEC`: a positive count, the item,
    /// then the patch. Translates to an [`Shape::ItemTemplate`].
    CountFirstStack,
    /// Through 1.21.11, `ItemStack.OPTIONAL_STREAM_CODEC`: a count, and when
    /// positive the item and patch. Translates to an `Optional` template.
    OptionalCountFirstStack,
    /// Through 1.21.11, `TagKey.streamCodec`: a bare tag id. Translates to
    /// the tag arm of a [`Shape::HolderSet`].
    TagKey,
    /// Through 1.21.11, `EitherHolder.streamCodec`: a bool, then the holder
    /// when true or a resource key. Translates to the holder; a key can't be
    /// resolved, so it drops the component.
    EitherHolder(&'static Shape),
}

use Shape::*;

const IDENTIFIER: Shape = Utf(MAX_STRING_LENGTH);
const STRING: Shape = Utf(MAX_STRING_LENGTH);
/// `ComponentSerialization.STREAM_CODEC`: text components travel as NBT.
const TEXT: Shape = Nbt;

/// `SoundEvent.STREAM_CODEC`: a holder over (location, fixed range).
pub static SOUND: Shape = RegistryHolder(
    ClientRegistry::SoundEvent,
    &Struct(&[IDENTIFIER, Optional(&Float)]),
);

/// `MobEffectInstance.Details.STREAM_CODEC`, recursive through its hidden
/// effect.
static MOB_EFFECT_DETAILS: Shape = Struct(&[
    VarInt,
    VarInt,
    Bool,
    Bool,
    Bool,
    Optional(&MOB_EFFECT_DETAILS),
]);
/// `MobEffectInstance.STREAM_CODEC`: `MobEffect.STREAM_CODEC`, then details.
pub static MOB_EFFECT_INSTANCE: Shape = Struct(&[VarInt, Ref(&MOB_EFFECT_DETAILS)]);

/// `ConsumeEffect.STREAM_CODEC` over `consume_effect_type`, given
/// `teleport_randomly`'s layout, the one arm that differs between versions.
macro_rules! consume_effect {
    ($teleport_randomly:expr) => {
        ByRegistry(
            ClientRegistry::ConsumeEffectType,
            &[
                // ApplyStatusEffectsConsumeEffect.java:31
                (
                    "apply_effects",
                    Struct(&[List(UNBOUNDED, &MOB_EFFECT_INSTANCE), Float]),
                ),
                // RemoveStatusEffectsConsumeEffect.java:32
                ("remove_effects", HolderSet),
                ("clear_all_effects", Unit),
                ("teleport_randomly", $teleport_randomly),
                // PlaySoundConsumeEffect.java:28
                ("play_sound", Ref(&SOUND)),
            ],
        )
    };
}

/// TeleportRandomlyConsumeEffect.java:37: a diameter.
static CONSUME_EFFECT: Shape = consume_effect!(Float);
/// 26.3 TeleportRandomlyConsumeEffect.java:42 added `directionalParticles`.
static CONSUME_EFFECT_26_3: Shape = consume_effect!(Struct(&[Float, Bool]));

/// `Consumable.STREAM_CODEC`'s fields before the effects (Consumable.java:49).
static CONSUMABLE_HEAD: Shape = Struct(&[Float, VarInt, Ref(&SOUND), Bool]);

/// `Consumable.STREAM_CODEC` over a version's effects.
macro_rules! consumable {
    ($effect:expr) => {
        Struct(&[Ref(&CONSUMABLE_HEAD), List(UNBOUNDED, $effect)])
    };
}

/// `TrimPattern.STREAM_CODEC` (TrimPattern.java:30).
static TRIM_PATTERN: Shape = Holder(&Struct(&[IDENTIFIER, TEXT, Bool]));

/// `ArmorTrim.STREAM_CODEC` (ArmorTrim.java:38) over a version's trim
/// material.
macro_rules! trim {
    ($material:expr) => {
        Struct(&[Ref($material), Ref(&TRIM_PATTERN)])
    };
}

/// `StatePropertiesPredicate.PropertyMatcher.STREAM_CODEC`: a name, then an
/// exact value or a range of optional bounds.
static PROPERTY_MATCHER: Shape = Struct(&[
    STRING,
    Either(&STRING, &Struct(&[Optional(&STRING), Optional(&STRING)])),
]);

/// `DataComponentMatchers.STREAM_CODEC`: exact components, then up to 64
/// partial predicates, each a predicate or component type and an NBT body
/// (`DataComponentPredicate.TypeBase` encodes through its Codec).
static COMPONENT_MATCHERS: Shape = Struct(&[
    List(UNBOUNDED, &TypedComponent),
    List(
        64,
        &Struct(&[
            Either(&VarInt, &RegistryId(ClientRegistry::DataComponentType)),
            Nbt,
        ]),
    ),
]);

/// `advancements.predicates.BlockPredicate.STREAM_CODEC`.
static BLOCK_PREDICATE: Shape = Struct(&[
    Optional(&RegistryHolderSet(ClientRegistry::Block)),
    Optional(&List(UNBOUNDED, &PROPERTY_MATCHER)),
    Optional(&Compound),
    Ref(&COMPONENT_MATCHERS),
]);

/// `ByteBufCodecs.GAME_PROFILE_PROPERTIES`.
static PROFILE_PROPERTIES: Shape = List(16, &Struct(&[Utf(64), Utf(32767), Optional(&Utf(1024))]));

/// `ResolvableProfile.STREAM_CODEC`: a full `GAME_PROFILE` or a `Partial`,
/// then `PlayerSkin.Patch.STREAM_CODEC`.
pub static RESOLVABLE_PROFILE: Shape = Struct(&[
    Either(
        &Struct(&[Uuid, Utf(16), Ref(&PROFILE_PROPERTIES)]),
        &Struct(&[
            Optional(&Utf(16)),
            Optional(&Uuid),
            Ref(&PROFILE_PROPERTIES),
        ]),
    ),
    Struct(&[
        Optional(&IDENTIFIER),
        Optional(&IDENTIFIER),
        Optional(&IDENTIFIER),
        Optional(&Bool),
    ]),
]);

/// `FireworkExplosion.STREAM_CODEC`.
static FIREWORK_EXPLOSION: Shape = Struct(&[
    VarInt,
    List(UNBOUNDED, &Int),
    List(UNBOUNDED, &Int),
    Bool,
    Bool,
]);

/// `TrimMaterial.DIRECT_STREAM_CODEC`: `MaterialAssetGroup` (a base suffix,
/// then equipment-asset overrides) and a description.
static TRIM_MATERIAL: Shape = Holder(&Struct(&[
    Struct(&[STRING, Map(&IDENTIFIER, &STRING)]),
    TEXT,
]));
/// 26.3 TrimMaterial.java:28 replaced the asset group with a palette id.
static TRIM_MATERIAL_26_3: Shape = Holder(&Struct(&[IDENTIFIER, TEXT]));

/// `TypedEntityData.streamCodec`: a registry id, then the compound.
/// `TypedEntityData.streamCodec` over `EntityType.STREAM_CODEC`.
static ENTITY_DATA: Shape = Struct(&[RegistryId(ClientRegistry::EntityType), Compound]);

/// `TypedEntityData.streamCodec` over the block entity type registry.
static BLOCK_ENTITY_DATA: Shape = Struct(&[RegistryId(ClientRegistry::BlockEntityType), Compound]);

/// `KineticWeapon.Condition.STREAM_CODEC`.
static KINETIC_CONDITION: Shape = Struct(&[VarInt, Float, Float]);

/// `BlockParticleOption.streamCodec`: a block state id.
const BLOCK_STATE: Shape = VarInt;

/// `ParticleTypes.STREAM_CODEC` in 26.2: the options of each particle type
/// that has any; the rest are `SimpleParticleType`s with none.
pub static PARTICLE: Shape = ByRegistryOr(
    ClientRegistry::ParticleType,
    &[
        ("block", BLOCK_STATE),
        ("block_marker", BLOCK_STATE),
        // GeyserParticleOptions.java:31
        ("geyser", Int),
        ("geyser_plume", Int),
        // GeyserBaseParticleOptions.java:33
        ("geyser_base", Struct(&[Int, Float])),
        ("geyser_poof", Struct(&[Int, Float])),
        // PowerParticleOption.java:29
        ("dragon_breath", Float),
        // DustParticleOptions.java:32
        ("dust", Struct(&[Int, Float])),
        // DustColorTransitionOptions.java:32
        ("dust_color_transition", Struct(&[Int, Int, Float])),
        // SpellParticleOption.java:38
        ("effect", Struct(&[Int, Float])),
        ("instant_effect", Struct(&[Int, Float])),
        // ColorParticleOption.java:29
        ("entity_effect", Int),
        ("tinted_leaves", Int),
        ("flash", Int),
        ("falling_dust", BLOCK_STATE),
        // SculkChargeParticleOptions.java:28
        ("sculk_charge", Float),
        // ItemParticleOption.java:27
        ("item", ItemTemplate),
        // VibrationParticleOption.java:33: a `PositionSource`, then ticks.
        (
            "vibration",
            Struct(&[
                ByRegistry(
                    ClientRegistry::PositionSourceType,
                    &[
                        // BlockPositionSource.java:29
                        ("block", Long),
                        // EntityPositionSource.java:38
                        ("entity", Struct(&[VarInt, Float])),
                    ],
                ),
                VarInt,
            ]),
        ),
        // TrailParticleOption.java:28: a `Vec3`, colour and duration.
        ("trail", Struct(&[Double, Double, Double, Int, VarInt])),
        // ShriekParticleOption.java:28
        ("shriek", VarInt),
        ("dust_pillar", BLOCK_STATE),
        ("block_crumble", BLOCK_STATE),
    ],
    &Unit,
);

/// The 26.2 value layout of each `DataComponents` entry, by registry name.
/// Components without a network codec fall back to their persistent Codec as
/// NBT (`DataComponentType.Builder.build`): a compound wherever that Codec
/// only parses one.
static COMPONENTS_26_2: &[(&str, Shape)] = &[
    ("custom_data", Compound),
    ("max_stack_size", VarInt),
    ("max_damage", VarInt),
    ("damage", VarInt),
    ("repair_cost", VarInt),
    ("enchantable", VarInt),
    ("additional_trade_cost", VarInt),
    ("map_id", VarInt),
    ("ominous_bottle_amplifier", VarInt),
    ("unbreakable", Unit),
    ("creative_slot_lock", Unit),
    ("glider", Unit),
    // UseEffects.java:24
    ("use_effects", Struct(&[Bool, Bool, Float])),
    ("custom_name", TEXT),
    ("item_name", TEXT),
    ("minimum_attack_charge", Float),
    ("potion_duration_scale", Float),
    ("damage_type", VarInt),
    ("item_model", IDENTIFIER),
    ("tooltip_style", IDENTIFIER),
    ("note_block_sound", IDENTIFIER),
    // ItemLore.java:34
    ("lore", List(256, &TEXT)),
    ("rarity", VarInt),
    ("dye", VarInt),
    ("map_post_processing", VarInt),
    ("base_color", VarInt),
    // ItemEnchantments.java:44
    ("enchantments", Map(&VarInt, &VarInt)),
    ("stored_enchantments", Map(&VarInt, &VarInt)),
    // AdventureModePredicate.java:37
    ("can_place_on", List(UNBOUNDED, &BLOCK_PREDICATE)),
    ("can_break", List(UNBOUNDED, &BLOCK_PREDICATE)),
    // ItemAttributeModifiers.java:56,132,145; AttributeModifier.java:30
    (
        "attribute_modifiers",
        List(
            UNBOUNDED,
            &Struct(&[
                RegistryId(ClientRegistry::Attribute),
                Struct(&[IDENTIFIER, Double, VarInt]),
                VarInt,
                ById(&[Unit, Unit, TEXT]),
            ]),
        ),
    ),
    // CustomModelData.java:28
    (
        "custom_model_data",
        Struct(&[
            List(UNBOUNDED, &Float),
            List(UNBOUNDED, &Bool),
            List(UNBOUNDED, &STRING),
            List(UNBOUNDED, &Int),
        ]),
    ),
    // TooltipDisplay.java:30
    (
        "tooltip_display",
        Struct(&[Bool, RegistryIds(ClientRegistry::DataComponentType)]),
    ),
    ("enchantment_glint_override", Bool),
    ("intangible_projectile", Compound),
    // FoodProperties.java:35
    ("food", Struct(&[VarInt, Float, Bool])),
    ("consumable", consumable!(&CONSUME_EFFECT)),
    // UseRemainder.java:17
    ("use_remainder", ItemTemplate),
    ("sulfur_cube_content", ItemTemplate),
    // UseCooldown.java:28
    ("use_cooldown", Struct(&[Float, Optional(&IDENTIFIER)])),
    ("damage_resistant", HolderSet),
    ("repairable", RegistryHolderSet(ClientRegistry::Item)),
    ("provides_banner_patterns", HolderSet),
    // Tool.java:30,50
    (
        "tool",
        Struct(&[
            List(
                UNBOUNDED,
                &Struct(&[
                    RegistryHolderSet(ClientRegistry::Block),
                    Optional(&Float),
                    Optional(&Bool),
                ]),
            ),
            Float,
            VarInt,
            Bool,
        ]),
    ),
    // Weapon.java:24
    ("weapon", Struct(&[VarInt, Float])),
    // AttackRange.java:42
    (
        "attack_range",
        Struct(&[Float, Float, Float, Float, Float, Float]),
    ),
    // Equippable.java:48
    (
        "equippable",
        Struct(&[
            VarInt,
            Ref(&SOUND),
            Optional(&IDENTIFIER),
            Optional(&IDENTIFIER),
            Optional(&RegistryHolderSet(ClientRegistry::EntityType)),
            Bool,
            Bool,
            Bool,
            Bool,
            Bool,
            Ref(&SOUND),
        ]),
    ),
    // DeathProtection.java:30
    ("death_protection", List(UNBOUNDED, &CONSUME_EFFECT)),
    // BlocksAttacks.java:42,96,109
    (
        "blocks_attacks",
        Struct(&[
            Float,
            Float,
            List(
                UNBOUNDED,
                &Struct(&[Float, Optional(&HolderSet), Float, Float]),
            ),
            Struct(&[Float, Float, Float]),
            Optional(&HolderSet),
            Optional(&SOUND),
            Optional(&SOUND),
        ]),
    ),
    // PiercingWeapon.java:39
    (
        "piercing_weapon",
        Struct(&[Bool, Bool, Optional(&SOUND), Optional(&SOUND)]),
    ),
    // KineticWeapon.java:47,110
    (
        "kinetic_weapon",
        Struct(&[
            VarInt,
            VarInt,
            Optional(&KINETIC_CONDITION),
            Optional(&KINETIC_CONDITION),
            Optional(&KINETIC_CONDITION),
            Float,
            Float,
            Optional(&SOUND),
            Optional(&SOUND),
        ]),
    ),
    // SwingAnimation.java:26
    ("swing_animation", Ref(&SWING_ANIMATION)),
    ("dyed_color", Int),
    ("map_color", Int),
    ("map_decorations", Compound),
    ("debug_stick_state", Compound),
    ("recipes", Nbt),
    ("lock", Compound),
    ("container_loot", Compound),
    // ChargedProjectiles.java:38
    ("charged_projectiles", List(1024, &ItemTemplate)),
    // BundleContents.java:42
    ("bundle_contents", List(UNBOUNDED, &ItemTemplate)),
    // PotionContents.java:66
    (
        "potion_contents",
        Struct(&[
            Optional(&VarInt),
            Optional(&Int),
            List(UNBOUNDED, &MOB_EFFECT_INSTANCE),
            Optional(&STRING),
        ]),
    ),
    // SuspiciousStewEffects.java:44,70
    (
        "suspicious_stew_effects",
        List(UNBOUNDED, &Struct(&[VarInt, VarInt])),
    ),
    // WritableBookContent.java:33
    (
        "writable_book_content",
        List(100, &Struct(&[Utf(1024), Optional(&Utf(1024))])),
    ),
    // WrittenBookContent.java:65
    (
        "written_book_content",
        Struct(&[
            Struct(&[Utf(32), Optional(&Utf(32))]),
            STRING,
            VarInt,
            List(UNBOUNDED, &Struct(&[TEXT, Optional(&TEXT)])),
            Bool,
        ]),
    ),
    ("trim", trim!(&TRIM_MATERIAL)),
    ("provides_trim_material", Ref(&TRIM_MATERIAL)),
    ("entity_data", Ref(&ENTITY_DATA)),
    ("block_entity_data", Ref(&BLOCK_ENTITY_DATA)),
    // CustomData.java:26
    ("bucket_entity_data", Compound),
    // InstrumentComponent.java:27; Instrument.java:29
    (
        "instrument",
        Holder(&Struct(&[Ref(&SOUND), Float, Float, TEXT])),
    ),
    // JukeboxPlayable.java:40; JukeboxSong.java:34
    (
        "jukebox_playable",
        Holder(&Struct(&[Ref(&SOUND), TEXT, Float, VarInt])),
    ),
    // LodestoneTracker.java:28; GlobalPos.java:29
    (
        "lodestone_tracker",
        Struct(&[Optional(&Struct(&[IDENTIFIER, Long])), Bool]),
    ),
    ("firework_explosion", Ref(&FIREWORK_EXPLOSION)),
    // Fireworks.java:37
    (
        "fireworks",
        Struct(&[VarInt, List(256, &FIREWORK_EXPLOSION)]),
    ),
    ("profile", Ref(&RESOLVABLE_PROFILE)),
    // BannerPatternLayers.java:47,62; BannerPattern.java:26
    (
        "banner_patterns",
        List(
            UNBOUNDED,
            &Struct(&[Holder(&Struct(&[IDENTIFIER, STRING])), VarInt]),
        ),
    ),
    // PotDecorations.java:33
    (
        "pot_decorations",
        List(4, &RegistryId(ClientRegistry::Item)),
    ),
    // ItemContainerContents.java:42
    ("container", List(256, &Optional(&ItemTemplate))),
    // BlockItemStateProperties.java:37
    ("block_state", Map(&STRING, &STRING)),
    // Bees.java:26; BeehiveBlockEntity.java:310
    (
        "bees",
        List(UNBOUNDED, &Struct(&[Ref(&ENTITY_DATA), VarInt, VarInt])),
    ),
    ("break_sound", Ref(&SOUND)),
    // Registry-holder variants (`holderRegistry`) and `idMapper` enums.
    ("villager/variant", VarInt),
    ("wolf/variant", VarInt),
    ("wolf/sound_variant", VarInt),
    ("wolf/collar", VarInt),
    ("fox/variant", VarInt),
    ("salmon/size", VarInt),
    ("parrot/variant", VarInt),
    ("tropical_fish/pattern", VarInt),
    ("tropical_fish/base_color", VarInt),
    ("tropical_fish/pattern_color", VarInt),
    ("mooshroom/variant", VarInt),
    ("rabbit/variant", VarInt),
    ("pig/variant", VarInt),
    ("pig/sound_variant", VarInt),
    ("cow/variant", VarInt),
    ("cow/sound_variant", VarInt),
    ("chicken/variant", VarInt),
    ("chicken/sound_variant", VarInt),
    ("zombie_nautilus/variant", VarInt),
    ("frog/variant", VarInt),
    ("horse/variant", VarInt),
    ("llama/variant", VarInt),
    ("axolotl/variant", VarInt),
    ("cat/variant", VarInt),
    ("cat/sound_variant", VarInt),
    ("cat/collar", VarInt),
    ("sheep/color", VarInt),
    ("shulker/color", VarInt),
    // PaintingVariant.java:30,32
    (
        "painting/variant",
        Holder(&Struct(&[
            VarInt,
            VarInt,
            IDENTIFIER,
            Optional(&TEXT),
            Optional(&TEXT),
        ])),
    ),
];

/// 1.21.11's components whose layout differs from 26.2's, layered over
/// [`COMPONENTS_26_2`] (it lacks only components 26.1 added). Each shape
/// translates itself into 26.2's layout and back ([`ItemCodec::lowers`]);
/// compared against the decompiled 1.21.11 codecs.
static COMPONENTS_1_21_11: &[(&str, Shape)] = &[
    // DamageType.java: an `EitherHolder` over `holderRegistry`.
    ("damage_type", EitherHolder(&VarInt)),
    // JukeboxPlayable.java, JukeboxSong.java
    (
        "jukebox_playable",
        EitherHolder(&Holder(&Struct(&[Ref(&SOUND), TEXT, Float, VarInt]))),
    ),
    // InstrumentComponent.java, Instrument.java
    (
        "instrument",
        EitherHolder(&Holder(&Struct(&[Ref(&SOUND), Float, Float, TEXT]))),
    ),
    // ProvidesTrimMaterial.java
    ("provides_trim_material", EitherHolder(&TRIM_MATERIAL)),
    // DamageResistant.java, and `provides_banner_patterns`: a tag key.
    ("damage_resistant", TagKey),
    ("provides_banner_patterns", TagKey),
    // BlocksAttacks.java: `bypassedBy` is a damage type tag key.
    (
        "blocks_attacks",
        Struct(&[
            Float,
            Float,
            List(
                UNBOUNDED,
                &Struct(&[Float, Optional(&HolderSet), Float, Float]),
            ),
            Struct(&[Float, Float, Float]),
            Optional(&TagKey),
            Optional(&SOUND),
            Optional(&SOUND),
        ]),
    ),
    // UseRemainder.java, ChargedProjectiles.java, BundleContents.java,
    // ItemContainerContents.java: whole stacks, count first.
    ("use_remainder", CountFirstStack),
    ("charged_projectiles", List(1024, &CountFirstStack)),
    ("bundle_contents", List(UNBOUNDED, &CountFirstStack)),
    ("container", List(256, &OptionalCountFirstStack)),
    // DataComponents.java: an `EitherHolder` where the other variants are a
    // holder.
    ("chicken/variant", EitherHolder(&VarInt)),
    ("zombie_nautilus/variant", EitherHolder(&VarInt)),
];

/// 26.3's components that differ from 26.2's, layered over
/// [`COMPONENTS_26_2`]: the four whose layout changed, then the added ones.
static COMPONENTS_26_3: &[(&str, Shape)] = &[
    ("consumable", consumable!(&CONSUME_EFFECT_26_3)),
    ("death_protection", List(UNBOUNDED, &CONSUME_EFFECT_26_3)),
    ("trim", trim!(&TRIM_MATERIAL_26_3)),
    ("provides_trim_material", Ref(&TRIM_MATERIAL_26_3)),
    // Instrument.java:29 added `durabilityDamage`.
    (
        "instrument",
        Holder(&Struct(&[Ref(&SOUND), Float, Float, VarInt, TEXT])),
    ),
    // PotDecorations.java:37: back, left, right, front.
    (
        "pot_decorations",
        Struct(&[
            Optional(&ItemTemplate),
            Optional(&ItemTemplate),
            Optional(&ItemTemplate),
            Optional(&ItemTemplate),
        ]),
    ),
    // SwingAnimation.java:26
    ("attack_animation", Ref(&SWING_ANIMATION)),
    ("interact_animation", Ref(&SWING_ANIMATION)),
    // BlockTransformer.java:66, a registry holder.
    ("block_transformer", VarInt),
    // VillagerFood.java:24
    ("villager_food", VarInt),
    // Compostable.java:25; ResolvableInt: a constant or a reference.
    ("compostable", Either(&Int, &IDENTIFIER)),
    // CookingFuel.java:27, BrewingFuel.java:27: a ResolvableInt, then a
    // ResolvableFloat.
    (
        "cooking_fuel",
        Struct(&[Either(&Int, &IDENTIFIER), Either(&Float, &IDENTIFIER)]),
    ),
    (
        "brewing_fuel",
        Struct(&[Either(&Int, &IDENTIFIER), Either(&Float, &IDENTIFIER)]),
    ),
    // MobVisibility.java:29
    (
        "mob_visibility",
        Struct(&[RegistryHolderSet(ClientRegistry::EntityType), Float]),
    ),
    // DecoratedPotPatterns.java:46, a registry holder.
    ("provides_pottery_pattern", VarInt),
    ("sign_text_front", Ref(&SIGN_TEXT)),
    ("sign_text_back", Ref(&SIGN_TEXT)),
    ("waxed", Unit),
    // DyeColor.java:172
    ("cushion/color", VarInt),
];

/// `SignText.STREAM_CODEC` (SignText.java:43): four lines, optional filtered
/// lines, a dye color and the glowing flag; fixed-size lists carry no count.
static SIGN_TEXT: Shape = Struct(&[
    Struct(&[TEXT, TEXT, TEXT, TEXT]),
    Optional(&Struct(&[TEXT, TEXT, TEXT, TEXT])),
    VarInt,
    Bool,
]);

/// A stack or template: an item registry id, a count and its patch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemStack {
    pub item: u32,
    pub count: i32,
    pub patch: ComponentPatch,
}

/// `DataComponentPatch`: components added (with their exact value bytes)
/// and removed, by component-type id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComponentPatch {
    pub added: Vec<(u32, Box<[u8]>)>,
    pub removed: Vec<u32>,
}

impl ComponentPatch {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

/// One version's item grammar: each component id's shape plus the
/// registries its dispatches resolve against.
pub struct ItemCodec {
    registries: &'static RegistryTable,
    components: Vec<&'static Shape>,
    entity_data: &'static [Serializer],
    /// Rewrites of this version's changed components into the native layout,
    /// by component name.
    conversions: &'static [(&'static str, Conversion)],
    /// The same components' native layouts rewritten into this version's.
    from_native: &'static [(&'static str, Conversion)],
    /// Whether this grammar's own shapes write the next version's layout
    /// when translated (1.21.11's), so a component whose shape differs needs
    /// no named conversion.
    lowers: bool,
    air: u32,
}

impl ItemCodec {
    /// The grammar of the client's own values: the native version's layouts
    /// over [`RegistryTable::native`]'s ids, with the entity data a newer
    /// version added.
    pub fn native() -> &'static ItemCodec {
        static CODEC: OnceLock<ItemCodec> = OnceLock::new();
        CODEC.get_or_init(|| {
            Self::new(
                RegistryTable::native(),
                &[COMPONENTS_26_2],
                SERIALIZERS_26_3,
            )
            .expect("native item grammar")
        })
    }

    /// The grammar for `protocol`, when its component layouts are ported.
    pub fn for_protocol(protocol: i32) -> Option<&'static ItemCodec> {
        static CODECS: [OnceLock<Option<ItemCodec>>; EMBEDDED.len()] =
            [const { OnceLock::new() }; EMBEDDED.len()];
        let index = EMBEDDED
            .iter()
            .position(|e| e.version.protocol == protocol)?;
        CODECS[index]
            .get_or_init(|| {
                let name = EMBEDDED[index].version.name;
                let (shapes, entity_data): (&[_], _) = match name {
                    // Only item translation uses it; its entity data isn't
                    // read with this grammar.
                    "1.21.11" => (&[COMPONENTS_1_21_11, COMPONENTS_26_2], &[][..]),
                    // 26.1's layouts are 26.2's; the one component it lacks
                    // (`sulfur_cube_content`) isn't in its table.
                    "26.1" | "26.2" => (&[COMPONENTS_26_2], SERIALIZERS_26_2),
                    "26.3" => (&[COMPONENTS_26_3, COMPONENTS_26_2], SERIALIZERS_26_3),
                    _ => return None,
                };
                let mut codec =
                    Self::new(RegistryTable::for_protocol(protocol)?, shapes, entity_data)?;
                if name == "26.3" {
                    codec.conversions = CONVERSIONS_26_3;
                    codec.from_native = CONVERSIONS_TO_26_3;
                }
                codec.lowers = name == "1.21.11";
                Some(codec)
            })
            .as_ref()
    }

    /// `layers` are shape tables searched in order, so a version can list
    /// only what changed over an older one.
    fn new(
        registries: &'static RegistryTable,
        layers: &[&'static [(&'static str, Shape)]],
        entity_data: &'static [Serializer],
    ) -> Option<Self> {
        let components = registries
            .names(ClientRegistry::DataComponentType)
            .iter()
            .map(|name| {
                layers
                    .iter()
                    .find_map(|shapes| shapes.iter().find(|(n, _)| n == name))
                    .map(|(_, s)| s)
            })
            .collect::<Option<_>>()?;
        let air = registries.id_of(ClientRegistry::Item, "air")?;
        Some(Self {
            registries,
            components,
            entity_data,
            conversions: &[],
            from_native: &[],
            lowers: false,
            air,
        })
    }

    /// Component type `id`'s value layout.
    pub fn component_shape(&self, id: u32) -> Option<&'static Shape> {
        self.components.get(id as usize).copied()
    }

    pub fn registries(&self) -> &'static RegistryTable {
        self.registries
    }

    pub(crate) fn entity_data_serializers(&self) -> &'static [Serializer] {
        self.entity_data
    }

    /// `ItemStack.OPTIONAL_STREAM_CODEC`: a count (empty when not positive),
    /// the item, then the patch.
    pub fn read_stack(&self, r: &mut Reader) -> DecodeResult<Option<ItemStack>> {
        let count = r.var_i32()?;
        if count <= 0 {
            return Ok(None);
        }
        let item = self.read_item(r)?;
        let patch = self.read_patch(r, 0)?;
        Ok(Some(ItemStack { item, count, patch }))
    }

    /// `ItemStackTemplate.STREAM_CODEC`: the item, a count, then the patch;
    /// never empty.
    pub fn read_template(&self, r: &mut Reader) -> DecodeResult<ItemStack> {
        self.read_template_at(r, 0)
    }

    /// A stack in a component: a template, or through 1.21.11 a whole stack
    /// with its count first.
    pub fn read_held(&self, r: &mut Reader) -> DecodeResult<ItemStack> {
        if !self.lowers {
            return self.read_template(r);
        }
        self.read_stack(r)?
            .ok_or_else(|| r.error("empty item stack"))
    }

    /// [`ItemCodec::read_held`] in a slot of a container, which may be empty.
    pub fn read_held_slot(&self, r: &mut Reader) -> DecodeResult<Option<ItemStack>> {
        if self.lowers {
            self.read_stack(r)
        } else {
            r.optional(|r| self.read_template(r))
        }
    }

    /// Writes what [`ItemCodec::read_held`] reads.
    pub fn write_held(&self, buf: &mut Vec<u8>, stack: &ItemStack) {
        if self.lowers {
            write_stack(buf, Some(stack), false);
        } else {
            write_template(buf, stack);
        }
    }

    /// Writes what [`ItemCodec::read_held_slot`] reads.
    pub fn write_held_slot(&self, buf: &mut Vec<u8>, stack: Option<&ItemStack>) {
        if self.lowers {
            write_stack(buf, stack, false);
            return;
        }
        buf.push(u8::from(stack.is_some()));
        if let Some(stack) = stack {
            write_template(buf, stack);
        }
    }

    fn read_template_at(&self, r: &mut Reader, depth: u32) -> DecodeResult<ItemStack> {
        let item = self.read_item(r)?;
        let count = r.var_i32()?;
        if count == 0 || item == self.air {
            return Err(r.error("empty item template"));
        }
        let patch = self.read_patch(r, depth + 1)?;
        Ok(ItemStack { item, count, patch })
    }

    fn read_item(&self, r: &mut Reader) -> DecodeResult<u32> {
        let item = r.varint()?;
        if self
            .registries
            .name_of(ClientRegistry::Item, item)
            .is_none()
        {
            return Err(r.error("unknown item id"));
        }
        Ok(item)
    }

    /// `DataComponentPatch.STREAM_CODEC`.
    pub fn read_patch(&self, r: &mut Reader, depth: u32) -> DecodeResult<ComponentPatch> {
        if depth > MAX_DEPTH {
            return Err(r.error("item nested too deeply"));
        }
        let added_count = r.len(UNBOUNDED)?;
        let removed_count = r.len(UNBOUNDED)?;
        let mut patch = ComponentPatch {
            added: Vec::with_capacity(added_count),
            removed: Vec::with_capacity(removed_count),
        };
        for _ in 0..added_count {
            let id = r.varint()?;
            let start = r.pos();
            self.walk(r, self.component(r, id)?, depth + 1)?;
            patch.added.push((id, r.since(start).into()));
        }
        for _ in 0..removed_count {
            let id = r.varint()?;
            self.component(r, id)?;
            patch.removed.push(id);
        }
        Ok(patch)
    }

    fn component(&self, r: &Reader, id: u32) -> DecodeResult<&'static Shape> {
        self.components
            .get(id as usize)
            .copied()
            .ok_or_else(|| r.error("unknown data component type"))
    }

    /// Validates one component value of type `id` and returns its bytes.
    pub fn read_component<'a>(&self, r: &mut Reader<'a>, id: u32) -> DecodeResult<&'a [u8]> {
        let start = r.pos();
        self.walk(r, self.component(r, id)?, 0)?;
        Ok(r.since(start))
    }

    /// Validates and skips one value of `shape`.
    pub fn skip(&self, r: &mut Reader, shape: &'static Shape) -> DecodeResult<()> {
        self.walk(r, shape, 0)
    }

    fn walk(&self, r: &mut Reader, shape: &'static Shape, depth: u32) -> DecodeResult<()> {
        if depth > MAX_DEPTH {
            return Err(r.error("component nested too deeply"));
        }
        let depth = depth + 1;
        match shape {
            Unit => {}
            Bool => {
                r.bool()?;
            }
            Int | Float => {
                r.bytes(4)?;
            }
            Long | Double => {
                r.bytes(8)?;
            }
            VarInt => {
                r.varint()?;
            }
            Utf(max) => {
                r.utf(*max)?;
            }
            Uuid => {
                r.uuid()?;
            }
            Nbt => {
                if r.nbt()?[0] == 0 {
                    return Err(r.error("expected a non-empty NBT tag"));
                }
            }
            Compound => {
                if r.nbt()?[0] != 10 {
                    return Err(r.error("expected an NBT compound"));
                }
            }
            Optional(inner) => {
                if r.bool()? {
                    self.walk(r, inner, depth)?;
                }
            }
            List(max, inner) => {
                for _ in 0..r.len(*max)? {
                    self.walk(r, inner, depth)?;
                }
            }
            Map(key, value) => {
                for _ in 0..r.len(UNBOUNDED)? {
                    self.walk(r, key, depth)?;
                    self.walk(r, value, depth)?;
                }
            }
            Either(left, right) => {
                let inner = if r.bool()? { left } else { right };
                self.walk(r, inner, depth)?;
            }
            Struct(fields) => {
                for field in *fields {
                    self.walk(r, field, depth)?;
                }
            }
            Ref(inner) => self.walk(r, inner, depth)?,
            Holder(inline) | RegistryHolder(_, inline) => {
                if r.varint()? == 0 {
                    self.walk(r, inline, depth)?;
                }
            }
            RegistryId(_) => {
                r.varint()?;
            }
            RegistryIds(_) => {
                for _ in 0..r.len(UNBOUNDED)? {
                    r.varint()?;
                }
            }
            HolderSet | RegistryHolderSet(_) => match r.varint()? {
                0 => {
                    r.identifier()?;
                }
                n => {
                    for _ in 0..r.len_of(n as usize - 1)? {
                        r.varint()?;
                    }
                }
            },
            ById(arms) => {
                let id = r.varint()? as usize;
                // OutOfBoundsStrategy.ZERO
                self.walk(r, arms.get(id).unwrap_or(&arms[0]), depth)?;
            }
            ByRegistry(registry, arms) => {
                let inner = self.dispatch(r, *registry, arms)?;
                self.walk(
                    r,
                    inner.ok_or_else(|| r.error("unported dispatch type"))?,
                    depth,
                )?;
            }
            ByRegistryOr(registry, arms, rest) => {
                let inner = self.dispatch(r, *registry, arms)?;
                self.walk(r, inner.unwrap_or(rest), depth)?;
            }
            ItemTemplate => {
                self.read_template_at(r, depth)?;
            }
            CountFirstStack | OptionalCountFirstStack => {
                let count = r.var_i32()?;
                if count <= 0 {
                    if matches!(shape, CountFirstStack) {
                        return Err(r.error("empty item stack"));
                    }
                    return Ok(());
                }
                self.read_item(r)?;
                self.read_patch(r, depth)?;
            }
            TagKey => {
                r.identifier()?;
            }
            EitherHolder(inner) => {
                if r.bool()? {
                    self.walk(r, inner, depth)?;
                } else {
                    r.identifier()?;
                }
            }
            TypedComponent => {
                let id = r.varint()?;
                self.walk(r, self.component(r, id)?, depth)?;
            }
        }
        Ok(())
    }

    /// Reads a registry dispatch's type id and finds its arm, if listed.
    fn dispatch(
        &self,
        r: &mut Reader,
        registry: ClientRegistry,
        arms: &'static [(&'static str, Shape)],
    ) -> DecodeResult<Option<&'static Shape>> {
        let id = r.varint()?;
        let name = self
            .registries
            .name_of(registry, id)
            .ok_or_else(|| r.error("unknown dispatch type"))?;
        Ok(arms.iter().find(|(arm, _)| *arm == name).map(|(_, s)| s))
    }
}

/// Rewrites items read with one version's grammar into another's: the item,
/// component and dispatch ids are remapped, and a component the target lacks
/// or lays out differently is dropped (its counts rebuilt). A stack whose
/// item the target lacks becomes empty, and such a template is left out of
/// the list or optional holding it, as an entry is of a set of entries.
///
/// Effects, potions, villager types and predicate types are plain `VarInt`s
/// here: every version with an item grammar numbers them alike.
struct Translator<'c> {
    from: &'c ItemCodec,
    to: &'c ItemCodec,
    remaps: &'c RegistryRemaps,
}

impl ItemCodec {
    /// `ItemStack.OPTIONAL_STREAM_CODEC` read with this grammar, written in
    /// `to`'s ids.
    pub fn translate_stack(
        &self,
        r: &mut Reader,
        out: &mut Vec<u8>,
        to: &ItemCodec,
        remaps: &RegistryRemaps,
    ) -> DecodeResult<()> {
        self.translator(to, remaps).stack(r, out)
    }

    /// `ItemStackTemplate.STREAM_CODEC`; `false` (nothing written) when `to`
    /// lacks the item.
    pub fn translate_template(
        &self,
        r: &mut Reader,
        out: &mut Vec<u8>,
        to: &ItemCodec,
        remaps: &RegistryRemaps,
    ) -> DecodeResult<bool> {
        self.translator(to, remaps).template(r, out, 0)
    }

    /// `DataComponentPatch.STREAM_CODEC`.
    pub fn translate_patch(
        &self,
        r: &mut Reader,
        out: &mut Vec<u8>,
        to: &ItemCodec,
        remaps: &RegistryRemaps,
    ) -> DecodeResult<()> {
        self.translator(to, remaps).patch(r, out, 0)
    }

    /// Component `id`'s value as `to` numbers and lays it out; `None` when
    /// `to` can't carry it.
    pub fn translate_component(
        &self,
        id: u32,
        value: &[u8],
        to: &ItemCodec,
        remaps: &RegistryRemaps,
    ) -> Option<(u32, Vec<u8>)> {
        self.translator(to, remaps)
            .component(&mut Reader::new(value), id, 0)
            .ok()?
    }

    fn translator<'c>(&'c self, to: &'c ItemCodec, remaps: &'c RegistryRemaps) -> Translator<'c> {
        Translator {
            from: self,
            to,
            remaps,
        }
    }
}

impl Translator<'_> {
    fn stack(&self, r: &mut Reader, out: &mut Vec<u8>) -> DecodeResult<()> {
        let count = r.var_i32()?;
        if count <= 0 {
            write_varint(out, 0);
            return Ok(());
        }
        let item = self.item(r)?;
        let mut patch = Vec::new();
        self.patch(r, &mut patch, 0)?;
        match item {
            Some(item) => {
                write_varint(out, count as u32);
                write_varint(out, item);
                out.extend_from_slice(&patch);
            }
            None => write_varint(out, 0),
        }
        Ok(())
    }

    fn template(&self, r: &mut Reader, out: &mut Vec<u8>, depth: u32) -> DecodeResult<bool> {
        let item = self.item(r)?;
        let count = r.var_i32()?;
        let mut patch = Vec::new();
        self.patch(r, &mut patch, depth + 1)?;
        let Some(item) = item else {
            return Ok(false);
        };
        write_varint(out, item);
        write_varint(out, count as u32);
        out.extend_from_slice(&patch);
        Ok(true)
    }

    /// The rest of a count-first stack whose `count` was read, written as a
    /// template; `false` (nothing written) when the target lacks the item.
    fn count_first_template(
        &self,
        r: &mut Reader,
        out: &mut Vec<u8>,
        count: i32,
        depth: u32,
    ) -> DecodeResult<bool> {
        let item = self.item(r)?;
        let mut patch = Vec::new();
        self.patch(r, &mut patch, depth + 1)?;
        let Some(item) = item else {
            return Ok(false);
        };
        write_varint(out, item);
        write_varint(out, count as u32);
        out.extend_from_slice(&patch);
        Ok(true)
    }

    /// The item id in the target's space, `None` when it has no such item.
    fn item(&self, r: &mut Reader) -> DecodeResult<Option<u32>> {
        let item = self.from.read_item(r)?;
        Ok(self.remaps.remap(ClientRegistry::Item, item))
    }

    /// `DataComponentPatch.STREAM_CODEC`.
    fn patch(&self, r: &mut Reader, out: &mut Vec<u8>, depth: u32) -> DecodeResult<()> {
        if depth > MAX_DEPTH {
            return Err(r.error("item nested too deeply"));
        }
        let added_count = r.len(UNBOUNDED)?;
        let removed_count = r.len(UNBOUNDED)?;
        let mut added = (0, Vec::new());
        for _ in 0..added_count {
            let id = r.varint()?;
            if let Some((target, value)) = self.component(r, id, depth)? {
                write_varint(&mut added.1, target);
                added.1.extend_from_slice(&value);
                added.0 += 1;
            }
        }
        let mut removed = (0, Vec::new());
        for _ in 0..removed_count {
            let id = r.varint()?;
            self.from.component(r, id)?;
            if let Some(id) = self.remaps.remap(ClientRegistry::DataComponentType, id) {
                write_varint(&mut removed.1, id);
                removed.0 += 1;
            }
        }
        write_varint(out, added.0);
        write_varint(out, removed.0);
        out.extend_from_slice(&added.1);
        out.extend_from_slice(&removed.1);
        Ok(())
    }

    fn typed_component(&self, r: &mut Reader, out: &mut Vec<u8>, depth: u32) -> DecodeResult<bool> {
        let id = r.varint()?;
        let Some((target, value)) = self.component(r, id, depth)? else {
            return Ok(false);
        };
        write_varint(out, target);
        out.extend_from_slice(&value);
        Ok(true)
    }

    /// Component `id`'s target id and value in the target's layout, or `None`
    /// when it was dropped. The value is consumed either way.
    fn component(
        &self,
        r: &mut Reader,
        id: u32,
        depth: u32,
    ) -> DecodeResult<Option<(u32, Vec<u8>)>> {
        let shape = self.from.component(r, id)?;
        let target = self.remaps.remap(ClientRegistry::DataComponentType, id);
        let other = target.and_then(|target| self.to.component_shape(target));
        let mut value = Vec::new();
        let carried = match other {
            Some(other) if !std::ptr::eq(shape, other) => {
                if let Some(convert) = self.conversion(id) {
                    convert(self, r, &mut value, depth + 1)?
                } else if self.to.lowers {
                    self.older_value(r, &mut value, shape, other, depth + 1)?
                } else {
                    self.value(r, &mut value, shape, depth + 1)? && self.from.lowers
                }
            }
            _ => self.value(r, &mut value, shape, depth + 1)?,
        };
        Ok(target.filter(|_| carried).map(|target| (target, value)))
    }

    /// The conversion of component `id`, whose layout differs between the
    /// two: one of them is the native version, the other lists it.
    fn conversion(&self, id: u32) -> Option<Conversion> {
        let name = self
            .from
            .registries
            .name_of(ClientRegistry::DataComponentType, id)?;
        self.from
            .conversions
            .iter()
            .chain(self.to.from_native)
            .find(|(n, _)| *n == name)
            .map(|(_, convert)| *convert)
    }

    /// A static registry's `id` written in the target's ids, plus `offset`
    /// (1 in a holder); `false` when the target lacks the entry.
    fn registry_id(
        &self,
        out: &mut Vec<u8>,
        registry: ClientRegistry,
        id: u32,
        offset: u32,
    ) -> bool {
        let remapped = self.remaps.remap(registry, id);
        write_varint(out, remapped.map_or(0, |id| id + offset));
        remapped.is_some()
    }

    /// `len` of a static registry's ids in the target's, without those it
    /// lacks, after their count plus `offset` (1 in a holder set).
    fn registry_ids(
        &self,
        r: &mut Reader,
        out: &mut Vec<u8>,
        registry: ClientRegistry,
        len: usize,
        offset: u32,
    ) -> DecodeResult<()> {
        let mut ids = Vec::with_capacity(len);
        for _ in 0..len {
            ids.extend(self.remaps.remap(registry, r.varint()?));
        }
        write_varint(out, ids.len() as u32 + offset);
        for id in ids {
            write_varint(out, id);
        }
        Ok(())
    }

    /// One value of `shape`, rewritten into `out`; `false` when the target
    /// can't represent it (its bytes are then meaningless). The value is
    /// consumed either way.
    fn value(
        &self,
        r: &mut Reader,
        out: &mut Vec<u8>,
        shape: &'static Shape,
        depth: u32,
    ) -> DecodeResult<bool> {
        if depth > MAX_DEPTH {
            return Err(r.error("component nested too deeply"));
        }
        let depth = depth + 1;
        Ok(match shape {
            Unit | Bool | Int | Long | Float | Double | VarInt | Utf(_) | Uuid | Nbt | Compound
            | HolderSet => {
                let start = r.pos();
                self.from.walk(r, shape, depth)?;
                out.extend_from_slice(r.since(start));
                true
            }
            Optional(inner) => {
                if !r.bool()? {
                    out.push(0);
                    return Ok(true);
                }
                let mut value = Vec::new();
                let carried = self.value(r, &mut value, inner, depth)?;
                if carried {
                    out.push(1);
                    out.extend_from_slice(&value);
                    true
                } else {
                    // A template the target lacks is an absent one.
                    out.push(0);
                    matches!(inner, ItemTemplate | CountFirstStack)
                }
            }
            List(max, inner) => {
                let len = r.len(*max)?;
                let (mut kept, mut items) = (0, Vec::new());
                let mut carried = true;
                for _ in 0..len {
                    let mut item = Vec::new();
                    if self.value(r, &mut item, inner, depth)? {
                        kept += 1;
                        items.extend_from_slice(&item);
                    } else if !matches!(inner, ItemTemplate | CountFirstStack) {
                        carried = false;
                    }
                }
                write_varint(out, kept);
                out.extend_from_slice(&items);
                carried
            }
            Map(key, value) => {
                let len = r.len(UNBOUNDED)?;
                write_varint(out, len as u32);
                let mut carried = true;
                for _ in 0..len {
                    carried &= self.value(r, out, key, depth)?;
                    carried &= self.value(r, out, value, depth)?;
                }
                carried
            }
            Either(left, right) => {
                let is_left = r.bool()?;
                out.push(u8::from(is_left));
                self.value(r, out, if is_left { left } else { right }, depth)?
            }
            Struct(fields) => {
                let mut carried = true;
                for field in *fields {
                    carried &= self.value(r, out, field, depth)?;
                }
                carried
            }
            Ref(inner) => self.value(r, out, inner, depth)?,
            Holder(inline) => {
                let id = r.varint()?;
                write_varint(out, id);
                id != 0 || self.value(r, out, inline, depth)?
            }
            RegistryHolder(registry, inline) => match r.varint()? {
                0 => {
                    write_varint(out, 0);
                    self.value(r, out, inline, depth)?
                }
                id => self.registry_id(out, *registry, id - 1, 1),
            },
            RegistryId(registry) => {
                let id = r.varint()?;
                self.registry_id(out, *registry, id, 0)
            }
            RegistryIds(registry) => {
                let len = r.len(UNBOUNDED)?;
                self.registry_ids(r, out, *registry, len, 0)?;
                true
            }
            RegistryHolderSet(registry) => {
                match r.varint()? {
                    0 => {
                        write_varint(out, 0);
                        crate::wire::write_utf(out, r.identifier()?);
                    }
                    n => {
                        let len = r.len_of(n as usize - 1)?;
                        self.registry_ids(r, out, *registry, len, 1)?;
                    }
                }
                true
            }
            ById(arms) => {
                let id = r.varint()?;
                write_varint(out, id);
                // OutOfBoundsStrategy.ZERO
                self.value(r, out, arms.get(id as usize).unwrap_or(&arms[0]), depth)?
            }
            ByRegistry(registry, arms) | ByRegistryOr(registry, arms, _) => {
                let id = r.varint()?;
                let name = self
                    .from
                    .registries
                    .name_of(*registry, id)
                    .ok_or_else(|| r.error("unknown dispatch type"))?;
                let inner = match (arms.iter().find(|(arm, _)| *arm == name), shape) {
                    (Some((_, inner)), _) => inner,
                    (None, ByRegistryOr(_, _, rest)) => rest,
                    (None, _) => return Err(r.error("unported dispatch type")),
                };
                let target = self.remaps.remap(*registry, id);
                write_varint(out, target.unwrap_or(0));
                self.value(r, out, inner, depth)? && target.is_some()
            }
            ItemTemplate => self.template(r, out, depth)?,
            TypedComponent => self.typed_component(r, out, depth)?,
            CountFirstStack => {
                let count = r.var_i32()?;
                if count <= 0 {
                    return Err(r.error("empty item stack"));
                }
                self.count_first_template(r, out, count, depth)?
            }
            OptionalCountFirstStack => {
                let count = r.var_i32()?;
                let mut template = Vec::new();
                if count > 0 && self.count_first_template(r, &mut template, count, depth)? {
                    out.push(1);
                    out.extend_from_slice(&template);
                } else {
                    // Empty, or an item the target lacks: an absent slot.
                    out.push(0);
                }
                true
            }
            TagKey => {
                write_varint(out, 0);
                crate::wire::write_utf(out, r.identifier()?);
                true
            }
            EitherHolder(inner) => {
                if r.bool()? {
                    self.value(r, out, inner, depth)?
                } else {
                    r.identifier()?;
                    false
                }
            }
        })
    }
}

impl Translator<'_> {
    /// One value of `shape`, which the target, the older version of the two,
    /// lays out as `other`: what [`Translator::value`] makes of that
    /// version's shapes, undone.
    fn older_value(
        &self,
        r: &mut Reader,
        out: &mut Vec<u8>,
        shape: &'static Shape,
        other: &'static Shape,
        depth: u32,
    ) -> DecodeResult<bool> {
        if depth > MAX_DEPTH {
            return Err(r.error("component nested too deeply"));
        }
        let depth = depth + 1;
        Ok(match (shape, other) {
            (Ref(shape), _) => self.older_value(r, out, shape, other, depth)?,
            (_, Ref(other)) => self.older_value(r, out, shape, other, depth)?,
            (_, EitherHolder(holder)) => {
                out.push(1);
                self.older_value(r, out, shape, holder, depth)?
            }
            (HolderSet, TagKey) => {
                let mut set = Vec::new();
                self.value(r, &mut set, shape, depth)?;
                // A set that isn't a tag starts with its size.
                let tag = set.strip_prefix(&[0]);
                out.extend_from_slice(tag.unwrap_or_default());
                tag.is_some()
            }
            (ItemTemplate, CountFirstStack) => {
                let item = self.item(r)?;
                let count = r.var_i32()?;
                write_varint(out, count as u32);
                write_varint(out, item.unwrap_or(0));
                self.patch(r, out, depth + 1)?;
                item.is_some()
            }
            (Optional(shape), OptionalCountFirstStack) => {
                let mut stack = Vec::new();
                if r.bool()? && self.older_value(r, &mut stack, shape, &CountFirstStack, depth)? {
                    out.extend_from_slice(&stack);
                } else {
                    write_varint(out, 0);
                }
                true
            }
            (Optional(shape), Optional(other)) => {
                let present = r.bool()?;
                out.push(u8::from(present));
                !present || self.older_value(r, out, shape, other, depth)?
            }
            (List(max, shape), List(_, other)) => {
                let (mut kept, mut items) = (0, Vec::new());
                let mut carried = true;
                for _ in 0..r.len(*max)? {
                    let mut item = Vec::new();
                    if self.older_value(r, &mut item, shape, other, depth)? {
                        kept += 1;
                        items.extend_from_slice(&item);
                    } else {
                        carried &= matches!(shape, ItemTemplate);
                    }
                }
                write_varint(out, kept);
                out.extend_from_slice(&items);
                carried
            }
            (Struct(fields), Struct(others)) => {
                let mut carried = true;
                for (field, other) in fields.iter().zip(*others) {
                    carried &= self.older_value(r, out, field, other, depth)?;
                }
                carried
            }
            _ => self.value(r, out, shape, depth)?,
        })
    }
}

/// Rewrites one component value from a version's layout into the native one
/// or back; `false` when it can't be represented there. The value is consumed
/// either way.
type Conversion = fn(&Translator, &mut Reader, &mut Vec<u8>, u32) -> DecodeResult<bool>;

/// 26.3's changed components in 26.2's layouts.
static CONVERSIONS_26_3: &[(&str, Conversion)] = &[
    ("consumable", consumable_26_2),
    ("death_protection", consume_effects_26_2),
    ("trim", trim_26_2),
    ("provides_trim_material", trim_material_26_2),
    ("instrument", instrument_26_2),
    ("pot_decorations", pot_decorations_26_2),
    ("attack_animation", swing_animation),
];

/// 26.2's layouts of those components in 26.3's.
static CONVERSIONS_TO_26_3: &[(&str, Conversion)] = &[
    ("consumable", consumable_26_3),
    ("death_protection", consume_effects_26_3),
    ("trim", trim_26_3),
    ("provides_trim_material", trim_material_26_3),
    ("instrument", instrument_26_3),
    ("pot_decorations", pot_decorations_26_3),
    ("swing_animation", swing_animation),
];

/// `SwingAnimation.STREAM_CODEC`, a component 26.3 gave another name.
static SWING_ANIMATION: Shape = Struct(&[VarInt, VarInt]);

fn swing_animation(
    t: &Translator,
    r: &mut Reader,
    out: &mut Vec<u8>,
    depth: u32,
) -> DecodeResult<bool> {
    t.value(r, out, &SWING_ANIMATION, depth)
}

/// `consumable`: only a `teleport_randomly` effect changed.
fn consumable_26_2(
    t: &Translator,
    r: &mut Reader,
    out: &mut Vec<u8>,
    depth: u32,
) -> DecodeResult<bool> {
    let head = t.value(r, out, &CONSUMABLE_HEAD, depth)?;
    Ok(consume_effects_26_2(t, r, out, depth)? && head)
}

fn consumable_26_3(
    t: &Translator,
    r: &mut Reader,
    out: &mut Vec<u8>,
    depth: u32,
) -> DecodeResult<bool> {
    let head = t.value(r, out, &CONSUMABLE_HEAD, depth)?;
    Ok(consume_effects_26_3(t, r, out, depth)? && head)
}

/// A list of consume effects, dropping 26.3's `directionalParticles` from
/// `teleport_randomly` (TeleportRandomlyConsumeEffect.java:42).
fn consume_effects_26_2(
    t: &Translator,
    r: &mut Reader,
    out: &mut Vec<u8>,
    depth: u32,
) -> DecodeResult<bool> {
    consume_effects(t, r, out, depth, |r, _| r.bool().map(drop))
}

/// Adds `directionalParticles` at its default.
fn consume_effects_26_3(
    t: &Translator,
    r: &mut Reader,
    out: &mut Vec<u8>,
    depth: u32,
) -> DecodeResult<bool> {
    consume_effects(t, r, out, depth, |_, out| {
        out.push(1);
        Ok(())
    })
}

/// A list of consume effects; `directional_particles` rewrites what follows
/// the diameter of `teleport_randomly`.
fn consume_effects(
    t: &Translator,
    r: &mut Reader,
    out: &mut Vec<u8>,
    depth: u32,
    directional_particles: fn(&mut Reader, &mut Vec<u8>) -> DecodeResult<()>,
) -> DecodeResult<bool> {
    let ByRegistry(registry, arms) = &CONSUME_EFFECT_26_3 else {
        unreachable!("consume effects dispatch by type");
    };
    let effects = r.len(UNBOUNDED)?;
    write_varint(out, effects as u32);
    let mut carried = true;
    for _ in 0..effects {
        let id = r.varint()?;
        let name = t
            .from
            .registries
            .name_of(*registry, id)
            .ok_or_else(|| r.error("unknown dispatch type"))?;
        let target = t.remaps.remap(*registry, id);
        write_varint(out, target.unwrap_or(0));
        carried &= target.is_some();
        if name == "teleport_randomly" {
            out.extend_from_slice(r.bytes(4)?); // diameter
            directional_particles(r, out)?;
            continue;
        }
        let arm = arms
            .iter()
            .find(|(arm, _)| *arm == name)
            .map(|(_, shape)| shape)
            .ok_or_else(|| r.error("unported dispatch type"))?;
        carried &= t.value(r, out, arm, depth)?;
    }
    Ok(carried)
}

/// `trim`: the material, then the pattern (unchanged).
fn trim_26_2(t: &Translator, r: &mut Reader, out: &mut Vec<u8>, depth: u32) -> DecodeResult<bool> {
    let material = trim_material_26_2(t, r, out, depth)?;
    let pattern = t.value(r, out, &TRIM_PATTERN, depth)?;
    Ok(material && pattern)
}

fn trim_26_3(t: &Translator, r: &mut Reader, out: &mut Vec<u8>, depth: u32) -> DecodeResult<bool> {
    let material = trim_material_26_3(t, r, out, depth)?;
    let pattern = t.value(r, out, &TRIM_PATTERN, depth)?;
    Ok(material && pattern)
}

/// The trim materials whose 26.2 asset group swaps in a darker texture on
/// armour of the same material (MaterialAssetGroup.java:38-44).
const DARKER_TRIMS: [&str; 5] = ["iron", "netherite", "copper", "gold", "diamond"];

/// A trim material holder; an inline one's palette id (`trim/<name>`,
/// TrimMaterials.java:75) becomes 26.2's asset group for `<name>`, with the
/// darker override 26.2 gives that material.
fn trim_material_26_2(
    t: &Translator,
    r: &mut Reader,
    out: &mut Vec<u8>,
    depth: u32,
) -> DecodeResult<bool> {
    let holder = r.varint()?;
    write_varint(out, holder);
    if holder != 0 {
        return Ok(true);
    }
    let palette = r.identifier()?;
    let name = palette.rsplit(['/', ':']).next().unwrap_or(palette);
    crate::wire::write_utf(out, name);
    if DARKER_TRIMS.contains(&name) {
        write_varint(out, 1);
        crate::wire::write_utf(out, &format!("minecraft:{name}"));
        crate::wire::write_utf(out, &format!("{name}_darker"));
    } else {
        write_varint(out, 0);
    }
    t.value(r, out, &TEXT, depth)
}

/// [`trim_material_26_2`] undone: an inline material's asset group becomes
/// its palette.
fn trim_material_26_3(
    t: &Translator,
    r: &mut Reader,
    out: &mut Vec<u8>,
    depth: u32,
) -> DecodeResult<bool> {
    let holder = r.varint()?;
    write_varint(out, holder);
    if holder != 0 {
        return Ok(true);
    }
    let name = r.utf(MAX_STRING_LENGTH)?;
    crate::wire::write_utf(out, &format!("minecraft:trim/{name}"));
    for _ in 0..r.len(UNBOUNDED)? {
        r.identifier()?;
        r.utf(MAX_STRING_LENGTH)?;
    }
    t.value(r, out, &TEXT, depth)
}

/// An instrument holder; an inline one drops 26.3's `durabilityDamage`
/// (Instrument.java:29).
fn instrument_26_2(
    t: &Translator,
    r: &mut Reader,
    out: &mut Vec<u8>,
    depth: u32,
) -> DecodeResult<bool> {
    let holder = r.varint()?;
    write_varint(out, holder);
    if holder != 0 {
        return Ok(true);
    }
    let mut carried = t.value(r, out, &SOUND, depth)?;
    out.extend_from_slice(r.bytes(8)?); // use duration, range
    r.varint()?;
    carried &= t.value(r, out, &TEXT, depth)?;
    Ok(carried)
}

/// Adds `durabilityDamage` to an inline instrument at its default.
fn instrument_26_3(
    t: &Translator,
    r: &mut Reader,
    out: &mut Vec<u8>,
    depth: u32,
) -> DecodeResult<bool> {
    let holder = r.varint()?;
    write_varint(out, holder);
    if holder != 0 {
        return Ok(true);
    }
    let sound = t.value(r, out, &SOUND, depth)?;
    out.extend_from_slice(r.bytes(8)?); // use duration, range
    write_varint(out, 0);
    Ok(t.value(r, out, &TEXT, depth)? && sound)
}

/// `pot_decorations`: 26.3's four optional templates (back, left, right,
/// front) as 26.2's list of four item ids, an absent or unknown side being a
/// brick as in `PotDecorations.ordered`.
fn pot_decorations_26_2(
    t: &Translator,
    r: &mut Reader,
    out: &mut Vec<u8>,
    depth: u32,
) -> DecodeResult<bool> {
    let brick =
        t.to.registries
            .id_of(ClientRegistry::Item, "brick")
            .ok_or_else(|| r.error("no brick item"))?;
    write_varint(out, 4);
    for _ in 0..4 {
        let mut item = brick;
        if r.bool()? {
            if let Some(id) = t.item(r)? {
                item = id;
            }
            r.var_i32()?; // count
            t.patch(r, &mut Vec::new(), depth)?;
        }
        write_varint(out, item);
    }
    Ok(true)
}

/// [`pot_decorations_26_2`] undone: a side of brick has no decoration.
fn pot_decorations_26_3(
    t: &Translator,
    r: &mut Reader,
    out: &mut Vec<u8>,
    _depth: u32,
) -> DecodeResult<bool> {
    let brick = t.from.registries.id_of(ClientRegistry::Item, "brick");
    let sides = r.list(4, |r| r.varint())?;
    for side in 0..4 {
        let item = sides
            .get(side)
            .filter(|&&item| Some(item) != brick)
            .and_then(|&item| t.remaps.remap(ClientRegistry::Item, item));
        out.push(u8::from(item.is_some()));
        if let Some(item) = item {
            write_template(
                out,
                &ItemStack {
                    item,
                    count: 1,
                    patch: ComponentPatch::default(),
                },
            );
        }
    }
    Ok(true)
}

/// Writes `ItemStack.OPTIONAL_STREAM_CODEC`; see [`write_patch`].
pub fn write_stack(buf: &mut Vec<u8>, stack: Option<&ItemStack>, delimited: bool) {
    let Some(stack) = stack else {
        write_varint(buf, 0);
        return;
    };
    write_varint(buf, stack.count as u32);
    write_varint(buf, stack.item);
    write_patch(buf, &stack.patch, delimited);
}

/// Writes `ItemStackTemplate.STREAM_CODEC`.
pub fn write_template(buf: &mut Vec<u8>, template: &ItemStack) {
    write_varint(buf, template.item);
    write_varint(buf, template.count as u32);
    write_patch(buf, &template.patch, false);
}

/// Writes `DataComponentPatch.STREAM_CODEC`, or with `delimited` its
/// `DELIMITED_STREAM_CODEC`, which length-prefixes each value.
pub fn write_patch(buf: &mut Vec<u8>, patch: &ComponentPatch, delimited: bool) {
    write_varint(buf, patch.added.len() as u32);
    write_varint(buf, patch.removed.len() as u32);
    for (id, value) in &patch.added {
        write_varint(buf, *id);
        if delimited {
            write_varint(buf, value.len() as u32);
        }
        buf.extend_from_slice(value);
    }
    for id in &patch.removed {
        write_varint(buf, *id);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const PROTOCOL_26_2: i32 = 776;

    pub(crate) fn codec() -> &'static ItemCodec {
        ItemCodec::for_protocol(PROTOCOL_26_2).expect("26.2 item grammar")
    }

    pub(crate) fn id(registry: ClientRegistry, name: &str) -> u32 {
        codec()
            .registries()
            .id_of(registry, name)
            .unwrap_or_else(|| panic!("{name} in 26.2"))
    }

    fn component(name: &str) -> u32 {
        id(ClientRegistry::DataComponentType, name)
    }

    fn item(name: &str) -> u32 {
        id(ClientRegistry::Item, name)
    }

    /// Wire bytes built field by field from the vanilla codecs.
    #[derive(Default)]
    struct Wire(Vec<u8>);

    impl Wire {
        fn var(mut self, v: u32) -> Self {
            write_varint(&mut self.0, v);
            self
        }
        fn bool(mut self, v: bool) -> Self {
            self.0.push(v as u8);
            self
        }
        fn f32(mut self, v: f32) -> Self {
            self.0.extend(v.to_be_bytes());
            self
        }
        fn f64(mut self, v: f64) -> Self {
            self.0.extend(v.to_be_bytes());
            self
        }
        fn i32(mut self, v: i32) -> Self {
            self.0.extend(v.to_be_bytes());
            self
        }
        fn str(mut self, s: &str) -> Self {
            crate::wire::write_utf(&mut self.0, s);
            self
        }
        fn bytes(mut self, b: &[u8]) -> Self {
            self.0.extend(b);
            self
        }
        /// An NBT string tag: the text component `"hi"`.
        fn text(self) -> Self {
            self.bytes(&[8, 0, 2, b'h', b'i'])
        }
        fn empty_compound(self) -> Self {
            self.bytes(&[10, 0])
        }
        /// A patch holding one component value.
        fn patch(self, name: &str, value: Wire) -> Self {
            self.var(1).var(0).var(component(name)).bytes(&value.0)
        }
        fn template(self, item_name: &str, count: u32) -> Self {
            self.var(item(item_name)).var(count).var(0).var(0)
        }
    }

    /// Decodes a one-component patch and checks it spans exactly `value`.
    fn assert_component(name: &str, value: Wire) {
        let bytes = Wire::default().patch(name, Wire(value.0.clone())).0;
        let mut r = Reader::new(&bytes);
        let patch = codec()
            .read_patch(&mut r, 0)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(r.ensure_eof(), Ok(()), "{name} left bytes");
        assert_eq!(patch.added, [(component(name), value.0.into())], "{name}");
    }

    #[test]
    fn every_26_2_component_has_a_shape() {
        let names = codec()
            .registries()
            .names(ClientRegistry::DataComponentType);
        assert_eq!(names.len(), 111);
        for (name, _) in COMPONENTS_26_2 {
            assert!(
                names.iter().any(|n| n == name),
                "{name} isn't a 26.2 component"
            );
        }
    }

    #[test]
    fn particle_options_name_26_2_particle_types() {
        let ByRegistryOr(registry, arms, _) = &PARTICLE else {
            unreachable!()
        };
        let names = codec().registries().names(*registry);
        assert_eq!(names.len(), 125);
        for (name, _) in *arms {
            assert!(
                names.iter().any(|n| n == name),
                "{name} isn't a 26.2 particle type"
            );
        }
    }

    #[test]
    fn item_particles_carry_a_template() {
        let mut bytes = Wire::default()
            .var(id(ClientRegistry::ParticleType, "item"))
            .var(item("stick"))
            .var(1)
            .var(0)
            .var(0)
            .0;
        bytes.push(0xEE);
        let mut r = Reader::new(&bytes);
        codec().skip(&mut r, &PARTICLE).expect("item particle");
        assert_eq!(r.u8(), Ok(0xEE));
    }

    #[test]
    fn optional_stacks_round_trip() {
        assert_eq!(codec().read_stack(&mut Reader::new(&[0])), Ok(None));

        let enchantments = Wire::default().var(1).var(5).var(3);
        let bytes = Wire::default()
            .var(2)
            .var(item("diamond_sword"))
            .var(2)
            .var(1)
            .var(component("enchantments"))
            .bytes(&enchantments.0)
            .var(component("custom_name"))
            .text()
            .var(component("damage"))
            .0;
        let stack = codec()
            .read_stack(&mut Reader::new(&bytes))
            .unwrap()
            .unwrap();
        assert_eq!((stack.item, stack.count), (item("diamond_sword"), 2));
        assert_eq!(stack.patch.removed, [component("damage")]);
        let mut out = Vec::new();
        write_stack(&mut out, Some(&stack), false);
        assert_eq!(out, bytes);
    }

    #[test]
    fn delimited_patches_length_prefix_each_value() {
        let patch = ComponentPatch {
            added: vec![(component("max_stack_size"), [16].into())],
            removed: vec![component("lore")],
        };
        let mut out = Vec::new();
        write_patch(&mut out, &patch, true);
        let expected = Wire::default()
            .var(1)
            .var(1)
            .var(component("max_stack_size"))
            .var(1)
            .var(16)
            .var(component("lore"))
            .0;
        assert_eq!(out, expected);
    }

    #[test]
    fn templates_are_item_then_count_and_never_empty() {
        let bytes = Wire::default().template("stone", 3).0;
        let t = codec().read_template(&mut Reader::new(&bytes)).unwrap();
        assert_eq!((t.item, t.count), (item("stone"), 3));
        let mut out = Vec::new();
        write_template(&mut out, &t);
        assert_eq!(out, bytes);

        for bad in [
            Wire::default().template("air", 1),
            Wire::default().template("stone", 0),
        ] {
            assert!(codec().read_template(&mut Reader::new(&bad.0)).is_err());
        }
    }

    #[test]
    fn nested_item_components() {
        // A container holding an empty slot and a bundle with one stone.
        let bundle = Wire::default().var(1).template("stone", 1);
        let nested = Wire::default()
            .var(item("bundle"))
            .var(1)
            .patch("bundle_contents", bundle);
        assert_component(
            "container",
            Wire::default()
                .var(2)
                .bool(false)
                .bool(true)
                .bytes(&nested.0),
        );
        assert_component("use_remainder", Wire::default().template("bowl", 1));
        assert_component(
            "charged_projectiles",
            Wire::default().var(1).template("arrow", 1),
        );
    }

    #[test]
    fn block_predicates_with_component_matchers() {
        let predicate = Wire::default()
            // blocks: a direct set of one block
            .bool(true)
            .var(2)
            .var(1)
            // properties: facing=north, then an empty range
            .bool(true)
            .var(2)
            .str("facing")
            .bool(true)
            .str("north")
            .str("age")
            .bool(false)
            .bool(true)
            .str("1")
            .bool(false)
            // no nbt
            .bool(false)
            // exact: damage = 3; partial: "has custom_data" by component type
            .var(1)
            .var(component("damage"))
            .var(3)
            .var(1)
            .bool(false)
            .var(component("custom_data"))
            .empty_compound();
        assert_component("can_place_on", Wire::default().var(1).bytes(&predicate.0));
    }

    #[test]
    fn attribute_modifier_displays() {
        let entry = |display: Wire| {
            Wire::default()
                .var(0)
                .str("minecraft:base")
                .f64(1.5)
                .var(0)
                .var(1)
                .bytes(&display.0)
        };
        let mut list = Wire::default().var(3);
        for display in [
            Wire::default().var(0),
            Wire::default().var(1),
            Wire::default().var(2).text(),
        ] {
            list = list.bytes(&entry(display).0);
        }
        assert_component("attribute_modifiers", list);
    }

    #[test]
    fn consumables_with_every_effect() {
        let effect = |name: &str| Wire::default().var(id(ClientRegistry::ConsumeEffectType, name));
        let details = |hidden: Option<Wire>| {
            let w = Wire::default()
                .var(1)
                .var(200)
                .bool(false)
                .bool(true)
                .bool(true);
            match hidden {
                Some(h) => w.bool(true).bytes(&h.0),
                None => w.bool(false),
            }
        };
        let effects = Wire::default()
            .var(5)
            .bytes(&effect("apply_effects").0)
            .var(1)
            .var(3)
            .bytes(&details(Some(details(None))).0)
            .f32(0.5)
            .bytes(&effect("remove_effects").0)
            .var(0)
            .str("minecraft:harmful")
            .bytes(&effect("clear_all_effects").0)
            .bytes(&effect("teleport_randomly").0)
            .f32(16.0)
            .bytes(&effect("play_sound").0)
            .var(0)
            .str("minecraft:custom")
            .bool(true)
            .f32(8.0);
        assert_component(
            "consumable",
            Wire::default()
                .f32(1.6)
                .var(1)
                .var(10)
                .bool(true)
                .bytes(&effects.0),
        );
    }

    #[test]
    fn written_books_and_profiles() {
        assert_component(
            "written_book_content",
            Wire::default()
                .str("title")
                .bool(false)
                .str("author")
                .var(0)
                .var(1)
                .text()
                .bool(true)
                .text()
                .bool(true),
        );
        let properties = Wire::default()
            .var(1)
            .str("textures")
            .str("e30=")
            .bool(false);
        assert_component(
            "profile",
            Wire::default()
                .bool(true)
                .bytes(&[0; 16])
                .str("Steve")
                .bytes(&properties.0)
                .bool(false)
                .bool(false)
                .bool(false)
                .bool(true)
                .bool(true),
        );
        assert_component(
            "profile",
            Wire::default()
                .bool(false)
                .bool(true)
                .str("Alex")
                .bool(false)
                .var(0)
                .bool(true)
                .str("minecraft:skin")
                .bool(false)
                .bool(false)
                .bool(false),
        );
    }

    #[test]
    fn equipment_and_combat_components() {
        assert_component(
            "equippable",
            Wire::default()
                .var(4)
                .var(12)
                .bool(true)
                .str("minecraft:diamond")
                .bool(false)
                .bool(true)
                .var(0)
                .str("minecraft:can_wear_horse_armor")
                .bool(true)
                .bool(true)
                .bool(false)
                .bool(false)
                .bool(true)
                .var(0)
                .str("minecraft:shear")
                .bool(false),
        );
        assert_component(
            "blocks_attacks",
            Wire::default()
                .f32(0.25)
                .f32(1.0)
                .var(1)
                .f32(90.0)
                .bool(false)
                .f32(0.0)
                .f32(1.0)
                .f32(3.0)
                .f32(1.0)
                .f32(1.0)
                .bool(false)
                .bool(true)
                .var(7)
                .bool(false),
        );
    }

    #[test]
    fn fireworks_and_banners() {
        let explosion = Wire::default()
            .var(1)
            .var(2)
            .i32(0xFF0000)
            .i32(0x00FF00)
            .var(0)
            .bool(true)
            .bool(false);
        assert_component(
            "fireworks",
            Wire::default().var(2).var(1).bytes(&explosion.0),
        );
        assert_component(
            "banner_patterns",
            Wire::default()
                .var(2)
                .var(3)
                .var(14)
                .var(0)
                .str("minecraft:custom")
                .str("block.minecraft.banner.custom")
                .var(1),
        );
    }

    #[test]
    fn hostile_input_fails_cleanly() {
        // Bundles nested past the depth cap.
        let mut bytes = Vec::new();
        for _ in 0..600 {
            write_varint(&mut bytes, 1);
            write_varint(&mut bytes, 0);
            write_varint(&mut bytes, component("bundle_contents"));
            write_varint(&mut bytes, 1);
            write_varint(&mut bytes, item("bundle"));
            write_varint(&mut bytes, 1);
        }
        bytes.extend([0, 0]);
        let err = codec().read_patch(&mut Reader::new(&bytes), 0).unwrap_err();
        assert!(err.what.contains("too deeply"), "{err}");

        let unknown = Wire::default().var(1).var(0).var(999).0;
        assert!(codec().read_patch(&mut Reader::new(&unknown), 0).is_err());

        let truncated = Wire::default()
            .var(1)
            .var(0)
            .var(component("custom_name"))
            .0;
        assert!(codec().read_patch(&mut Reader::new(&truncated), 0).is_err());

        let end_text = Wire::default()
            .patch("custom_name", Wire::default().bytes(&[0]))
            .0;
        assert!(codec().read_patch(&mut Reader::new(&end_text), 0).is_err());
    }

    const PROTOCOL_26_3: i32 = 777;

    fn codec_26_3() -> &'static ItemCodec {
        ItemCodec::for_protocol(PROTOCOL_26_3).expect("26.3 item grammar")
    }

    fn id_26_3(registry: ClientRegistry, name: &str) -> u32 {
        codec_26_3()
            .registries()
            .id_of(registry, name)
            .unwrap_or_else(|| panic!("{name} in 26.3"))
    }

    fn component_26_3(name: &str) -> u32 {
        id_26_3(ClientRegistry::DataComponentType, name)
    }

    fn item_26_3(name: &str) -> u32 {
        id_26_3(ClientRegistry::Item, name)
    }

    /// Decodes a one-component 26.3 patch and checks it spans exactly `value`.
    fn assert_component_26_3(name: &str, value: Wire) {
        let bytes = Wire::default()
            .var(1)
            .var(0)
            .var(component_26_3(name))
            .bytes(&value.0)
            .0;
        let mut r = Reader::new(&bytes);
        codec_26_3()
            .read_patch(&mut r, 0)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(r.ensure_eof(), Ok(()), "{name} left bytes");
    }

    /// The layouts of 26.3's added and changed components, from its
    /// decompiled codecs.
    #[test]
    fn grammar_26_3_reads_its_new_and_changed_components() {
        let animation = || Wire::default().var(1).var(10);
        let resolvable_fuel = || {
            Wire::default()
                .bool(true)
                .i32(200)
                .bool(false)
                .str("minecraft:x")
        };
        let sign = || {
            Wire::default()
                .text()
                .text()
                .text()
                .text()
                .bool(false)
                .var(3)
                .bool(true)
        };
        assert_component_26_3("attack_animation", animation());
        assert_component_26_3("interact_animation", animation());
        assert_component_26_3("block_transformer", Wire::default().var(3));
        assert_component_26_3("villager_food", Wire::default().var(4));
        assert_component_26_3("compostable", Wire::default().bool(true).i32(65));
        assert_component_26_3(
            "compostable",
            Wire::default().bool(false).str("minecraft:x"),
        );
        assert_component_26_3("cooking_fuel", resolvable_fuel());
        assert_component_26_3("brewing_fuel", resolvable_fuel());
        assert_component_26_3("mob_visibility", Wire::default().var(2).var(5).f32(0.5));
        assert_component_26_3("provides_pottery_pattern", Wire::default().var(1));
        assert_component_26_3("sign_text_front", sign());
        assert_component_26_3("sign_text_back", sign());
        assert_component_26_3("waxed", Wire::default());
        assert_component_26_3("cushion/color", Wire::default().var(2));
        // Four optional templates: back only.
        let pot = Wire::default()
            .bool(true)
            .var(item_26_3("brick"))
            .var(1)
            .var(0)
            .var(0)
            .bool(false)
            .bool(false)
            .bool(false);
        assert_component_26_3("pot_decorations", pot);
        // An inline instrument: sound (inline location, no range), use
        // duration, range, durability damage, description.
        let instrument = Wire::default()
            .var(0)
            .var(0)
            .str("minecraft:goat")
            .bool(false)
            .f32(7.0)
            .f32(256.0)
            .var(1)
            .text();
        assert_component_26_3("instrument", instrument);
        let teleport = id_26_3(ClientRegistry::ConsumeEffectType, "teleport_randomly");
        let consumable = Wire::default()
            .f32(1.6)
            .var(1)
            .var(1)
            .bool(true)
            .var(1)
            .var(teleport)
            .f32(16.0)
            .bool(true);
        assert_component_26_3("consumable", consumable);
        let trim = Wire::default().var(0).str("minecraft:gold").text().var(1);
        assert_component_26_3("trim", trim);
    }

    const PROTOCOL_1_21_11: i32 = 774;

    fn codec_1_21_11() -> &'static ItemCodec {
        ItemCodec::for_protocol(PROTOCOL_1_21_11).expect("1.21.11 item grammar")
    }

    fn id_1_21_11(registry: ClientRegistry, name: &str) -> u32 {
        codec_1_21_11()
            .registries()
            .id_of(registry, name)
            .unwrap_or_else(|| panic!("{name} in 1.21.11"))
    }

    /// A 1.21.11 shulker box lands in 26.2's ids and layouts: its count-first
    /// contents become templates (an empty slot an absent one), a dyed nested
    /// item keeps its color, a damage-type tag becomes a holder set's tag arm,
    /// and an instrument named by resource key is dropped.
    #[test]
    fn translates_a_1_21_11_stack_into_26_2_layouts() {
        let wire_item = |name| id_1_21_11(ClientRegistry::Item, name);
        let wire_component = |name| id_1_21_11(ClientRegistry::DataComponentType, name);
        let wire = Wire::default()
            .var(1)
            .var(wire_item("shulker_box"))
            .var(4)
            .var(0)
            .var(wire_component("container"))
            .var(2)
            .var(0) // empty slot
            .var(2) // count-first: 2 leather helmets, dyed
            .var(wire_item("leather_helmet"))
            .var(1)
            .var(0)
            .var(wire_component("dyed_color"))
            .i32(0xFF0000)
            .var(wire_component("damage_resistant"))
            .str("minecraft:is_fire")
            .var(wire_component("instrument"))
            .bool(false)
            .str("minecraft:ponder_goat_horn")
            .var(wire_component("custom_model_data"))
            .var(0)
            .var(0)
            .var(1)
            .str("elite_staff_1")
            .var(0)
            .0;
        let mut out = Vec::new();
        let mut r = Reader::new(&wire);
        let remaps = RegistryRemaps::to_native(PROTOCOL_1_21_11).unwrap();
        codec_1_21_11()
            .translate_stack(&mut r, &mut out, codec(), remaps)
            .unwrap();
        assert_eq!(r.ensure_eof(), Ok(()));
        let native = Wire::default()
            .var(1)
            .var(item("shulker_box"))
            .var(3)
            .var(0)
            .var(component("container"))
            .var(2)
            .bool(false)
            .bool(true)
            .var(item("leather_helmet"))
            .var(2)
            .var(1)
            .var(0)
            .var(component("dyed_color"))
            .i32(0xFF0000)
            .var(component("damage_resistant"))
            .var(0)
            .str("minecraft:is_fire")
            .var(component("custom_model_data"))
            .var(0)
            .var(0)
            .var(1)
            .str("elite_staff_1")
            .var(0)
            .0;
        assert_eq!(out, native);
        codec().read_stack(&mut Reader::new(&out)).unwrap();
    }

    /// An item id of the client's own.
    fn own_item(name: &str) -> u32 {
        RegistryTable::native()
            .id_of(ClientRegistry::Item, name)
            .unwrap_or_else(|| panic!("{name} in the client's own table"))
    }

    /// A 26.3 bundle comes out in the client's own ids: its item and component
    /// ids remapped, with one 26.2 lacks at its end, a component 26.2 lacks
    /// (`waxed`) dropped and one it lays out differently (`pot_decorations`)
    /// converted.
    #[test]
    fn translates_a_26_3_stack_into_native_ids() {
        let wire = Wire::default()
            .var(1)
            .var(item_26_3("bundle"))
            .var(4)
            .var(1)
            .var(component_26_3("dyed_color"))
            .i32(0x112233)
            .var(component_26_3("bundle_contents"))
            .var(2)
            .var(item_26_3("diamond"))
            .var(3)
            .var(0)
            .var(0)
            .var(item_26_3("poplar_planks"))
            .var(1)
            .var(0)
            .var(0)
            .var(component_26_3("waxed"))
            .var(component_26_3("pot_decorations"))
            .bool(false)
            .bool(false)
            .bool(false)
            .bool(false)
            .var(component_26_3("max_stack_size"))
            .0;
        let mut out = Vec::new();
        let mut r = Reader::new(&wire);
        let remaps = RegistryRemaps::to_native(PROTOCOL_26_3).unwrap();
        codec_26_3()
            .translate_stack(&mut r, &mut out, ItemCodec::native(), remaps)
            .unwrap();
        assert_eq!(r.ensure_eof(), Ok(()));
        let brick = item("brick");
        let native = Wire::default()
            .var(1)
            .var(item("bundle"))
            .var(3)
            .var(1)
            .var(component("dyed_color"))
            .i32(0x112233)
            .var(component("bundle_contents"))
            .var(2)
            .template("diamond", 3)
            .var(own_item("poplar_planks"))
            .var(1)
            .var(0)
            .var(0)
            .var(component("pot_decorations"))
            .var(4)
            .var(brick)
            .var(brick)
            .var(brick)
            .var(brick)
            .var(component("max_stack_size"))
            .0;
        assert_eq!(out, native);
        ItemCodec::native()
            .read_stack(&mut Reader::new(&out))
            .unwrap();
    }

    /// What 26.2 lacks isn't there for it: a stack of poplar planks is empty,
    /// the planks are missing from a set and a bundle, and a sound takes its
    /// component with it.
    #[test]
    fn what_a_version_lacks_is_left_out() {
        let planks = own_item("poplar_planks");
        let stack = |patch: Wire| {
            let wire = Wire::default().var(1).var(1).bytes(&patch.0).0;
            let mut out = Vec::new();
            ItemCodec::native()
                .translate_stack(
                    &mut Reader::new(&wire),
                    &mut out,
                    codec(),
                    RegistryRemaps::from_native(PROTOCOL_26_2).unwrap(),
                )
                .unwrap();
            out
        };
        let kept = |patch: Wire| Wire::default().var(1).var(1).bytes(&patch.0).0;
        let mut out = Vec::new();
        ItemCodec::native()
            .translate_stack(
                &mut Reader::new(&Wire::default().var(5).var(planks).var(0).var(0).0),
                &mut out,
                codec(),
                RegistryRemaps::from_native(PROTOCOL_26_2).unwrap(),
            )
            .unwrap();
        assert_eq!(out, [0]);

        let set = |ids: &[u32]| {
            let value = Wire::default().var(ids.len() as u32 + 1);
            Wire::default().patch(
                "repairable",
                ids.iter().fold(value, |value, id| value.var(*id)),
            )
        };
        assert_eq!(stack(set(&[1, planks, 2])), kept(set(&[1, 2])));

        let bundle = |ids: &[u32]| {
            let value = Wire::default().var(ids.len() as u32);
            Wire::default().patch(
                "bundle_contents",
                ids.iter()
                    .fold(value, |value, id| value.var(*id).var(1).var(0).var(0)),
            )
        };
        assert_eq!(stack(bundle(&[1, planks])), kept(bundle(&[1])));

        let sit = RegistryTable::native()
            .id_of(ClientRegistry::SoundEvent, "entity.cushion.sit")
            .unwrap();
        assert_eq!(
            stack(Wire::default().patch("break_sound", Wire::default().var(sit + 1))),
            kept(Wire::default().var(0).var(0))
        );
    }

    /// A native patch adding just `name` with `value`.
    fn one_component(name: &str, value: Wire) -> Vec<u8> {
        Wire::default().patch(name, value).0
    }

    /// Translates a one-component 26.3 patch and returns the 26.2 patch.
    fn translate_component_26_3(name: &str, value: Wire) -> Vec<u8> {
        let wire = Wire::default()
            .var(1)
            .var(0)
            .var(component_26_3(name))
            .bytes(&value.0)
            .0;
        let mut r = Reader::new(&wire);
        let mut out = Vec::new();
        let remaps = RegistryRemaps::to_native(PROTOCOL_26_3).unwrap();
        codec_26_3()
            .translate_patch(&mut r, &mut out, codec(), remaps)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(r.ensure_eof(), Ok(()), "{name} left bytes");
        codec()
            .read_patch(&mut Reader::new(&out), 0)
            .unwrap_or_else(|e| panic!("{name} as 26.2: {e}"));
        out
    }

    /// Sound and entity type ids remap like item ids.
    #[test]
    fn remaps_sound_and_entity_type_ids_in_values() {
        let sound = |id: u32| Wire::default().var(id + 1);
        assert_eq!(
            translate_component_26_3(
                "break_sound",
                sound(id_26_3(ClientRegistry::SoundEvent, "entity.generic.eat"))
            ),
            one_component(
                "break_sound",
                sound(id(ClientRegistry::SoundEvent, "entity.generic.eat"))
            )
        );
        let egg = |id: u32| Wire::default().var(id).empty_compound();
        assert_eq!(
            translate_component_26_3(
                "entity_data",
                egg(id_26_3(ClientRegistry::EntityType, "zombie"))
            ),
            one_component("entity_data", egg(id(ClientRegistry::EntityType, "zombie")))
        );
    }

    /// 26.3's changed layouts arrive in 26.2's: `teleport_randomly` without
    /// its particle flag, an inline trim material as an asset group, an
    /// inline instrument without its durability damage, and pot sides as
    /// four item ids.
    #[test]
    fn converts_26_3_changed_components_to_26_2_layouts() {
        let teleport = |codec_id: u32| {
            Wire::default()
                .f32(1.6)
                .var(1)
                .var(1)
                .bool(true)
                .var(1)
                .var(codec_id)
                .f32(16.0)
        };
        let teleport_26_3 = id_26_3(ClientRegistry::ConsumeEffectType, "teleport_randomly");
        let teleport_26_2 = id(ClientRegistry::ConsumeEffectType, "teleport_randomly");
        assert_eq!(
            translate_component_26_3("consumable", teleport(teleport_26_3).bool(true)),
            one_component("consumable", teleport(teleport_26_2))
        );

        let trim = |palette| Wire::default().var(0).str(palette).text().var(1);
        let gold_26_2 = Wire::default()
            .var(0)
            .str("gold")
            .var(1)
            .str("minecraft:gold")
            .str("gold_darker")
            .text()
            .var(1);
        assert_eq!(
            translate_component_26_3("trim", trim("minecraft:trim/gold")),
            one_component("trim", gold_26_2)
        );
        let quartz_26_2 = Wire::default().var(0).str("quartz").var(0).text().var(1);
        assert_eq!(
            translate_component_26_3("trim", trim("minecraft:trim/quartz")),
            one_component("trim", quartz_26_2)
        );

        let instrument = |damage: Option<u32>| {
            let w = Wire::default().var(0).var(1).f32(7.0).f32(256.0);
            match damage {
                Some(damage) => w.var(damage),
                None => w,
            }
            .text()
        };
        assert_eq!(
            translate_component_26_3("instrument", instrument(Some(1))),
            one_component("instrument", instrument(None))
        );

        let pot = Wire::default()
            .bool(true)
            .var(item_26_3("diamond"))
            .var(1)
            .var(0)
            .var(0)
            .bool(false)
            .bool(false)
            .bool(false);
        let brick = item("brick");
        assert_eq!(
            translate_component_26_3("pot_decorations", pot),
            one_component(
                "pot_decorations",
                Wire::default()
                    .var(4)
                    .var(item("diamond"))
                    .var(brick)
                    .var(brick)
                    .var(brick)
            )
        );
    }
}
