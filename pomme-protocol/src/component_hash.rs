//! What a container click tells the server of a stack's components: a CRC32C
//! each (`HashedPatchMap`), taken of the form the component is *saved* in,
//! which its `Codec` writes through `HashOps`. Its bytes on the wire hold the
//! same value another way: a saved component names its registry entries, says
//! nothing of a field at its default, and keeps the width of its numbers.
//!
//! A hash the server doesn't come to itself makes it send the slot again, so
//! `tests` holds every component to hashes vanilla came to.

use crate::codec::{DecodeResult, MAX_STRING_LENGTH, Reader};
use crate::item::ItemCodec;
use crate::registries::ClientRegistry;

/// Nesting limit across NBT, text and items.
const MAX_DEPTH: u32 = 512;

/// A saved value, in the types `HashOps` tells apart.
#[derive(Clone, Debug, PartialEq)]
pub enum Form {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Bool(bool),
    Str(String),
    Bytes(Vec<i8>),
    Ints(Vec<i32>),
    Longs(Vec<i64>),
    List(Vec<Form>),
    Map(Vec<(String, Form)>),
}

use Form::*;

/// CRC32C, bit-reflected.
struct Crc(u32);

impl Crc {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut crc = i as u32;
            let mut bit = 0;
            while bit < 8 {
                crc = (crc >> 1) ^ (0x82F6_3B78 * (crc & 1));
                bit += 1;
            }
            table[i] = crc;
            i += 1;
        }
        table
    };

    /// Starts with `HashOps`' tag for the type.
    fn tag(tag: u8) -> Self {
        Self(!0).write(&[tag])
    }

    fn write(mut self, bytes: &[u8]) -> Self {
        for byte in bytes {
            self.0 = (self.0 >> 8) ^ Self::TABLE[usize::from(self.0 as u8 ^ byte)];
        }
        self
    }

    fn end(self) -> u32 {
        !self.0
    }
}

impl Form {
    /// `HashOps`: a list and a map hash the hashes of what they hold, a map
    /// in the order of its keys' hashes.
    pub fn hash(&self) -> u32 {
        match self {
            Byte(v) => Crc::tag(6).write(&v.to_le_bytes()).end(),
            Short(v) => Crc::tag(7).write(&v.to_le_bytes()).end(),
            Int(v) => Crc::tag(8).write(&v.to_le_bytes()).end(),
            Long(v) => Crc::tag(9).write(&v.to_le_bytes()).end(),
            Float(v) => Crc::tag(10).write(&v.to_le_bytes()).end(),
            Double(v) => Crc::tag(11).write(&v.to_le_bytes()).end(),
            Str(v) => Self::hash_str(v),
            Bool(v) => Crc::tag(13).write(&[u8::from(*v)]).end(),
            Bytes(v) => v
                .iter()
                .fold(Crc::tag(14), |crc, b| crc.write(&b.to_le_bytes()))
                .write(&[15])
                .end(),
            Ints(v) => v
                .iter()
                .fold(Crc::tag(16), |crc, i| crc.write(&i.to_le_bytes()))
                .write(&[17])
                .end(),
            Longs(v) => v
                .iter()
                .fold(Crc::tag(18), |crc, l| crc.write(&l.to_le_bytes()))
                .write(&[19])
                .end(),
            List(v) => v
                .iter()
                .fold(Crc::tag(4), |crc, e| crc.write(&e.hash().to_le_bytes()))
                .write(&[5])
                .end(),
            Map(v) => {
                let mut entries: Vec<_> = v
                    .iter()
                    .map(|(key, value)| (Self::hash_str(key), value.hash()))
                    .collect();
                entries.sort_unstable();
                entries
                    .iter()
                    .fold(Crc::tag(2), |crc, (key, value)| {
                        crc.write(&key.to_le_bytes()).write(&value.to_le_bytes())
                    })
                    .write(&[3])
                    .end()
            }
        }
    }

    fn hash_str(text: &str) -> u32 {
        let len = text.encode_utf16().count() as u32;
        text.encode_utf16()
            .fold(Crc::tag(12).write(&len.to_le_bytes()), |crc, unit| {
                crc.write(&unit.to_le_bytes())
            })
            .end()
    }

    fn str(&self) -> Option<&str> {
        match self {
            Str(text) => Some(text),
            _ => None,
        }
    }

    /// A number as a codec for another width reads it.
    fn number(&self) -> Option<i64> {
        Some(match self {
            Byte(v) => i64::from(*v),
            Short(v) => i64::from(*v),
            Int(v) => i64::from(*v),
            Long(v) => *v,
            Float(v) => *v as i64,
            Double(v) => *v as i64,
            _ => return None,
        })
    }
}

/// The names of the registry entries [`ItemCodec::registries`] has none of:
/// those the server sends, and `block`, `mob_effect`, `potion`,
/// `villager_type` and `data_component_predicate_type`.
pub trait Names {
    /// As `minecraft:sharpness`.
    fn name(&self, registry: &str, id: u32) -> Option<String>;
}

/// Whether two values of component `id`, laid out as `protocol` does, say the
/// same though their bytes differ: a map's entries come in any order.
pub fn same_value(protocol: i32, id: u32, a: &[u8], b: &[u8]) -> bool {
    /// Tells entries apart by their numbers, which is all it takes here.
    struct Numbers;
    impl Names for Numbers {
        fn name(&self, registry: &str, id: u32) -> Option<String> {
            Some(format!("{registry}/{id}"))
        }
    }
    // Another order is as long.
    a.len() == b.len()
        && ItemCodec::for_protocol(protocol).is_some_and(|codec| {
            let forms = Forms::new(codec, protocol, &Numbers);
            forms
                .hash(id, a)
                .is_some_and(|hash| forms.hash(id, b) == Some(hash))
        })
}

/// A map's entries, in no order that matters.
#[derive(Default)]
struct Fields(Vec<(String, Form)>);

impl Fields {
    fn put(&mut self, key: &str, value: Form) {
        self.0.push((key.to_owned(), value));
    }

    /// `optionalFieldOf(key, default)`, which leaves the default unsaid.
    fn put_unless(&mut self, key: &str, value: Form, default: Form) {
        if value != default {
            self.put(key, value);
        }
    }

    /// `optionalFieldOf(key)`.
    fn put_some(&mut self, key: &str, value: Option<Form>) {
        if let Some(value) = value {
            self.put(key, value);
        }
    }

    /// `optionalFieldOf(key, List.of())`.
    fn put_list(&mut self, key: &str, value: Vec<Form>) {
        if !value.is_empty() {
            self.put(key, List(value));
        }
    }

    fn end(self) -> Form {
        Map(self.0)
    }
}

const DYE_COLORS: &[&str] = &[
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

/// `Rarity`.
const RARITIES: &[&str] = &["common", "uncommon", "rare", "epic"];

/// `AttributeModifier.Operation`.
const OPERATIONS: &[&str] = &["add_value", "add_multiplied_base", "add_multiplied_total"];

/// `EquipmentSlotGroup`.
const SLOT_GROUPS: &[&str] = &[
    "any", "mainhand", "offhand", "hand", "feet", "legs", "chest", "head", "armor", "body",
    "saddle",
];

/// `EquipmentSlot` by its id, which isn't its ordinal.
const EQUIPMENT_SLOTS: &[&str] = &[
    "mainhand", "feet", "legs", "chest", "head", "offhand", "body", "saddle",
];

/// `ItemUseAnimation`.
const USE_ANIMATIONS: &[&str] = &[
    "none",
    "eat",
    "drink",
    "block",
    "bow",
    "trident",
    "crossbow",
    "spyglass",
    "toot_horn",
    "brush",
    "bundle",
    "spear",
];

/// `SwingAnimationType`.
const SWINGS: &[&str] = &["none", "whack", "stab"];

/// `FireworkExplosion.Shape`.
const FIREWORK_SHAPES: &[&str] = &["small_ball", "large_ball", "star", "creeper", "burst"];

/// `TropicalFish.Pattern` by its packed id: the body, and the pattern on it
/// in the next byte.
const FISH_PATTERNS: &[(u32, &str)] = &[
    (0x000, "kob"),
    (0x100, "sunstreak"),
    (0x200, "snooper"),
    (0x300, "dasher"),
    (0x400, "brinely"),
    (0x500, "spotty"),
    (0x001, "flopper"),
    (0x101, "stripey"),
    (0x201, "glitter"),
    (0x301, "blockfish"),
    (0x401, "betty"),
    (0x501, "clayfish"),
];

/// `Rabbit.Variant`, the last of which has an id of its own.
const RABBITS: &[(u32, &str)] = &[
    (0, "brown"),
    (1, "white"),
    (2, "black"),
    (3, "white_splotched"),
    (4, "gold"),
    (5, "salt"),
    (99, "evil"),
];

/// One version's components in their saved form.
#[derive(Clone, Copy)]
pub struct Forms<'a> {
    codec: &'static ItemCodec,
    names: &'a dyn Names,
    counts: bool,
}

impl<'a> Forms<'a> {
    /// `codec` is the grammar the components' bytes are in, `protocol` the
    /// version whose server gets the hashes.
    pub fn new(codec: &'static ItemCodec, protocol: i32, names: &'a dyn Names) -> Self {
        Self {
            codec,
            names,
            // A stack in a component is an `ItemStackTemplate` from 26.1 on,
            // which leaves out a count of one.
            counts: protocol < 775,
        }
    }

    /// What a click tells of component `id` holding `value`, or `None` if
    /// vanilla has no saved form of it.
    pub fn hash(&self, id: u32, value: &[u8]) -> Option<u32> {
        self.form(id, value).map(|form| form.hash())
    }

    pub fn form(&self, id: u32, value: &[u8]) -> Option<Form> {
        self.component(id, value, 0)
    }

    fn component(&self, id: u32, value: &[u8], depth: u32) -> Option<Form> {
        let name = self
            .codec
            .registries()
            .name_of(ClientRegistry::DataComponentType, id)?;
        let mut r = Reader::new(value);
        let form = self.read(name, &mut r, depth).ok()??;
        r.ensure_eof().ok()?;
        Some(form)
    }

    fn protocol(&self) -> i32 {
        self.codec.registries().version().protocol
    }

    /// Up to 1.21.11: a tag's id alone where a holder set is now, a key
    /// where a holder is, and a stack's count before its item.
    fn legacy(&self) -> bool {
        self.protocol() < 775
    }

    fn named(&self, r: &Reader, registry: &str, id: u32) -> DecodeResult<Form> {
        let known = match registry {
            "attribute" => Some(ClientRegistry::Attribute),
            "block_entity_type" => Some(ClientRegistry::BlockEntityType),
            "data_component_type" => Some(ClientRegistry::DataComponentType),
            "entity_type" => Some(ClientRegistry::EntityType),
            "item" => Some(ClientRegistry::Item),
            "sound_event" => Some(ClientRegistry::SoundEvent),
            _ => None,
        };
        match known {
            Some(registry) => self
                .codec
                .registries()
                .name_of(registry, id)
                .map(identifier),
            None => self.names.name(registry, id).map(Str),
        }
        .ok_or_else(|| r.error("an entry with no name"))
    }

    /// `ByteBufCodecs.holderRegistry`: a registry id.
    fn entry(&self, r: &mut Reader, registry: &str) -> DecodeResult<Form> {
        let id = r.varint()?;
        self.named(r, registry, id)
    }

    /// `ByteBufCodecs.holder`: an id plus one, or zero and the value itself.
    fn holder(
        &self,
        r: &mut Reader,
        registry: &str,
        inline: impl FnOnce(&mut Reader) -> DecodeResult<Form>,
    ) -> DecodeResult<Form> {
        match r.varint()? {
            0 => inline(r),
            id => self.named(r, registry, id - 1),
        }
    }

    /// 1.21.11's `EitherHolder`: whether `holder` follows, or else a key.
    fn either_holder(
        &self,
        r: &mut Reader,
        holder: impl FnOnce(&mut Reader) -> DecodeResult<Form>,
    ) -> DecodeResult<Form> {
        if !self.legacy() || r.bool()? {
            holder(r)
        } else {
            Ok(identifier(r.identifier()?))
        }
    }

    /// `HolderSetCodec`: a tag as `#minecraft:logs`, one entry alone by its
    /// name, and any other number as a list.
    fn holder_set(&self, r: &mut Reader, registry: &str) -> DecodeResult<Form> {
        Ok(match r.varint()? {
            0 => tag(r)?,
            n => {
                let n = r.len_of(n as usize - 1)?;
                let mut entries = (0..n)
                    .map(|_| self.entry(r, registry))
                    .collect::<DecodeResult<Vec<_>>>()?;
                if n == 1 {
                    entries.remove(0)
                } else {
                    List(entries)
                }
            }
        })
    }

    /// Where 1.21.11 has a tag's id, and later versions a holder set.
    fn tag_or_set(&self, r: &mut Reader, registry: &str) -> DecodeResult<Form> {
        if self.legacy() {
            tag(r)
        } else {
            self.holder_set(r, registry)
        }
    }

    fn sound(&self, r: &mut Reader) -> DecodeResult<Form> {
        self.holder(r, "sound_event", |r| {
            let mut fields = Fields::default();
            fields.put("sound_id", identifier(r.identifier()?));
            fields.put_some("range", r.optional(|r| Ok(Float(r.f32()?)))?);
            Ok(fields.end())
        })
    }

    /// `MobEffectInstance.CODEC`.
    fn effect(&self, r: &mut Reader) -> DecodeResult<Form> {
        let mut fields = Fields::default();
        fields.put("id", self.entry(r, "mob_effect")?);
        effect_details(r, &mut fields, 0)?;
        Ok(fields.end())
    }

    /// `ConsumeEffect.CODEC`.
    fn consume_effect(&self, r: &mut Reader) -> DecodeResult<Form> {
        let id = r.varint()?;
        let kind = self
            .codec
            .registries()
            .name_of(ClientRegistry::ConsumeEffectType, id)
            .ok_or_else(|| r.error("unknown consume effect"))?;
        let mut fields = Fields::default();
        fields.put("type", identifier(kind));
        match kind {
            "apply_effects" => {
                fields.put("effects", List(r.list(usize::MAX, |r| self.effect(r))?));
                fields.put_unless("probability", Float(r.f32()?), Float(1.0));
            }
            "remove_effects" => fields.put("effects", self.holder_set(r, "mob_effect")?),
            "clear_all_effects" => {}
            "teleport_randomly" => {
                fields.put_unless("diameter", Float(r.f32()?), Float(16.0));
                if self.protocol() >= 777 {
                    fields.put_unless("directional_particles", Bool(r.bool()?), Bool(true));
                }
            }
            "play_sound" => fields.put("sound", self.sound(r)?),
            _ => return Err(r.error("unknown consume effect")),
        }
        Ok(fields.end())
    }

    /// A stack in a component: its `id`, a `count` that isn't one, and its
    /// `components`, if any.
    fn stack(&self, r: &mut Reader, depth: u32) -> DecodeResult<Form> {
        let (item, count) = if self.legacy() {
            let count = r.var_i32()?;
            (self.entry(r, "item")?, count)
        } else {
            (self.entry(r, "item")?, r.var_i32()?)
        };
        self.stack_of(r, item, count, depth)
    }

    fn stack_of(&self, r: &mut Reader, item: Form, count: i32, depth: u32) -> DecodeResult<Form> {
        let mut fields = Fields::default();
        fields.put("id", item);
        if self.counts || count != 1 {
            fields.put("count", Int(count));
        }
        fields.put_unless("components", self.patch(r, depth + 1)?, Map(Vec::new()));
        Ok(fields.end())
    }

    /// A stack that may be missing: from 26.1 on one a flag stands before, up
    /// to 1.21.11 one with a count of zero.
    fn optional_stack(&self, r: &mut Reader, depth: u32) -> DecodeResult<Option<Form>> {
        if !self.legacy() {
            return r.optional(|r| self.stack(r, depth));
        }
        let count = r.var_i32()?;
        if count <= 0 {
            return Ok(None);
        }
        let item = self.entry(r, "item")?;
        self.stack_of(r, item, count, depth).map(Some)
    }

    /// `DataComponentPatch.CODEC`: a removed component is `!minecraft:lore`.
    fn patch(&self, r: &mut Reader, depth: u32) -> DecodeResult<Form> {
        if depth > MAX_DEPTH {
            return Err(r.error("item nested too deeply"));
        }
        let (added, removed) = (r.len(usize::MAX)?, r.len(usize::MAX)?);
        let mut fields = Fields::default();
        for _ in 0..added {
            self.typed_component(r, &mut fields, depth)?;
        }
        for _ in 0..removed {
            let Str(name) = self.entry(r, "data_component_type")? else {
                continue;
            };
            fields.put(&format!("!{name}"), Map(Vec::new()));
        }
        Ok(fields.end())
    }

    /// A component's id and value, as an entry of `fields`.
    fn typed_component(&self, r: &mut Reader, fields: &mut Fields, depth: u32) -> DecodeResult<()> {
        let id = r.varint()?;
        let value = self.codec.read_component(r, id)?;
        if let (Str(name), Some(form)) = (
            self.named(r, "data_component_type", id)?,
            self.component(id, value, depth),
        ) {
            fields.put(&name, form);
        }
        Ok(())
    }

    /// `BlockPredicate.CODEC`.
    fn block_predicate(&self, r: &mut Reader, depth: u32) -> DecodeResult<Form> {
        let mut fields = Fields::default();
        fields.put_some("blocks", r.optional(|r| self.holder_set(r, "block"))?);
        let state = r.optional(|r| {
            let mut state = Fields::default();
            for _ in 0..r.len(usize::MAX)? {
                let property = r.utf(MAX_STRING_LENGTH)?;
                let value = if r.bool()? {
                    string(r)?
                } else {
                    let mut range = Fields::default();
                    range.put_some("min", r.optional(string)?);
                    range.put_some("max", r.optional(string)?);
                    range.end()
                };
                state.put(property, value);
            }
            Ok(state.end())
        })?;
        fields.put_some("state", state);
        // `NbtPredicate` is saved as the text of its tag.
        fields.put_some("nbt", r.optional(|r| Ok(Str(snbt(&nbt(r)?))))?);
        let mut exact = Fields::default();
        for _ in 0..r.len(usize::MAX)? {
            self.typed_component(r, &mut exact, depth)?;
        }
        fields.put_unless("components", exact.end(), Map(Vec::new()));
        let mut predicates = Fields::default();
        for _ in 0..r.len(64)? {
            let registry = if r.bool()? {
                "data_component_predicate_type"
            } else {
                "data_component_type"
            };
            if let Str(name) = self.entry(r, registry)? {
                predicates.put(&name, nbt(r)?);
            }
        }
        fields.put_unless("predicates", predicates.end(), Map(Vec::new()));
        Ok(fields.end())
    }

    /// `TrimMaterial.CODEC`.
    fn trim_material(&self, r: &mut Reader) -> DecodeResult<Form> {
        self.holder(r, "trim_material", |r| {
            let mut fields = Fields::default();
            if self.protocol() >= 777 {
                fields.put("palette_id", identifier(r.identifier()?));
            } else {
                fields.put("asset_name", string(r)?);
                let mut overrides = Fields::default();
                for _ in 0..r.len(usize::MAX)? {
                    let asset = namespaced(r.identifier()?);
                    overrides.put(&asset, string(r)?);
                }
                fields.put_unless("override_armor_assets", overrides.end(), Map(Vec::new()));
            }
            fields.put("description", component(r)?);
            Ok(fields.end())
        })
    }

    /// `TypedEntityData.codec`: the tag, with what it is of as its `id`.
    fn typed_data(&self, r: &mut Reader, registry: &str) -> DecodeResult<Form> {
        let id = self.entry(r, registry)?;
        let Map(mut fields) = nbt(r)? else {
            return Err(r.error("expected an NBT compound"));
        };
        fields.retain(|(key, _)| key != "id");
        fields.push(("id".to_owned(), id));
        Ok(Map(fields))
    }

    /// `DamageReduction`s and what else a shield does.
    fn blocks_attacks(&self, r: &mut Reader) -> DecodeResult<Form> {
        let reduction = |r: &mut Reader| {
            let mut fields = Fields::default();
            fields.put_unless("horizontal_blocking_angle", Float(r.f32()?), Float(90.0));
            fields.put_some("type", r.optional(|r| self.holder_set(r, "damage_type"))?);
            fields.put("base", Float(r.f32()?));
            fields.put("factor", Float(r.f32()?));
            Ok(fields.end())
        };
        let mut fields = Fields::default();
        fields.put_unless("block_delay_seconds", Float(r.f32()?), Float(0.0));
        fields.put_unless("disable_cooldown_scale", Float(r.f32()?), Float(1.0));
        let all = Map(vec![
            ("base".to_owned(), Float(0.0)),
            ("factor".to_owned(), Float(1.0)),
        ]);
        fields.put_unless(
            "damage_reductions",
            List(r.list(usize::MAX, reduction)?),
            List(vec![all]),
        );
        let (threshold, base, factor) = (r.f32()?, r.f32()?, r.f32()?);
        if (threshold, base, factor) != (1.0, 0.0, 1.0) {
            let mut damage = Fields::default();
            damage.put("threshold", Float(threshold));
            damage.put("base", Float(base));
            damage.put("factor", Float(factor));
            fields.put("item_damage", damage.end());
        }
        fields.put_some(
            "bypassed_by",
            r.optional(|r| self.tag_or_set(r, "damage_type"))?,
        );
        fields.put_some("block_sound", r.optional(|r| self.sound(r))?);
        fields.put_some("disabled_sound", r.optional(|r| self.sound(r))?);
        Ok(fields.end())
    }

    fn kinetic_weapon(&self, r: &mut Reader) -> DecodeResult<Form> {
        let condition = |r: &mut Reader| {
            let mut fields = Fields::default();
            fields.put("max_duration_ticks", int(r)?);
            fields.put_unless("min_speed", Float(r.f32()?), Float(0.0));
            fields.put_unless("min_relative_speed", Float(r.f32()?), Float(0.0));
            Ok(fields.end())
        };
        let mut fields = Fields::default();
        fields.put_unless("contact_cooldown_ticks", int(r)?, Int(10));
        fields.put_unless("delay_ticks", int(r)?, Int(0));
        fields.put_some("dismount_conditions", r.optional(condition)?);
        fields.put_some("knockback_conditions", r.optional(condition)?);
        fields.put_some("damage_conditions", r.optional(condition)?);
        fields.put_unless("forward_movement", Float(r.f32()?), Float(0.0));
        fields.put_unless("damage_multiplier", Float(r.f32()?), Float(1.0));
        fields.put_some("sound", r.optional(|r| self.sound(r))?);
        fields.put_some("hit_sound", r.optional(|r| self.sound(r))?);
        Ok(fields.end())
    }

    fn equippable(&self, r: &mut Reader) -> DecodeResult<Form> {
        let known = |r: &mut Reader| Ok(identifier(r.identifier()?));
        let mut fields = Fields::default();
        fields.put("slot", one_of(r, EQUIPMENT_SLOTS)?);
        fields.put_unless(
            "equip_sound",
            self.sound(r)?,
            identifier("item.armor.equip_generic"),
        );
        fields.put_some("asset_id", r.optional(known)?);
        fields.put_some("camera_overlay", r.optional(known)?);
        fields.put_some(
            "allowed_entities",
            r.optional(|r| self.holder_set(r, "entity_type"))?,
        );
        fields.put_unless("dispensable", Bool(r.bool()?), Bool(true));
        fields.put_unless("swappable", Bool(r.bool()?), Bool(true));
        fields.put_unless("damage_on_hurt", Bool(r.bool()?), Bool(true));
        fields.put_unless("equip_on_interact", Bool(r.bool()?), Bool(false));
        fields.put_unless("can_be_sheared", Bool(r.bool()?), Bool(false));
        fields.put_unless(
            "shearing_sound",
            self.sound(r)?,
            identifier("item.shears.snip"),
        );
        Ok(fields.end())
    }

    /// `ItemAttributeModifiers.Entry.CODEC`.
    fn attribute_modifier(&self, r: &mut Reader) -> DecodeResult<Form> {
        let mut fields = Fields::default();
        fields.put("type", self.entry(r, "attribute")?);
        fields.put("id", identifier(r.identifier()?));
        fields.put("amount", Double(r.f64()?));
        fields.put("operation", one_of(r, OPERATIONS)?);
        fields.put_unless("slot", one_of(r, SLOT_GROUPS)?, Str("any".to_owned()));
        let mut display = Fields::default();
        match r.varint()? {
            1 => display.put("type", Str("hidden".to_owned())),
            2 => {
                display.put("type", Str("override".to_owned()));
                display.put("value", component(r)?);
            }
            _ => {}
        }
        fields.put_unless("display", display.end(), Map(Vec::new()));
        Ok(fields.end())
    }

    /// Component `name` of the version's grammar, `None` if it is never saved.
    fn read(&self, name: &str, r: &mut Reader, depth: u32) -> DecodeResult<Option<Form>> {
        let mut fields = Fields::default();
        Ok(Some(match name {
            "creative_slot_lock" | "additional_trade_cost" | "map_post_processing" => {
                return Ok(None);
            }
            "custom_data" | "map_decorations" | "debug_stick_state" | "bucket_entity_data"
            | "recipes" | "lock" => nbt(r)?,
            "container_loot" => {
                let Map(loot) = nbt(r)? else {
                    return Err(r.error("expected an NBT compound"));
                };
                for (key, value) in loot {
                    match (key.as_str(), value.number()) {
                        ("seed", Some(seed)) => fields.put_unless("seed", Long(seed), Long(0)),
                        ("loot_table", _) => fields.put("loot_table", value),
                        _ => {}
                    }
                }
                fields.end()
            }
            "max_stack_size"
            | "max_damage"
            | "damage"
            | "repair_cost"
            | "map_id"
            | "ominous_bottle_amplifier" => int(r)?,
            "dyed_color" | "map_color" => Int(r.i32()?),
            "enchantable" => {
                fields.put("value", int(r)?);
                fields.end()
            }
            "villager_food" => {
                fields.put("nutrition", int(r)?);
                fields.end()
            }
            "unbreakable" | "glider" | "waxed" => fields.end(),
            "intangible_projectile" => {
                r.nbt()?;
                fields.end()
            }
            "use_effects" => {
                fields.put_unless("can_sprint", Bool(r.bool()?), Bool(false));
                fields.put_unless("interact_vibrations", Bool(r.bool()?), Bool(true));
                fields.put_unless("speed_multiplier", Float(r.f32()?), Float(0.2));
                fields.end()
            }
            "custom_name" | "item_name" => component(r)?,
            "lore" => List(r.list(256, component)?),
            "minimum_attack_charge" | "potion_duration_scale" => Float(r.f32()?),
            "damage_type" => self.either_holder(r, |r| self.entry(r, "damage_type"))?,
            "item_model" | "tooltip_style" | "note_block_sound" => identifier(r.identifier()?),
            "rarity" => one_of(r, RARITIES)?,
            "enchantments" | "stored_enchantments" => {
                for _ in 0..r.len(usize::MAX)? {
                    if let Str(name) = self.entry(r, "enchantment")? {
                        fields.put(&name, int(r)?);
                    }
                }
                fields.end()
            }
            // `ExtraCodecs.compactListCodec`: one alone without its list.
            "can_place_on" | "can_break" => {
                let mut predicates = r.list(usize::MAX, |r| self.block_predicate(r, depth))?;
                if predicates.len() == 1 {
                    predicates.remove(0)
                } else {
                    List(predicates)
                }
            }
            "attribute_modifiers" => List(r.list(usize::MAX, |r| self.attribute_modifier(r))?),
            "custom_model_data" => {
                fields.put_list("floats", r.list(usize::MAX, |r| Ok(Float(r.f32()?)))?);
                fields.put_list("flags", r.list(usize::MAX, |r| Ok(Bool(r.bool()?)))?);
                fields.put_list("strings", r.list(usize::MAX, string)?);
                fields.put_list("colors", r.list(usize::MAX, |r| Ok(Int(r.i32()?)))?);
                fields.end()
            }
            "tooltip_display" => {
                fields.put_unless("hide_tooltip", Bool(r.bool()?), Bool(false));
                fields.put_list(
                    "hidden_components",
                    r.list(usize::MAX, |r| self.entry(r, "data_component_type"))?,
                );
                fields.end()
            }
            "enchantment_glint_override" => Bool(r.bool()?),
            "food" => {
                fields.put("nutrition", int(r)?);
                fields.put("saturation", Float(r.f32()?));
                fields.put_unless("can_always_eat", Bool(r.bool()?), Bool(false));
                fields.end()
            }
            "consumable" => {
                fields.put_unless("consume_seconds", Float(r.f32()?), Float(1.6));
                fields.put_unless(
                    "animation",
                    one_of(r, USE_ANIMATIONS)?,
                    Str("eat".to_owned()),
                );
                fields.put_unless("sound", self.sound(r)?, identifier("entity.generic.eat"));
                fields.put_unless("has_consume_particles", Bool(r.bool()?), Bool(true));
                fields.put_list(
                    "on_consume_effects",
                    r.list(usize::MAX, |r| self.consume_effect(r))?,
                );
                fields.end()
            }
            "death_protection" => {
                fields.put_list(
                    "death_effects",
                    r.list(usize::MAX, |r| self.consume_effect(r))?,
                );
                fields.end()
            }
            "use_remainder" | "sulfur_cube_content" => self.stack(r, depth)?,
            "charged_projectiles" | "bundle_contents" => {
                List(r.list(usize::MAX, |r| self.stack(r, depth))?)
            }
            "container" => {
                let mut slots = Vec::new();
                for slot in 0..r.len(256)? {
                    if let Some(stack) = self.optional_stack(r, depth)? {
                        let mut entry = Fields::default();
                        entry.put("slot", Int(slot as i32));
                        entry.put("item", stack);
                        slots.push(entry.end());
                    }
                }
                List(slots)
            }
            // Its items by name, or from 26.3 on a stack to each side.
            "pot_decorations" => {
                if self.protocol() < 777 {
                    List(r.list(4, |r| self.entry(r, "item"))?)
                } else {
                    for side in ["back", "left", "right", "front"] {
                        fields.put_some(side, r.optional(|r| self.stack(r, depth))?);
                    }
                    fields.end()
                }
            }
            "use_cooldown" => {
                fields.put("seconds", Float(r.f32()?));
                fields.put_some(
                    "cooldown_group",
                    r.optional(|r| Ok(identifier(r.identifier()?)))?,
                );
                fields.end()
            }
            "damage_resistant" => {
                fields.put("types", self.tag_or_set(r, "damage_type")?);
                fields.end()
            }
            "repairable" => {
                fields.put("items", self.holder_set(r, "item")?);
                fields.end()
            }
            "provides_banner_patterns" => self.tag_or_set(r, "banner_pattern")?,
            "tool" => {
                let rules = r.list(usize::MAX, |r| {
                    let mut rule = Fields::default();
                    rule.put("blocks", self.holder_set(r, "block")?);
                    rule.put_some("speed", r.optional(|r| Ok(Float(r.f32()?)))?);
                    rule.put_some("correct_for_drops", r.optional(|r| Ok(Bool(r.bool()?)))?);
                    Ok(rule.end())
                })?;
                fields.put("rules", List(rules));
                fields.put_unless("default_mining_speed", Float(r.f32()?), Float(1.0));
                fields.put_unless("damage_per_block", int(r)?, Int(1));
                fields.put_unless(
                    "can_destroy_blocks_in_creative",
                    Bool(r.bool()?),
                    Bool(true),
                );
                fields.end()
            }
            "weapon" => {
                fields.put_unless("item_damage_per_attack", int(r)?, Int(1));
                fields.put_unless("disable_blocking_for_seconds", Float(r.f32()?), Float(0.0));
                fields.end()
            }
            "attack_range" => {
                for (key, default) in [
                    ("min_reach", 0.0),
                    ("max_reach", 3.0),
                    ("min_creative_reach", 0.0),
                    ("max_creative_reach", 5.0),
                    ("hitbox_margin", 0.3),
                    ("mob_factor", 1.0),
                ] {
                    fields.put_unless(key, Float(r.f32()?), Float(default));
                }
                fields.end()
            }
            "equippable" => self.equippable(r)?,
            "blocks_attacks" => self.blocks_attacks(r)?,
            "piercing_weapon" => {
                fields.put_unless("deals_knockback", Bool(r.bool()?), Bool(true));
                fields.put_unless("dismounts", Bool(r.bool()?), Bool(false));
                fields.put_some("sound", r.optional(|r| self.sound(r))?);
                fields.put_some("hit_sound", r.optional(|r| self.sound(r))?);
                fields.end()
            }
            "kinetic_weapon" => self.kinetic_weapon(r)?,
            "swing_animation" | "attack_animation" | "interact_animation" => {
                fields.put_unless("type", one_of(r, SWINGS)?, Str("whack".to_owned()));
                fields.put_unless("duration", int(r)?, Int(6));
                fields.end()
            }
            "potion_contents" => {
                fields.put_some("potion", r.optional(|r| self.entry(r, "potion"))?);
                fields.put_some("custom_color", r.optional(|r| Ok(Int(r.i32()?)))?);
                fields.put_list("custom_effects", r.list(usize::MAX, |r| self.effect(r))?);
                fields.put_some("custom_name", r.optional(string)?);
                fields.end()
            }
            "suspicious_stew_effects" => List(r.list(usize::MAX, |r| {
                let mut effect = Fields::default();
                effect.put("id", self.entry(r, "mob_effect")?);
                effect.put_unless("duration", int(r)?, Int(160));
                Ok(effect.end())
            })?),
            "writable_book_content" => {
                fields.put_list("pages", r.list(100, |r| filterable(r, string))?);
                fields.end()
            }
            "written_book_content" => {
                fields.put("title", filterable(r, string)?);
                fields.put("author", string(r)?);
                fields.put_unless("generation", int(r)?, Int(0));
                fields.put_list("pages", r.list(usize::MAX, |r| filterable(r, component))?);
                fields.put_unless("resolved", Bool(r.bool()?), Bool(false));
                fields.end()
            }
            "trim" => {
                fields.put("material", self.trim_material(r)?);
                let pattern = self.holder(r, "trim_pattern", |r| {
                    let mut pattern = Fields::default();
                    pattern.put("asset_id", identifier(r.identifier()?));
                    pattern.put("description", component(r)?);
                    pattern.put("decal", Bool(r.bool()?));
                    Ok(pattern.end())
                })?;
                fields.put("pattern", pattern);
                fields.end()
            }
            "provides_trim_material" => self.either_holder(r, |r| self.trim_material(r))?,
            "entity_data" => self.typed_data(r, "entity_type")?,
            "block_entity_data" => self.typed_data(r, "block_entity_type")?,
            "instrument" => self.either_holder(r, |r| {
                self.holder(r, "instrument", |r| {
                    fields.put("sound_event", self.sound(r)?);
                    fields.put("use_duration", Float(r.f32()?));
                    fields.put("range", Float(r.f32()?));
                    if self.protocol() >= 777 {
                        fields.put_unless("durability_damage", int(r)?, Int(0));
                    }
                    fields.put("description", component(r)?);
                    Ok(fields.end())
                })
            })?,
            // Both only have a saved form by name.
            "jukebox_playable" => self.either_holder(r, |r| {
                self.holder(r, "jukebox_song", |r| Err(r.error("an unnamed song")))
            })?,
            "painting/variant" => self.holder(r, "painting_variant", |r| {
                Err(r.error("an unnamed painting"))
            })?,
            "lodestone_tracker" => {
                let target = r.optional(|r| {
                    let mut target = Fields::default();
                    target.put("dimension", identifier(r.identifier()?));
                    let (x, y, z) = r.block_pos()?;
                    target.put("pos", Ints(vec![x, y, z]));
                    Ok(target.end())
                })?;
                fields.put_some("target", target);
                fields.put_unless("tracked", Bool(r.bool()?), Bool(true));
                fields.end()
            }
            "firework_explosion" => firework_explosion(r)?,
            "fireworks" => {
                fields.put_unless("flight_duration", Byte(r.varint()? as i8), Byte(0));
                fields.put_list("explosions", r.list(256, firework_explosion)?);
                fields.end()
            }
            "profile" => profile(r)?,
            "banner_patterns" => List(r.list(usize::MAX, |r| {
                let mut layer = Fields::default();
                let pattern = self.holder(r, "banner_pattern", |r| {
                    let mut pattern = Fields::default();
                    pattern.put("asset_id", identifier(r.identifier()?));
                    pattern.put("translation_key", string(r)?);
                    Ok(pattern.end())
                })?;
                layer.put("pattern", pattern);
                layer.put("color", one_of(r, DYE_COLORS)?);
                Ok(layer.end())
            })?),
            "block_state" => {
                for _ in 0..r.len(usize::MAX)? {
                    let property = r.utf(MAX_STRING_LENGTH)?;
                    fields.put(property, string(r)?);
                }
                fields.end()
            }
            "bees" => List(r.list(usize::MAX, |r| {
                let mut bee = Fields::default();
                bee.put("entity_data", self.typed_data(r, "entity_type")?);
                bee.put("ticks_in_hive", int(r)?);
                bee.put("min_ticks_in_hive", int(r)?);
                Ok(bee.end())
            })?),
            "break_sound" => self.sound(r)?,
            "sign_text_front" | "sign_text_back" => {
                let lines = |r: &mut Reader| {
                    Ok(List(
                        (0..4).map(|_| component(r)).collect::<DecodeResult<_>>()?,
                    ))
                };
                fields.put("messages", lines(r)?);
                fields.put_some("filtered_messages", r.optional(lines)?);
                fields.put("color", one_of(r, DYE_COLORS)?);
                fields.put("has_glowing_text", Bool(r.bool()?));
                fields.end()
            }
            "compostable" => {
                fields.put("layers", int_provider(r)?);
                fields.end()
            }
            "cooking_fuel" => {
                fields.put("burn_time", int_provider(r)?);
                fields.put("speed_multiplier", float_provider(r)?);
                fields.end()
            }
            "brewing_fuel" => {
                fields.put("uses", int_provider(r)?);
                fields.put("speed_multiplier", float_provider(r)?);
                fields.end()
            }
            "mob_visibility" => {
                fields.put("targeting_entity_types", self.holder_set(r, "entity_type")?);
                fields.put("visibility", Float(r.f32()?));
                fields.end()
            }
            "block_transformer" => self.entry(r, "block_transformer")?,
            "provides_pottery_pattern" => self.entry(r, "decorated_pot_pattern")?,
            "dye"
            | "base_color"
            | "wolf/collar"
            | "cat/collar"
            | "sheep/color"
            | "shulker/color"
            | "cushion/color"
            | "tropical_fish/base_color"
            | "tropical_fish/pattern_color" => one_of(r, DYE_COLORS)?,
            "villager/variant" => self.entry(r, "villager_type")?,
            "wolf/variant" => self.entry(r, "wolf_variant")?,
            "wolf/sound_variant" => self.entry(r, "wolf_sound_variant")?,
            "pig/variant" => self.entry(r, "pig_variant")?,
            "pig/sound_variant" => self.entry(r, "pig_sound_variant")?,
            "cow/variant" => self.entry(r, "cow_variant")?,
            "cow/sound_variant" => self.entry(r, "cow_sound_variant")?,
            "chicken/variant" => self.either_holder(r, |r| self.entry(r, "chicken_variant"))?,
            "chicken/sound_variant" => self.entry(r, "chicken_sound_variant")?,
            "zombie_nautilus/variant" => {
                self.either_holder(r, |r| self.entry(r, "zombie_nautilus_variant"))?
            }
            "frog/variant" => self.entry(r, "frog_variant")?,
            "cat/variant" => self.entry(r, "cat_variant")?,
            "cat/sound_variant" => self.entry(r, "cat_sound_variant")?,
            "fox/variant" => one_of(r, &["red", "snow"])?,
            "salmon/size" => one_of(r, &["small", "medium", "large"])?,
            "parrot/variant" => one_of(r, &["red_blue", "blue", "green", "yellow_blue", "gray"])?,
            "tropical_fish/pattern" => one_by_id(r, FISH_PATTERNS)?,
            "mooshroom/variant" => one_of(r, &["red", "brown"])?,
            "rabbit/variant" => one_by_id(r, RABBITS)?,
            "horse/variant" => one_of(
                r,
                &[
                    "white",
                    "creamy",
                    "chestnut",
                    "brown",
                    "black",
                    "gray",
                    "dark_brown",
                ],
            )?,
            "llama/variant" => one_of(r, &["creamy", "white", "brown", "gray"])?,
            "axolotl/variant" => one_of(r, &["lucy", "wild", "gold", "cyan", "blue"])?,
            _ => return Err(r.error("a component with no saved form ported")),
        }))
    }
}

fn int(r: &mut Reader) -> DecodeResult<Form> {
    Ok(Int(r.var_i32()?))
}

fn string(r: &mut Reader) -> DecodeResult<Form> {
    Ok(Str(r.utf(MAX_STRING_LENGTH)?.to_owned()))
}

/// `Identifier.toString`, which always has the namespace.
fn namespaced(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}

fn identifier(name: &str) -> Form {
    Str(namespaced(name))
}

/// A tag, by its id.
fn tag(r: &mut Reader) -> DecodeResult<Form> {
    Ok(Str(format!("#{}", namespaced(r.identifier()?))))
}

/// An enum by its ordinal (`ByIdMap.OutOfBoundsStrategy.ZERO`).
fn one_of(r: &mut Reader, names: &[&str]) -> DecodeResult<Form> {
    let id = r.varint()? as usize;
    Ok(Str((*names.get(id).unwrap_or(&names[0])).to_owned()))
}

/// An enum by ids of its own.
fn one_by_id(r: &mut Reader, names: &[(u32, &str)]) -> DecodeResult<Form> {
    let id = r.varint()?;
    let (_, name) = names.iter().find(|(i, _)| *i == id).unwrap_or(&names[0]);
    Ok(Str((*name).to_owned()))
}

/// 26.3's `ResolvableInt`: a number, or the name of a provider.
fn int_provider(r: &mut Reader) -> DecodeResult<Form> {
    Ok(if r.bool()? {
        Int(r.i32()?)
    } else {
        identifier(r.identifier()?)
    })
}

/// [`int_provider`] of a float.
fn float_provider(r: &mut Reader) -> DecodeResult<Form> {
    Ok(if r.bool()? {
        Float(r.f32()?)
    } else {
        identifier(r.identifier()?)
    })
}

/// `Filterable.codec`: what was written, and what the filter made of it.
fn filterable(
    r: &mut Reader,
    text: impl Fn(&mut Reader) -> DecodeResult<Form>,
) -> DecodeResult<Form> {
    let mut fields = Fields::default();
    fields.put("raw", text(r)?);
    fields.put_some("filtered", r.optional(|r| text(r))?);
    Ok(fields.end())
}

/// `MobEffectInstance.Details.MAP_CODEC`.
fn effect_details(r: &mut Reader, fields: &mut Fields, depth: u32) -> DecodeResult<()> {
    if depth > MAX_DEPTH {
        return Err(r.error("effect nested too deeply"));
    }
    fields.put_unless("amplifier", Byte(r.varint()?.min(255) as u8 as i8), Byte(0));
    fields.put_unless("duration", int(r)?, Int(0));
    fields.put_unless("ambient", Bool(r.bool()?), Bool(false));
    fields.put_unless("show_particles", Bool(r.bool()?), Bool(true));
    fields.put("show_icon", Bool(r.bool()?));
    let hidden = r.optional(|r| {
        let mut hidden = Fields::default();
        effect_details(r, &mut hidden, depth + 1)?;
        Ok(hidden.end())
    })?;
    fields.put_some("hidden_effect", hidden);
    Ok(())
}

fn firework_explosion(r: &mut Reader) -> DecodeResult<Form> {
    let color = |r: &mut Reader| Ok(Int(r.i32()?));
    let mut fields = Fields::default();
    fields.put("shape", one_of(r, FIREWORK_SHAPES)?);
    fields.put_list("colors", r.list(usize::MAX, color)?);
    fields.put_list("fade_colors", r.list(usize::MAX, color)?);
    fields.put_unless("has_trail", Bool(r.bool()?), Bool(false));
    fields.put_unless("has_twinkle", Bool(r.bool()?), Bool(false));
    Ok(fields.end())
}

/// `ResolvableProfile.CODEC`: a whole `GameProfile` or what is known of one,
/// and the skin that stands in for its own.
fn profile(r: &mut Reader) -> DecodeResult<Form> {
    let id = |r: &mut Reader| {
        let id = r.uuid()?;
        Ok(Ints(
            [96, 64, 32, 0].map(|shift| (id >> shift) as i32).to_vec(),
        ))
    };
    let mut fields = Fields::default();
    if r.bool()? {
        fields.put("id", id(r)?);
        fields.put("name", string(r)?);
    } else {
        fields.put_some("name", r.optional(string)?);
        fields.put_some("id", r.optional(id)?);
    }
    let properties = r.list(16, |r| {
        let mut property = Fields::default();
        property.put("name", string(r)?);
        property.put("value", string(r)?);
        property.put_some("signature", r.optional(string)?);
        Ok(property.end())
    })?;
    fields.put_list("properties", properties);
    for texture in ["texture", "cape", "elytra"] {
        fields.put_some(texture, r.optional(|r| Ok(identifier(r.identifier()?)))?);
    }
    let model = r.optional(|r| Ok(if r.bool()? { "slim" } else { "wide" }))?;
    fields.put_some("model", model.map(|model| Str(model.to_owned())));
    Ok(fields.end())
}

/// A tag as `NbtOps` hands it over.
fn nbt(r: &mut Reader) -> DecodeResult<Form> {
    match r.u8()? {
        0 => Err(r.error("expected a non-empty NBT tag")),
        tag => payload(r, tag, 0),
    }
}

fn payload(r: &mut Reader, tag: u8, depth: u32) -> DecodeResult<Form> {
    if depth > MAX_DEPTH {
        return Err(r.error("NBT nested too deeply"));
    }
    let array = |r: &mut Reader| {
        let len = r.i32()?;
        r.len_of(usize::try_from(len).map_err(|_| r.error("negative NBT length"))?)
    };
    Ok(match tag {
        1 => Byte(r.i8()?),
        2 => Short(r.i16()?),
        3 => Int(r.i32()?),
        4 => Long(r.i64()?),
        5 => Float(r.f32()?),
        6 => Double(r.f64()?),
        7 => {
            let n = array(r)?;
            Bytes((0..n).map(|_| r.i8()).collect::<DecodeResult<_>>()?)
        }
        8 => Str(modified_utf8(r)?),
        9 => {
            let element = r.u8()?;
            let n = array(r)?;
            if element == 0 && n > 0 {
                return Err(r.error("an NBT list of nothing"));
            }
            List(
                (0..n)
                    .map(|_| Ok(unwrapped(payload(r, element, depth + 1)?)))
                    .collect::<DecodeResult<_>>()?,
            )
        }
        10 => {
            let mut fields = Vec::new();
            loop {
                let tag = r.u8()?;
                if tag == 0 {
                    break Map(fields);
                }
                let key = modified_utf8(r)?;
                let value = payload(r, tag, depth + 1)?;
                fields.retain(|(k, _)| *k != key);
                fields.push((key, value));
            }
        }
        11 => {
            let n = array(r)?;
            Ints((0..n).map(|_| r.i32()).collect::<DecodeResult<_>>()?)
        }
        12 => {
            let n = array(r)?;
            Longs((0..n).map(|_| r.i64()).collect::<DecodeResult<_>>()?)
        }
        _ => return Err(r.error("unknown NBT tag")),
    })
}

/// `ListTag.tryUnwrap`: a list of several types holds each in a compound
/// under an empty key.
fn unwrapped(element: Form) -> Form {
    match element {
        Map(mut fields) if fields.len() == 1 && fields[0].0.is_empty() => fields.remove(0).1,
        element => element,
    }
}

/// `DataInput.readUTF`: a length in bytes, then each UTF-16 unit in up to
/// three.
fn modified_utf8(r: &mut Reader) -> DecodeResult<String> {
    let len = usize::from(r.u16()?);
    let bytes = r.bytes(len)?;
    if bytes.is_ascii() && !bytes.contains(&0) {
        return Ok(String::from_utf8_lossy(bytes).into_owned());
    }
    let mut units = Vec::with_capacity(len);
    let mut at = 0;
    let unit = |i: usize| u16::from(bytes.get(i).copied().unwrap_or(0) & 0x3F);
    while at < len {
        let first = bytes[at];
        let (value, width) = match first >> 4 {
            0..=7 => (u16::from(first), 1),
            0xC | 0xD => ((u16::from(first & 0x1F) << 6) | unit(at + 1), 2),
            0xE => (
                (u16::from(first & 0x0F) << 12) | (unit(at + 1) << 6) | unit(at + 2),
                3,
            ),
            _ => return Err(r.error("malformed NBT string")),
        };
        units.push(value);
        at += width;
    }
    Ok(String::from_utf16_lossy(&units))
}

/// `StringTagVisitor`: a tag as `/data` prints it, a compound by its keys'
/// order.
fn snbt(form: &Form) -> String {
    let joined = |parts: Vec<String>| parts.join(",");
    match form {
        Byte(v) => format!("{v}b"),
        Bool(v) => format!("{}b", u8::from(*v)),
        Short(v) => format!("{v}s"),
        Int(v) => v.to_string(),
        Long(v) => format!("{v}L"),
        Float(v) => format!("{v:?}f"),
        Double(v) => format!("{v:?}d"),
        Str(v) => quoted(v),
        Bytes(v) => format!(
            "[B;{}]",
            joined(v.iter().map(|b| format!("{b}B")).collect())
        ),
        Ints(v) => format!("[I;{}]", joined(v.iter().map(i32::to_string).collect())),
        Longs(v) => format!(
            "[L;{}]",
            joined(v.iter().map(|l| format!("{l}L")).collect())
        ),
        List(v) => format!("[{}]", joined(v.iter().map(snbt).collect())),
        Map(v) => {
            let mut entries: Vec<_> = v.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let entries = entries.iter().map(|(key, value)| {
                let plain = !key.is_empty()
                    && !key.starts_with(|c: char| c.is_ascii_digit() || c == '+' || c == '-')
                    && key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
                    && !key.eq_ignore_ascii_case("true")
                    && !key.eq_ignore_ascii_case("false");
                let key = if plain { key.clone() } else { quoted(key) };
                format!("{key}:{}", snbt(value))
            });
            format!("{{{}}}", joined(entries.collect()))
        }
    }
}

/// `StringTag.quoteAndEscape`: in the kind of quotes the text doesn't use
/// first.
fn quoted(text: &str) -> String {
    let quote = match text.chars().find(|c| matches!(c, '"' | '\'')) {
        Some('"') => '\'',
        _ => '"',
    };
    let mut out = String::from(quote);
    for c in text.chars() {
        if c == '\\' || c == quote {
            out.push('\\');
        }
        out.push(c);
    }
    out.push(quote);
    out
}

/// `ComponentSerialization.CODEC`, read and written again.
fn component(r: &mut Reader) -> DecodeResult<Form> {
    let form = nbt(r)?;
    text(form).ok_or_else(|| r.error("malformed text"))
}

/// A text component as vanilla saves it: only the fields it knows, and
/// plain text as the string alone.
fn text(form: Form) -> Option<Form> {
    let from = match form {
        Str(_) => return Some(form),
        // The first, with the others after it.
        List(parts) => {
            let mut parts = parts.into_iter().map(text);
            let first = parts.next()??;
            let rest = parts.collect::<Option<Vec<_>>>()?;
            if rest.is_empty() {
                return Some(first);
            }
            let mut fields = match first {
                Map(fields) => fields,
                first => vec![("text".to_owned(), first)],
            };
            match fields.iter_mut().find(|(key, _)| key == "extra") {
                Some((_, List(extra))) => extra.extend(rest),
                _ => fields.push(("extra".to_owned(), List(rest))),
            }
            return Some(Map(fields));
        }
        Map(fields) => fields,
        _ => return None,
    };
    let get = |key: &str| from.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let has = |key: &str| get(key).is_some();
    let said = |key: &str| get(key).filter(|v| v.str().is_some()).cloned();
    let flag = |key: &str| {
        get(key).and_then(|v| match v {
            Bool(v) => Some(Bool(*v)),
            v => v.number().map(|v| Bool(v != 0)),
        })
    };
    // A list of texts that can't be read fails the whole.
    let texts = |key: &str| match get(key) {
        None => Some(Vec::new()),
        Some(List(parts)) => parts.iter().cloned().map(text).collect::<Option<Vec<_>>>(),
        Some(_) => None,
    };
    let mut fields = Fields::default();
    if has("text") {
        fields.put("text", said("text")?);
    } else if has("translate") {
        fields.put("translate", said("translate")?);
        fields.put_some("fallback", said("fallback"));
        let arguments = get("with").cloned().map_or_else(Vec::new, elements);
        let arguments = arguments
            .into_iter()
            .map(|argument| match argument {
                Str(_) | List(_) | Map(_) => text(argument),
                number => Some(number),
            })
            .collect::<Option<Vec<_>>>()?;
        fields.put_list("with", arguments);
    } else if has("keybind") {
        fields.put("keybind", said("keybind")?);
    } else if let Some(Map(score)) = get("score") {
        let of = |key: &str| score.iter().find(|(k, _)| k == key).cloned();
        fields.put("score", Map(vec![of("name")?, of("objective")?]));
    } else if has("selector") {
        fields.put("selector", said("selector")?);
        fields.put_some("separator", get("separator").cloned().and_then(text));
    } else if has("nbt") {
        fields.put("nbt", said("nbt")?);
        for key in ["interpret", "plain"] {
            fields.put_unless(key, flag(key).unwrap_or(Bool(false)), Bool(false));
        }
        fields.put_some("separator", get("separator").cloned().and_then(text));
        let source = ["entity", "block", "storage"]
            .into_iter()
            .find_map(|key| Some((key, said(key)?)))?;
        fields.put(source.0, source.1);
    } else if has("sprite") {
        fields.put_unless(
            "atlas",
            said("atlas").unwrap_or_else(|| identifier("blocks")),
            identifier("blocks"),
        );
        fields.put("sprite", identifier(said("sprite")?.str()?));
        fields.put_some("fallback", get("fallback").cloned().and_then(text));
    } else if has("player") {
        fields.put("player", get("player")?.clone());
        fields.put_unless("hat", flag("hat").unwrap_or(Bool(true)), Bool(true));
        fields.put_some("fallback", get("fallback").cloned().and_then(text));
    } else {
        return None;
    }
    let content = fields.0.len();
    if let Some(color) = said("color") {
        fields.put("color", color_name(&color)?);
    }
    fields.put_some("shadow_color", get("shadow_color").and_then(shadow_color));
    for key in [
        "bold",
        "italic",
        "underlined",
        "strikethrough",
        "obfuscated",
    ] {
        fields.put_some(key, flag(key));
    }
    fields.put_some("click_event", get("click_event").cloned().map(click_event));
    fields.put_some(
        "hover_event",
        get("hover_event").cloned().and_then(hover_event),
    );
    fields.put_some("insertion", said("insertion"));
    fields.put_some("font", get("font").cloned());
    fields.put_list("extra", texts("extra")?);
    if content == 1 && fields.0.len() == 1 && fields.0[0].0 == "text" {
        return Some(fields.0.remove(0).1);
    }
    Some(fields.end())
}

/// `TextColor.serialize`: one of the sixteen by its name, any other as
/// `#12AB34`.
fn color_name(color: &Form) -> Option<Form> {
    let color = color.str()?;
    Some(Str(match color.strip_prefix('#') {
        Some(hex) => format!("#{:06X}", u32::from_str_radix(hex, 16).ok()?),
        None => color.to_owned(),
    }))
}

/// `ExtraCodecs.ARGB_COLOR_CODEC`: a number, also from red, green, blue and
/// alpha as parts of one.
fn shadow_color(color: &Form) -> Option<Form> {
    match color {
        List(parts) => {
            let channel = |i: usize| match parts.get(i)? {
                Float(v) => Some((v * 255.0).floor() as i32 & 0xFF),
                Double(v) => Some((v * 255.0).floor() as i32 & 0xFF),
                _ => None,
            };
            let [r, g, b, a] = [channel(0)?, channel(1)?, channel(2)?, channel(3)?];
            Some(Int(a << 24 | r << 16 | g << 8 | b))
        }
        number => Some(Int(number.number()? as i32)),
    }
}

/// A list's elements, which NBT keeps as an array when all are of one width.
fn elements(list: Form) -> Vec<Form> {
    match list {
        List(elements) => elements,
        Bytes(v) => v.into_iter().map(Byte).collect(),
        Ints(v) => v.into_iter().map(Int).collect(),
        Longs(v) => v.into_iter().map(Long).collect(),
        _ => Vec::new(),
    }
}

/// `ClickEvent.CODEC`. What a custom event carries is the server's own.
fn click_event(event: Form) -> Form {
    let Map(fields) = event else {
        return event;
    };
    let fields = fields.into_iter().map(|(key, value)| {
        let value = if key == "dialog" { typed(value) } else { value };
        (key, value)
    });
    Map(fields.collect())
}

/// `HoverEvent.CODEC`, the texts in it as vanilla saves them.
fn hover_event(event: Form) -> Option<Form> {
    let Map(fields) = event else {
        return None;
    };
    let action = fields
        .iter()
        .find(|(key, _)| key == "action")
        .and_then(|(_, action)| action.str())
        .map(str::to_owned)?;
    let fields = fields.into_iter().map(|(key, value)| {
        let value = match (action.as_str(), key.as_str(), value) {
            ("show_text", "value", value) | ("show_entity", "name", value) => text(value)?,
            ("show_item", "components", Map(components)) => Map(components
                .into_iter()
                .map(|(key, value)| Some((key.clone(), saved_component(&key, value)?)))
                .collect::<Option<_>>()?),
            (_, _, value) => value,
        };
        Some((key, value))
    });
    Some(Map(fields.collect::<Option<_>>()?))
}

/// A component in its saved form, which a hovered item has in NBT.
fn saved_component(name: &str, value: Form) -> Option<Form> {
    match (name.strip_prefix("minecraft:").unwrap_or(name), value) {
        ("custom_name" | "item_name", value) => text(value),
        ("lore", List(lines)) => Some(List(lines.into_iter().map(text).collect::<Option<_>>()?)),
        ("enchantment_glint_override", Byte(v)) => Some(Bool(v != 0)),
        (
            "custom_data" | "map_decorations" | "debug_stick_state" | "bucket_entity_data"
            | "recipes" | "lock" | "container_loot" | "entity_data" | "block_entity_data" | "bees",
            value,
        ) => Some(value),
        (_, value) => Some(typed(value)),
    }
}

/// The fields of saved components, texts and dialogs that are booleans.
const FLAGS: &[&str] = &[
    "bold",
    "italic",
    "underlined",
    "strikethrough",
    "obfuscated",
    "interpret",
    "plain",
    "hat",
    "can_close_with_escape",
    "pause",
    "show_decorations",
    "show_tooltip",
    "label_visible",
    "initial",
    "can_sprint",
    "interact_vibrations",
    "hide_tooltip",
    "can_always_eat",
    "has_consume_particles",
    "directional_particles",
    "ambient",
    "show_particles",
    "show_icon",
    "correct_for_drops",
    "can_destroy_blocks_in_creative",
    "dispensable",
    "swappable",
    "damage_on_hurt",
    "equip_on_interact",
    "can_be_sheared",
    "deals_knockback",
    "dismounts",
    "resolved",
    "decal",
    "tracked",
    "has_trail",
    "has_twinkle",
    "has_glowing_text",
];

/// What NBT doesn't tell of a saved value: which of its bytes are booleans,
/// and which of its arrays are lists.
fn typed(value: Form) -> Form {
    match value {
        List(elements) => List(elements.into_iter().map(typed).collect()),
        Map(fields) => Map(fields
            .into_iter()
            .map(|(key, value)| {
                let value = match value {
                    Byte(v) if FLAGS.contains(&key.as_str()) => Bool(v != 0),
                    Bytes(v) if key == "flags" => {
                        List(v.into_iter().map(|v| Bool(v != 0)).collect())
                    }
                    Ints(v) if key == "colors" || key == "fade_colors" => {
                        List(v.into_iter().map(Int).collect())
                    }
                    value => typed(value),
                };
                (key, value)
            })
            .collect()),
        value => value,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::registries::RegistryRemaps;

    /// `PacketCheck forms` of `tools/vanilla-oracle`: components as vanilla put
    /// them on the wire, and the hash it told of each by.
    #[derive(serde::Deserialize)]
    struct Fixtures {
        /// By protocol.
        versions: HashMap<i32, Version>,
    }

    #[derive(serde::Deserialize)]
    struct Version {
        /// By registry and id, those the components need.
        names: HashMap<String, HashMap<u32, String>>,
        /// A component's name, its bytes, its hash and what that is of.
        components: Vec<(String, String, i32, String)>,
    }

    impl Names for Version {
        fn name(&self, registry: &str, id: u32) -> Option<String> {
            if std::env::var_os("POMME_ASKED").is_some() {
                println!("asked\t{registry}\t{id}");
            }
            self.names.get(registry)?.get(&id).cloned()
        }
    }

    impl Version {
        /// The `(id, bytes, hash, saved form)` of each.
        fn read(&self, codec: &ItemCodec) -> Vec<(u32, Vec<u8>, i32, &str)> {
            let id = |name: &str| {
                codec
                    .registries()
                    .id_of(ClientRegistry::DataComponentType, name)
                    .unwrap()
            };
            let bytes = |hex: &str| {
                (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                    .collect()
            };
            self.components
                .iter()
                .map(|(name, hex, hash, saved)| (id(name), bytes(hex), *hash, &saved[..]))
                .collect()
        }
    }

    /// All of what `PacketCheck` wrote is checked with `POMME_FORMS`, else
    /// the kept part.
    fn fixtures() -> Fixtures {
        let json = match std::env::var("POMME_FORMS") {
            Ok(path) => std::fs::read_to_string(path).unwrap(),
            Err(_) => include_str!("data/component-hashes.json").to_owned(),
        };
        serde_json::from_str(&json).unwrap()
    }

    /// A component in version `from`'s ids and layout, in `to`'s.
    fn translated(from: i32, to: i32, id: u32, bytes: &[u8]) -> Option<(u32, Vec<u8>)> {
        let native = crate::version::NATIVE.protocol;
        let remaps = if to == native {
            RegistryRemaps::to_native(from)
        } else {
            RegistryRemaps::from_native(to)
        };
        ItemCodec::for_protocol(from).unwrap().translate_component(
            id,
            bytes,
            ItemCodec::for_protocol(to).unwrap(),
            remaps.unwrap(),
        )
    }

    #[test]
    fn components_hash_as_vanilla_hashes_them() {
        let fixtures = fixtures();
        let mut wrong = Vec::new();
        for (&protocol, version) in &fixtures.versions {
            let codec = ItemCodec::for_protocol(protocol).unwrap();
            let forms = Forms::new(codec, protocol, version);
            for (id, bytes, hash, saved) in version.read(codec) {
                let mut r = Reader::new(&bytes);
                assert_eq!(codec.read_component(&mut r, id), Ok(&bytes[..]), "{saved}");
                let form = forms.form(id, &bytes);
                if form.as_ref().map(|form| form.hash() as i32) != Some(hash) {
                    wrong.push(format!("{protocol} {id}: {saved}\n    {form:?}"));
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "{} hashes differ:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }

    /// What two versions save alike is translated between them into the very
    /// bytes the other writes.
    #[test]
    fn components_translate_to_what_the_other_version_writes() {
        let fixtures = fixtures();
        let native = crate::version::NATIVE.protocol;
        let (mut same, mut wrong) = (0, Vec::new());
        for &other in fixtures.versions.keys().filter(|&&p| p != native) {
            for (from, to) in [(native, other), (other, native)] {
                let read = |protocol| {
                    fixtures.versions[&protocol].read(ItemCodec::for_protocol(protocol).unwrap())
                };
                let theirs = read(to);
                for (id, bytes, _, saved) in read(from) {
                    // 1.21.11 may name these instead of numbering them.
                    let by_name = [
                        "provides_trim_material",
                        "damage_type",
                        "instrument",
                        "jukebox_playable",
                    ];
                    let name = ItemCodec::for_protocol(from)
                        .unwrap()
                        .registries()
                        .name_of(ClientRegistry::DataComponentType, id)
                        .unwrap();
                    if (from == 774 || to == 774)
                        && (by_name.contains(&name) || name.ends_with("/variant"))
                    {
                        continue;
                    }
                    let Some((their_id, value)) = translated(from, to, id, &bytes) else {
                        continue;
                    };
                    let mut alike = theirs
                        .iter()
                        .filter(|(id, _, _, form)| *id == their_id && *form == saved)
                        .peekable();
                    // Several enchantments are written in no order.
                    if alike.peek().is_none() || saved.contains("mending\":1,") {
                        continue;
                    }
                    same += 1;
                    let expected: Vec<_> = alike.map(|(_, bytes, ..)| bytes).collect();
                    if !expected.contains(&&value) {
                        wrong.push(format!(
                            "{from} to {to}: {saved}\n    {value:02x?}\n    {expected:02x?}"
                        ));
                    }
                }
            }
        }
        assert!(
            wrong.is_empty() && same > 100,
            "{} of {same} differ:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }

    #[test]
    fn strings_hash_by_their_utf16_units() {
        // `Hashing.crc32c()` of tag 12, a length of two and the two halves.
        let pair = Str("\u{1F600}".to_owned());
        let halves = Crc::tag(12)
            .write(&2u32.to_le_bytes())
            .write(&0xD83Du16.to_le_bytes())
            .write(&0xDE00u16.to_le_bytes())
            .end();
        assert_eq!(pair.hash(), halves);
        // The check value every CRC32C has.
        assert_eq!(Crc(!0).write(b"123456789").end(), 0xE306_9283);
    }

    #[test]
    fn a_tag_prints_as_vanilla_prints_it() {
        let tag = Map(vec![
            ("b".to_owned(), List(vec![Byte(1), Str("a\"b".to_owned())])),
            ("a c".to_owned(), Float(1.5)),
            ("B".to_owned(), Longs(vec![2])),
        ]);
        assert_eq!(snbt(&tag), r#"{B:[L;2L],"a c":1.5f,b:[1b,'a"b']}"#);
    }

    #[test]
    fn a_map_says_the_same_in_any_order() {
        let codec = ItemCodec::for_protocol(777).unwrap();
        let id = |name: &str| {
            let registries = codec.registries();
            registries
                .id_of(ClientRegistry::DataComponentType, name)
                .unwrap()
        };
        let same = |name: &str, a: &[u8], b: &[u8]| same_value(777, id(name), a, b);
        assert!(same("enchantments", &[2, 5, 1, 9, 3], &[2, 9, 3, 5, 1]));
        assert!(!same("enchantments", &[2, 5, 1, 9, 3], &[2, 9, 1, 5, 3]));
        // {a:1b,b:2b}
        let (a, b) = ([1, 0, 1, b'a', 1], [1, 0, 1, b'b', 2]);
        let compound = |parts: [&[u8]; 2]| [&[10], parts[0], parts[1], &[0]].concat();
        let custom = |parts| compound(parts);
        assert!(same("custom_data", &custom([&a, &b]), &custom([&b, &a])));
        assert!(!same("damage", &[5], &[6]));
        assert!(!same("damage", &[5], &[0x85, 1]));
    }
}
