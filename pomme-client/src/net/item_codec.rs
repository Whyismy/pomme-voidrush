//! Bridges pomme-protocol's item grammar to azalea's in-memory item types.
//!
//! pomme frames every stack and component itself (`pomme_protocol::item`);
//! azalea's structs only hold the values. Most components share vanilla's
//! layout and decode straight through azalea. The ones whose azalea layout
//! diverges from 26.2 are transcoded to azalea's layout where pomme reads
//! them, and dropped otherwise, so a stack never misdecodes.
//!
//! A click tells the server what the client takes its items to be, down to
//! the last component, so [`WireItems`] also keeps each component the way it
//! came.

use std::borrow::Cow;
use std::io::Cursor;
use std::sync::OnceLock;

use azalea_core::registry_holder::RegistryHolder;
use azalea_inventory::components::{
    BundleContents, ChargedProjectiles, Container, DataComponentUnion, SulfurCubeContent,
    UseRemainder,
};
use azalea_inventory::operations::ClickType;
use azalea_inventory::{DataComponentPatch, ItemStack, ItemStackData, SentComponent, SentIn};
use azalea_registry::Registry;
use azalea_registry::builtin::{
    DataComponentKind, DataComponentPredicateKind, ItemKind, MobEffect, Potion, VillagerKind,
};
use azalea_registry::identifier::Identifier;
use pomme_protocol::codec::{DecodeResult, Reader};
use pomme_protocol::component_hash::{Forms, Names, same_value};
use pomme_protocol::item::{self, ComponentPatch, ItemCodec, Shape};
use pomme_protocol::version::NATIVE;
use pomme_protocol::wire::{self, HashedItem, write_varint};
use pomme_protocol::{
    ClientRegistry, Direction, PacketTable, Phase, RegistryRemaps, RegistryTable,
};
use simdnbt::owned::{NbtList, NbtTag};

/// Components azalea can't hold faithfully that pomme doesn't read. A stack
/// only keeps them the way they came.
pub(super) const DROPPED: &[&str] = &[
    // An item predicate as NBT.
    "lock",
    // Sparse vanilla ids, ordinal azalea ids.
    "tropical_fish/pattern",
    "rabbit/variant",
];

/// Whether this session speaks the native protocol.
pub(super) fn native_session() -> bool {
    crate::version::session_protocol() == NATIVE.protocol
}

/// The native clientbound packets the item-gated raw handlers own.
#[derive(Clone, Copy)]
pub(super) struct ItemPacketIds {
    pub set_entity_data: u32,
    pub update_advancements: u32,
}

pub(super) fn item_packet_ids() -> ItemPacketIds {
    static IDS: OnceLock<ItemPacketIds> = OnceLock::new();
    *IDS.get_or_init(|| {
        let table = PacketTable::native();
        let id = |name| {
            table
                .id(Phase::Game, Direction::Clientbound, name)
                .unwrap_or_else(|| panic!("{name} in packet table"))
        };
        ItemPacketIds {
            set_entity_data: id("set_entity_data"),
            update_advancements: id("update_advancements"),
        }
    })
}

/// The stacks of one version's servers.
#[derive(Clone, Copy)]
pub struct WireItems {
    protocol: i32,
    /// The grammar the stacks are in: the version's own, or, for one whose
    /// grammar isn't ported, the native one, which translation writes them
    /// in but for the item ids.
    codec: &'static ItemCodec,
    /// Whether the grammar is the version's own, so what's kept of a stack
    /// is what its server knows.
    own: bool,
}

impl WireItems {
    /// The server's the client is on.
    pub fn of_session() -> Self {
        Self::for_protocol(crate::version::session_protocol())
    }

    pub fn for_protocol(protocol: i32) -> Self {
        let codec = ItemCodec::for_protocol(protocol);
        Self {
            protocol,
            codec: codec.unwrap_or_else(ItemCodec::native),
            own: codec.is_some(),
        }
    }

    pub fn codec(self) -> &'static ItemCodec {
        self.codec
    }

    /// A decoded stack as the client's, empty when the client lacks the item.
    pub fn stack(self, stack: item::ItemStack) -> ItemStack {
        let kind = RegistryRemaps::to_native(self.protocol)
            .and_then(|remaps| remaps.remap(ClientRegistry::Item, stack.item))
            .and_then(ItemKind::from_u32);
        let Some(kind) = kind else {
            return ItemStack::Empty;
        };
        ItemStack::Present(ItemStackData {
            kind,
            count: stack.count,
            component_patch: self.patch(stack.patch),
        })
    }

    fn patch(self, patch: ComponentPatch) -> DataComponentPatch {
        let mut out = DataComponentPatch::default();
        let mut sent = Vec::new();
        for (id, value) in patch.added {
            let kind = self.component_kind(id);
            match kind.and_then(|kind| self.typed(kind, id, &value)) {
                // SAFETY: the value was made as the kind it's inserted as.
                Some((kind, typed)) => unsafe {
                    out.unchecked_insert_component(kind, Some(typed));
                },
                None => tracing::debug!("only keeping a {} component", self.component_name(id)),
            }
            sent.push(SentComponent {
                id,
                value: Some(value),
                kind,
            });
        }
        for id in patch.removed {
            let kind = self.component_kind(id);
            if let Some(kind) = kind {
                // SAFETY: there is no value to be of another kind.
                unsafe { out.unchecked_insert_component(kind, None) };
            }
            sent.push(SentComponent {
                id,
                value: None,
                kind,
            });
        }
        if self.own {
            let version = SentIn {
                protocol: self.protocol,
                same_value,
            };
            out.set_sent(version, sent);
        }
        out
    }

    fn component_name(self, id: u32) -> &'static str {
        self.codec
            .registries()
            .name_of(ClientRegistry::DataComponentType, id)
            .unwrap_or("unknown")
    }

    fn component_kind(self, id: u32) -> Option<DataComponentKind> {
        let id = if self.own {
            RegistryRemaps::to_native(self.protocol)?
                .remap(ClientRegistry::DataComponentType, id)?
        } else {
            id
        };
        DataComponentKind::from_u32(id)
    }

    /// One component's value as azalea's, if that holds it.
    fn typed(
        self,
        kind: DataComponentKind,
        id: u32,
        value: &[u8],
    ) -> Option<(DataComponentKind, DataComponentUnion)> {
        // A stack in a component keeps what it came with as well.
        let mut r = Reader::new(value);
        let held = |r: &mut Reader| Some(self.stack(self.codec.read_held(r).ok()?));
        let list = |r: &mut Reader| {
            let stacks = r.list(usize::MAX, |r| self.codec.read_held(r)).ok()?;
            let stacks = stacks.into_iter().map(|stack| self.stack(stack));
            Some(stacks.filter(ItemStack::is_present).collect())
        };
        let typed: DataComponentUnion = match kind {
            DataComponentKind::UseRemainder => UseRemainder {
                convert_into: held(&mut r)?,
            }
            .into(),
            DataComponentKind::SulfurCubeContent => SulfurCubeContent {
                absorbed_block_item_stack: held(&mut r)?,
            }
            .into(),
            DataComponentKind::ChargedProjectiles => ChargedProjectiles {
                items: list(&mut r)?,
            }
            .into(),
            DataComponentKind::BundleContents => BundleContents::new(list(&mut r)?).into(),
            DataComponentKind::Container => {
                let slots = r.list(256, |r| self.codec.read_held_slot(r)).ok()?;
                let slot = |slot: Option<item::ItemStack>| {
                    slot.map_or(ItemStack::Empty, |stack| self.stack(stack))
                };
                Container {
                    items: slots.into_iter().map(slot).collect(),
                }
                .into()
            }
            _ => {
                let value = if !self.own || self.protocol == NATIVE.protocol {
                    Cow::Borrowed(value)
                } else {
                    let remaps = RegistryRemaps::to_native(self.protocol)?;
                    let native = ItemCodec::native();
                    let (_, value) = self.codec.translate_component(id, value, native, remaps)?;
                    Cow::Owned(value)
                };
                return Some((kind, azalea_component(kind, &value)?));
            }
        };
        Some((kind, typed))
    }

    /// A stack as the server would write it, which is how it came but for
    /// what the client changed. `None` when it's empty or the version lacks
    /// the item.
    ///
    /// Without a grammar of the version's own, the components are the native
    /// version's.
    pub fn wire(self, stack: &ItemStack) -> Option<item::ItemStack> {
        let data = stack.as_present().filter(|data| !data.is_empty())?;
        let item = RegistryRemaps::from_native(self.protocol)?
            .remap(ClientRegistry::Item, data.kind.to_u32())?;
        let mut patch = ComponentPatch::default();
        let sent = data.component_patch.sent(self.protocol);
        for component in sent {
            match &component.value {
                Some(value) => patch.added.push((component.id, value.clone())),
                None => patch.removed.push(component.id),
            }
        }
        for (kind, value) in data.component_patch.iter() {
            if sent.iter().any(|component| component.kind == Some(kind)) {
                continue;
            }
            let wire = if value.is_some() {
                self.wire_component(&data.component_patch, kind)
                    .map(|(id, value)| patch.added.push((id, value.into())))
            } else {
                self.component_id(kind).map(|id| patch.removed.push(id))
            };
            if wire.is_none() {
                tracing::debug!("dropping outbound {kind} component");
            }
        }
        Some(item::ItemStack {
            item,
            count: data.count,
            patch,
        })
    }

    fn component_id(self, kind: DataComponentKind) -> Option<u32> {
        if !self.own {
            return Some(kind.to_u32());
        }
        RegistryRemaps::from_native(self.protocol)?
            .remap(ClientRegistry::DataComponentType, kind.to_u32())
    }

    /// The value the client gave component `kind`, in the server's layout.
    fn wire_component(
        self,
        patch: &DataComponentPatch,
        kind: DataComponentKind,
    ) -> Option<(u32, Vec<u8>)> {
        let mut out = Vec::new();
        let list = |out: &mut Vec<u8>, stacks: &[ItemStack]| {
            let stacks: Vec<_> = stacks.iter().filter_map(|stack| self.wire(stack)).collect();
            write_varint(out, stacks.len() as u32);
            for stack in &stacks {
                self.codec.write_held(out, stack);
            }
        };
        match kind {
            DataComponentKind::UseRemainder => {
                let stack = &patch.get::<UseRemainder>()?.convert_into;
                self.codec.write_held(&mut out, &self.wire(stack)?);
            }
            DataComponentKind::SulfurCubeContent => {
                let stack = &patch.get::<SulfurCubeContent>()?.absorbed_block_item_stack;
                self.codec.write_held(&mut out, &self.wire(stack)?);
            }
            DataComponentKind::ChargedProjectiles => {
                list(&mut out, &patch.get::<ChargedProjectiles>()?.items);
            }
            DataComponentKind::BundleContents => {
                list(&mut out, &patch.get::<BundleContents>()?.items);
            }
            DataComponentKind::Container => {
                let slots = &patch.get::<Container>()?.items;
                write_varint(&mut out, slots.len() as u32);
                for slot in slots {
                    self.codec
                        .write_held_slot(&mut out, self.wire(slot).as_ref());
                }
            }
            _ => {
                let mut azalea = Vec::new();
                patch.get_kind(kind)?.encode(&mut azalea).ok()?;
                let value = vanilla_component(kind, &azalea)?;
                // Only send what vanilla can read back.
                let (native, id) = (ItemCodec::native(), kind.to_u32());
                let mut r = Reader::new(&value);
                native.read_component(&mut r, id).ok()?;
                r.ensure_eof().ok()?;
                if !self.own {
                    return Some((id, value));
                }
                let remaps = RegistryRemaps::from_native(self.protocol)?;
                return native.translate_component(id, &value, self.codec, remaps);
            }
        }
        Some((self.component_id(kind)?, out))
    }

    /// `HashedStack.create`: a stack as a click tells the server of it.
    fn hashed(self, stack: &ItemStack, names: &dyn Names) -> Option<HashedItem> {
        let stack = self.wire(stack)?;
        let forms = Forms::new(self.codec, self.protocol, names);
        let wire_id = |id: u32| {
            if self.own {
                return Some(id);
            }
            RegistryRemaps::from_native(self.protocol)?.remap(ClientRegistry::DataComponentType, id)
        };
        let mut added = Vec::with_capacity(stack.patch.added.len());
        for (id, value) in &stack.patch.added {
            let Some(hash) = forms.hash(*id, value) else {
                tracing::debug!("no checksum of a {} component", self.component_name(*id));
                continue;
            };
            added.extend(wire_id(*id).map(|id| (id, hash)));
        }
        Some(HashedItem {
            item: stack.item,
            count: stack.count,
            added,
            removed: stack
                .patch
                .removed
                .into_iter()
                .filter_map(wire_id)
                .collect(),
        })
    }

    /// The `set_creative_mode_slot` frame that puts `stack` in `slot`.
    pub fn creative_slot_frame(self, slot: i16, stack: &ItemStack) -> Vec<u8> {
        wire::encode_set_creative_mode_slot(slot, self.wire(stack).as_ref())
    }

    /// The `container_click` frame for `click`.
    pub fn container_click_frame(
        self,
        click: &ContainerClick,
        registries: &RegistryHolder,
    ) -> Vec<u8> {
        let names = ServerNames {
            protocol: self.protocol,
            registries,
        };
        let hashed = |stack| self.hashed(stack, &names);
        wire::encode_container_click(&wire::ContainerClick {
            container_id: click.container_id,
            state_id: click.state_id,
            slot: click.slot,
            button: click.button,
            input: click.input.clone() as u32,
            changed: click
                .changed
                .iter()
                .map(|(slot, stack)| (*slot, hashed(stack)))
                .collect(),
            carried: hashed(click.carried),
        })
    }
}

/// A click in a menu and what the client expects of it.
pub struct ContainerClick<'a> {
    pub container_id: i32,
    pub state_id: u32,
    /// -999 for one on no slot.
    pub slot: i16,
    pub button: u8,
    pub input: ClickType,
    /// The slots it changed, with what is in them now.
    pub changed: &'a [(u16, ItemStack)],
    /// What the cursor holds now.
    pub carried: &'a ItemStack,
}

/// The names of the entries a server's components refer to by number.
struct ServerNames<'a> {
    protocol: i32,
    registries: &'a RegistryHolder,
}

impl Names for ServerNames<'_> {
    fn name(&self, registry: &str, id: u32) -> Option<String> {
        Some(match registry {
            "block" => {
                let table = RegistryTable::for_protocol(self.protocol)?;
                format!("minecraft:{}", table.name_of(ClientRegistry::Block, id)?)
            }
            "mob_effect" => MobEffect::from_u32(id)?.to_string(),
            "potion" => Potion::from_u32(id)?.to_string(),
            "villager_type" => VillagerKind::from_u32(id)?.to_string(),
            "data_component_predicate_type" => {
                DataComponentPredicateKind::from_u32(id)?.to_string()
            }
            _ => self
                .registries
                .protocol_id_to_identifier(Identifier::new(registry), id)?
                .to_string(),
        })
    }
}

/// A stack in the native version's ids and layout as the client's, for
/// packets translation rewrites into them.
pub fn to_azalea(stack: &item::ItemStack) -> ItemStack {
    let Some(kind) = ItemKind::from_u32(stack.item) else {
        return ItemStack::Empty;
    };
    ItemStack::Present(ItemStackData {
        kind,
        count: stack.count,
        component_patch: azalea_patch(&stack.patch),
    })
}

/// A patch in the native version's ids and layout as the client's.
pub fn azalea_patch(patch: &ComponentPatch) -> DataComponentPatch {
    let native = WireItems {
        protocol: NATIVE.protocol,
        codec: ItemCodec::native(),
        own: false,
    };
    native.patch(patch.clone())
}

/// One native component value as azalea's, when azalea reads all of it.
fn azalea_component(kind: DataComponentKind, value: &[u8]) -> Option<DataComponentUnion> {
    let name = ItemCodec::native()
        .registries()
        .name_of(ClientRegistry::DataComponentType, kind.to_u32())?;
    if DROPPED.contains(&name) {
        return None;
    }
    transcode_to_azalea(kind, value)
}

/// [`azalea_component`] without the drop list, for a component that holds no
/// stack.
pub(super) fn transcode_to_azalea(
    kind: DataComponentKind,
    value: &[u8],
) -> Option<DataComponentUnion> {
    let mut r = Reader::new(value);
    let bytes = match kind {
        DataComponentKind::Equippable => transcode_equippable(&mut r, true).ok()??,
        DataComponentKind::Consumable => transcode_consumable(&mut r, true).ok()??,
        DataComponentKind::DeathProtection => transcode_effects(&mut r, true).ok()??,
        DataComponentKind::Trim => transcode_trim(&mut r, true).ok()??,
        DataComponentKind::BannerPatterns => transcode_banner_patterns(&mut r, true).ok()??,
        DataComponentKind::CanPlaceOn | DataComponentKind::CanBreak => {
            transcode_block_predicates(&mut r, true).ok()?
        }
        DataComponentKind::Recipes => transcode_recipes(&mut r, true).ok()??,
        DataComponentKind::IntangibleProjectile => {
            r.nbt().ok()?;
            Vec::new()
        }
        _ => r.bytes(value.len()).ok()?.to_vec(),
    };
    r.ensure_eof().ok()?;
    let mut cur = Cursor::new(&bytes[..]);
    let mut union = DataComponentUnion::azalea_read_as(kind, &mut cur).ok()?;
    if cur.position() as usize == bytes.len() {
        return Some(union);
    }
    // SAFETY: `union` was just read as `kind`.
    unsafe { union.drop_as(kind) };
    None
}

/// One azalea component value, which holds no stack, in vanilla's layout.
fn vanilla_component(kind: DataComponentKind, azalea: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader::new(azalea);
    match kind {
        DataComponentKind::Equippable => transcode_equippable(&mut r, false).ok()?,
        DataComponentKind::Consumable => transcode_consumable(&mut r, false).ok()?,
        DataComponentKind::DeathProtection => transcode_effects(&mut r, false).ok()?,
        DataComponentKind::Trim => transcode_trim(&mut r, false).ok()?,
        DataComponentKind::BannerPatterns => transcode_banner_patterns(&mut r, false).ok()?,
        DataComponentKind::CanPlaceOn | DataComponentKind::CanBreak => {
            transcode_block_predicates(&mut r, false).ok()
        }
        DataComponentKind::Recipes => transcode_recipes(&mut r, false).ok()?,
        // An empty compound.
        DataComponentKind::IntangibleProjectile => Some(vec![10, 0]),
        DataComponentKind::CustomName | DataComponentKind::ItemName => {
            let mut out = Vec::new();
            vanilla_text(r.nbt().ok()?, &mut out)?;
            Some(out)
        }
        DataComponentKind::Lore => {
            let mut out = Vec::new();
            let lines = r.varint().ok()?;
            write_varint(&mut out, lines);
            for _ in 0..lines {
                vanilla_text(r.nbt().ok()?, &mut out)?;
            }
            Some(out)
        }
        _ => Some(azalea.to_vec()),
    }
}

/// Writes a text component the way vanilla does: plain text is a string, not a
/// compound with a `text` (`Component.tryCollapseToString`).
fn vanilla_text(nbt: &[u8], out: &mut Vec<u8>) -> Option<()> {
    let tag = simdnbt::owned::read_tag(&mut Cursor::new(nbt)).ok()?;
    collapsed(tag).write(out);
    Some(())
}

fn collapsed(tag: NbtTag) -> NbtTag {
    let NbtTag::Compound(mut text) = tag else {
        return tag;
    };
    if text.len() == 1
        && let Some(plain) = text.string("text")
    {
        return NbtTag::String(plain.to_owned());
    }
    for parts in ["extra", "with"] {
        let Some(NbtTag::List(list)) = text.get_mut(parts) else {
            continue;
        };
        // An element of a list with several kinds is wrapped in a compound.
        let unwrapped = |tag| match tag {
            NbtTag::Compound(mut wrapper) if wrapper.len() == 1 && wrapper.contains("") => {
                wrapper.take("").unwrap_or(NbtTag::Compound(wrapper))
            }
            tag => tag,
        };
        let elements = list.as_nbt_tags().into_iter().map(unwrapped);
        *list = NbtList::from(elements.map(collapsed).collect::<Vec<_>>());
    }
    NbtTag::Compound(text)
}

// The transcoders below rewrite one component between vanilla's layout and
// azalea's: `to_azalea` picks the direction. `Ok(None)` means the value has
// no representation on the other side.

/// A vanilla `ByteBufCodecs.holder` (id + 1, or 0 and an inline value) where
/// azalea stores a plain registry id; an inline value has no azalea form.
fn transcode_holder_id(
    r: &mut Reader,
    out: &mut Vec<u8>,
    to_azalea: bool,
) -> DecodeResult<Option<()>> {
    let id = r.varint()?;
    let id = if to_azalea {
        let Some(id) = id.checked_sub(1) else {
            return Ok(None);
        };
        id
    } else {
        id + 1
    };
    write_varint(out, id);
    Ok(Some(()))
}

/// Vanilla `EquipmentSlot.id` against azalea's ordinals.
const EQUIPMENT_SLOT_IDS: [u32; 8] = [0, 5, 1, 2, 3, 4, 6, 7];

/// Equippable.java:48: the slot id and both sounds diverge.
fn transcode_equippable(r: &mut Reader, to_azalea: bool) -> DecodeResult<Option<Vec<u8>>> {
    let mut out = Vec::new();
    let slot = r.varint()?;
    let slot = if to_azalea {
        // ByIdMap.OutOfBoundsStrategy.ZERO
        Some(
            EQUIPMENT_SLOT_IDS
                .iter()
                .position(|&id| id == slot)
                .unwrap_or(0),
        )
    } else {
        EQUIPMENT_SLOT_IDS.get(slot as usize).map(|&id| id as usize)
    };
    let Some(slot) = slot else { return Ok(None) };
    write_varint(&mut out, slot as u32);
    if transcode_holder_id(r, &mut out, to_azalea)?.is_none() {
        return Ok(None);
    }
    // asset id, camera overlay, allowed entities, then five flags.
    let start = r.pos();
    for _ in 0..2 {
        if r.bool()? {
            r.identifier()?;
        }
    }
    if r.bool()? {
        ItemCodec::native().skip(r, &Shape::HolderSet)?;
    }
    r.bytes(5)?;
    out.extend_from_slice(r.since(start));
    if transcode_holder_id(r, &mut out, to_azalea)?.is_none() {
        return Ok(None);
    }
    Ok(Some(out))
}

/// How many `ItemUseAnimation`s there are; any other id is the first.
const USE_ANIMATIONS: u32 = 12;

/// Consumable.java:49: its own sound is a holder on both sides; the effects'
/// sounds diverge.
fn transcode_consumable(r: &mut Reader, to_azalea: bool) -> DecodeResult<Option<Vec<u8>>> {
    let mut out = r.bytes(4)?.to_vec(); // seconds
    let animation = r.varint()?;
    write_varint(
        &mut out,
        if animation < USE_ANIMATIONS {
            animation
        } else {
            0
        },
    );
    let start = r.pos();
    ItemCodec::native().skip(r, &item::SOUND)?;
    r.bool()?;
    out.extend_from_slice(r.since(start));
    let Some(effects) = transcode_effects(r, to_azalea)? else {
        return Ok(None);
    };
    out.extend(effects);
    Ok(Some(out))
}

/// A list of `ConsumeEffect`s; only `play_sound`'s sound diverges.
fn transcode_effects(r: &mut Reader, to_azalea: bool) -> DecodeResult<Option<Vec<u8>>> {
    let codec = ItemCodec::native();
    let registries = codec.registries();
    let mut out = Vec::new();
    let n = r.len(usize::MAX)?;
    write_varint(&mut out, n as u32);
    for _ in 0..n {
        let start = r.pos();
        let kind = r.varint()?;
        match registries.name_of(ClientRegistry::ConsumeEffectType, kind) {
            Some("apply_effects") => {
                for _ in 0..r.len(usize::MAX)? {
                    codec.skip(r, &item::MOB_EFFECT_INSTANCE)?;
                }
                r.f32()?;
            }
            Some("remove_effects") => codec.skip(r, &Shape::HolderSet)?,
            Some("clear_all_effects") => {}
            Some("teleport_randomly") => {
                r.f32()?;
            }
            Some("play_sound") => {
                out.extend_from_slice(r.since(start));
                if transcode_holder_id(r, &mut out, to_azalea)?.is_none() {
                    return Ok(None);
                }
                continue;
            }
            _ => return Ok(None),
        }
        out.extend_from_slice(r.since(start));
    }
    Ok(Some(out))
}

/// ArmorTrim.java:38: material and pattern are holders in vanilla, plain
/// registry ids in azalea.
fn transcode_trim(r: &mut Reader, to_azalea: bool) -> DecodeResult<Option<Vec<u8>>> {
    let mut out = Vec::new();
    for _ in 0..2 {
        if transcode_holder_id(r, &mut out, to_azalea)?.is_none() {
            return Ok(None);
        }
    }
    Ok(Some(out))
}

/// BannerPatternLayers.java: each layer's pattern is a holder in vanilla, a
/// plain registry id in azalea; an inline pattern drops the component.
fn transcode_banner_patterns(r: &mut Reader, to_azalea: bool) -> DecodeResult<Option<Vec<u8>>> {
    let mut out = Vec::new();
    let count = r.varint()?;
    write_varint(&mut out, count);
    for _ in 0..count {
        if transcode_holder_id(r, &mut out, to_azalea)?.is_none() {
            return Ok(None);
        }
        let color = r.varint()?;
        write_varint(&mut out, color);
    }
    Ok(Some(out))
}

/// `AdventureModePredicate`'s block predicates: a property's matcher is
/// told apart by a bool that is true for an exact value, where azalea counts
/// the exact kind as 0, and azalea has no `DataComponentMatchers`, which
/// nothing asks a block in the world about.
fn transcode_block_predicates(r: &mut Reader, to_azalea: bool) -> DecodeResult<Vec<u8>> {
    let mut out = Vec::new();
    let count = r.varint()?;
    write_varint(&mut out, count);
    for _ in 0..count {
        let start = r.pos();
        if r.bool()? {
            match r.varint()? {
                0 => {
                    r.identifier()?;
                }
                n => {
                    for _ in 1..n {
                        r.varint()?;
                    }
                }
            }
        }
        let properties = if r.bool()? { r.varint()? } else { 0 };
        out.extend_from_slice(r.since(start));
        for _ in 0..properties {
            let start = r.pos();
            r.utf(usize::from(u16::MAX))?;
            out.extend_from_slice(r.since(start));
            let first = r.bool()?;
            out.push(u8::from(!first));
            let start = r.pos();
            if first == to_azalea {
                r.utf(usize::from(u16::MAX))?;
            } else {
                for _ in 0..2 {
                    if r.bool()? {
                        r.utf(usize::from(u16::MAX))?;
                    }
                }
            }
            out.extend_from_slice(r.since(start));
        }
        let start = r.pos();
        if r.bool()? {
            r.nbt()?;
        }
        out.extend_from_slice(r.since(start));
        if to_azalea {
            for _ in 0..r.varint()? {
                let id = r.varint()?;
                ItemCodec::native().read_component(r, id)?;
            }
            for _ in 0..r.varint()? {
                r.bool()?;
                r.varint()?;
                r.nbt()?;
            }
        } else {
            out.extend([0, 0]);
        }
    }
    Ok(out)
}

/// The recipes a knowledge book teaches: a list of names, which vanilla only
/// has a saved form for and so writes as NBT.
fn transcode_recipes(r: &mut Reader, to_azalea: bool) -> DecodeResult<Option<Vec<u8>>> {
    use simdnbt::owned::{NbtList, NbtTag};
    let mut out = Vec::new();
    if to_azalea {
        let start = r.pos();
        r.nbt()?;
        let Ok(tag) = simdnbt::owned::read_tag(&mut Cursor::new(r.since(start))) else {
            return Ok(None);
        };
        let names = match tag {
            NbtTag::List(NbtList::Empty) => Vec::new(),
            NbtTag::List(NbtList::String(names)) => names,
            _ => return Ok(None),
        };
        write_varint(&mut out, names.len() as u32);
        for name in names {
            let name = name.to_str();
            write_varint(&mut out, name.len() as u32);
            out.extend_from_slice(name.as_bytes());
        }
        return Ok(Some(out));
    }
    let names = r.list(usize::MAX, |r| Ok(r.identifier()?.to_string()))?;
    let list = if names.is_empty() {
        NbtList::Empty
    } else {
        NbtList::String(names.into_iter().map(Into::into).collect())
    };
    NbtTag::List(list).write(&mut out);
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use azalea_inventory::components::{CanBreak, Damage, Equippable, Trim};

    use super::*;

    fn component(name: &str) -> u32 {
        ItemCodec::native()
            .registries()
            .id_of(ClientRegistry::DataComponentType, name)
            .unwrap()
    }

    fn var(buf: &mut Vec<u8>, v: u32) {
        write_varint(buf, v);
    }

    /// A vanilla optional stack of `count` `item` with one component.
    fn stack_with(item: ItemKind, name: &str, value: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        var(&mut buf, 1);
        var(&mut buf, item.to_u32());
        var(&mut buf, 1);
        var(&mut buf, 0);
        var(&mut buf, component(name));
        buf.extend(value);
        buf
    }

    fn decode(bytes: &[u8]) -> ItemStack {
        let mut r = Reader::new(bytes);
        let stack = ItemCodec::native().read_stack(&mut r).unwrap();
        r.ensure_eof().unwrap();
        stack.map_or(ItemStack::Empty, |stack| to_azalea(&stack))
    }

    /// A server's of the native version.
    fn native() -> WireItems {
        WireItems::for_protocol(NATIVE.protocol)
    }

    /// One bread x2 as a vanilla `ItemStackTemplate`.
    const BREAD_TEMPLATE: [u8; 5] = [0xD5, 0x07, 0x02, 0x00, 0x00];

    #[test]
    fn bundle_entries_are_item_then_count() {
        assert_eq!(ItemKind::Bread.to_u32(), 981);
        let mut value = vec![1];
        value.extend(BREAD_TEMPLATE);
        let stack = decode(&stack_with(ItemKind::Bundle, "bundle_contents", &value));
        let contents = stack.get_component::<BundleContents>().unwrap();
        let entry = contents.items[0].as_present().unwrap();
        assert_eq!((entry.kind, entry.count), (ItemKind::Bread, 2));
    }

    #[test]
    fn creative_slots_go_out_delimited_in_vanilla_layout() {
        let bread = vec![ItemStack::new(ItemKind::Bread, 2)];
        let bundle = ItemStack::new(ItemKind::Bundle, 1).with_component(BundleContents::new(bread));
        let frame = native().creative_slot_frame(36, &bundle);
        let mut expected = Vec::new();
        var(
            &mut expected,
            pomme_protocol::wire::game_serverbound_id("set_creative_mode_slot"),
        );
        expected.extend(36i16.to_be_bytes());
        var(&mut expected, 1);
        var(&mut expected, ItemKind::Bundle.to_u32());
        var(&mut expected, 1);
        var(&mut expected, 0);
        var(&mut expected, component("bundle_contents"));
        var(&mut expected, 1 + BREAD_TEMPLATE.len() as u32);
        expected.push(1);
        expected.extend(BREAD_TEMPLATE);
        assert_eq!(frame, expected);
    }

    #[test]
    fn equippable_slot_ids_and_sounds_round_trip() {
        let mut value = Vec::new();
        var(&mut value, 5); // vanilla offhand id
        var(&mut value, 12); // sound holder: id 11
        value.extend([0, 0, 0]); // no asset, overlay or entity set
        value.extend([1, 1, 1, 0, 0]);
        var(&mut value, 13); // shearing sound holder: id 12
        let stack = decode(&stack_with(ItemKind::Elytra, "equippable", &value));
        let equippable = stack.get_component::<Equippable>().unwrap();
        assert_eq!(
            equippable.slot,
            azalea_inventory::components::EquipmentSlot::Offhand
        );
        assert_eq!(equippable.equip_sound.to_u32(), 11);

        assert_eq!(
            &*native().wire(&stack).unwrap().patch.added[0].1,
            &value[..]
        );
    }

    #[test]
    fn trim_references_transcode_and_inline_values_drop() {
        let stack = decode(&stack_with(ItemKind::DiamondChestplate, "trim", &[3, 2]));
        let trim = stack.get_component::<Trim>().unwrap();
        assert_eq!((trim.material.to_u32(), trim.pattern.to_u32()), (2, 1));
        assert_eq!(&*native().wire(&stack).unwrap().patch.added[0].1, &[3, 2]);

        // An inline pattern: asset id, an NBT text description, decal flag.
        let mut inline = vec![3, 0];
        inline.extend([1, b'x', 8, 0, 1, b'y', 0]);
        let stack = decode(&stack_with(ItemKind::DiamondChestplate, "trim", &inline));
        assert!(stack.get_component::<Trim>().is_none());
    }

    #[test]
    fn unrepresentable_components_drop_without_losing_the_stack() {
        let mut bytes = Vec::new();
        var(&mut bytes, 1);
        var(&mut bytes, ItemKind::DiamondPickaxe.to_u32());
        var(&mut bytes, 2);
        var(&mut bytes, 0);
        var(&mut bytes, component("lock"));
        bytes.extend([10, 0]); // an empty compound
        var(&mut bytes, component("damage"));
        var(&mut bytes, 7);
        let stack = decode(&bytes);
        let data = stack.as_present().unwrap();
        assert_eq!(data.component_patch.get::<Damage>().unwrap().amount, 7);
        assert!(!data.component_patch.has_kind(DataComponentKind::Lock));
    }

    /// Client-side changes to a stack the server sent: what it changed goes
    /// out as it is now, the rest as it came.
    #[test]
    fn a_changed_stack_keeps_the_rest_as_it_came() {
        let sent = item::ItemStack {
            item: ItemKind::DiamondPickaxe.to_u32(),
            count: 1,
            patch: ComponentPatch {
                added: vec![
                    (component("lock"), [10, 0].into()),
                    (component("damage"), [7].into()),
                ],
                removed: vec![component("tool")],
            },
        };
        let stack = native().stack(sent.clone());
        assert_eq!(native().wire(&stack), Some(sent.clone()));

        let worn = stack.with_component(Damage { amount: 8 });
        let mut expected = sent;
        expected.patch.added[1].1 = [8].into();
        assert_eq!(native().wire(&worn), Some(expected.clone()));

        // As good as new is without the component.
        let mended = worn.with_component(Damage { amount: 0 });
        expected.patch.added.pop();
        assert_eq!(native().wire(&mended), Some(expected));
    }

    /// `HashedStack.STREAM_CODEC` around a click with a custom name, a carried
    /// stack without components and an emptied slot.
    #[test]
    fn a_click_tells_of_every_stack() {
        use azalea_inventory::components::RepairCost;

        let pick = ItemStack::new(ItemKind::DiamondPickaxe, 1);
        let pick = pick.with_component(RepairCost { cost: 7 });
        let click = ContainerClick {
            container_id: 2,
            state_id: 9,
            slot: 36,
            button: 1,
            input: ClickType::Swap,
            changed: &[(4, ItemStack::Empty), (36, pick)],
            carried: &ItemStack::new(ItemKind::Bread, 2),
        };
        for protocol in [773, 774, 776, 777] {
            let items = WireItems::for_protocol(protocol);
            let frame = items.container_click_frame(&click, &RegistryHolder::default());
            let table = RegistryTable::for_protocol(protocol).unwrap();
            let id = |registry, name| table.id_of(registry, name).unwrap();
            let mut expected = Vec::new();
            var(
                &mut expected,
                pomme_protocol::wire::game_serverbound_id("container_click"),
            );
            expected.extend([2, 9, 0, 36, 1, 2, 2]);
            expected.extend([0, 4, 0]);
            expected.extend([0, 36, 1]);
            var(&mut expected, id(ClientRegistry::Item, "diamond_pickaxe"));
            expected.extend([1, 1]);
            var(
                &mut expected,
                id(ClientRegistry::DataComponentType, "repair_cost"),
            );
            expected.extend([0x99, 0x15, 0xC5, 0x6E]); // vanilla's checksum of 7
            expected.push(0);
            expected.push(1);
            var(&mut expected, id(ClientRegistry::Item, "bread"));
            expected.extend([2, 0, 0]);
            assert_eq!(frame, expected, "{protocol}");
        }
    }

    #[test]
    fn block_predicates_survive_both_ways() {
        let mut value = Vec::new();
        var(&mut value, 1);
        value.push(1); // blocks: one of them
        var(&mut value, 2);
        var(&mut value, 1);
        value.push(1); // properties: lit=true, age from 1
        var(&mut value, 2);
        value.extend([3, b'l', b'i', b't', 1, 4, b't', b'r', b'u', b'e']);
        value.extend([3, b'a', b'g', b'e', 0, 1, 1, b'1', 0]);
        value.push(0); // no nbt
        value.extend([0, 0]); // no component matchers
        let stack = decode(&stack_with(ItemKind::DiamondPickaxe, "can_break", &value));
        let can_break = stack.get_component::<CanBreak>().unwrap();
        let properties = can_break.predicate.predicates[0]
            .properties
            .as_ref()
            .unwrap();
        assert_eq!(properties.len(), 2);
        assert_eq!(
            &*native().wire(&stack).unwrap().patch.added[0].1,
            &value[..]
        );
    }

    #[test]
    fn a_knowledge_book_keeps_its_recipes() {
        use azalea_inventory::components::Recipes;

        let mut value = vec![9, 8, 0, 0, 0, 1, 0, 15];
        value.extend(b"minecraft:stick");
        let stack = decode(&stack_with(ItemKind::KnowledgeBook, "recipes", &value));
        let recipes = stack.get_component::<Recipes>().unwrap();
        assert_eq!(recipes.recipes[0].to_string(), "minecraft:stick");
        assert_eq!(
            &*native().wire(&stack).unwrap().patch.added[0].1,
            &value[..]
        );
    }

    #[test]
    fn container_set_content_decodes() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut payload = Vec::new();
        var(&mut payload, 1); // container id
        var(&mut payload, 9); // state id
        var(&mut payload, 2);
        payload.push(0); // empty slot
        let mut value = vec![1];
        value.extend(BREAD_TEMPLATE);
        payload.extend(stack_with(ItemKind::Bundle, "bundle_contents", &value));
        payload.push(0); // empty carried item
        let id = PacketTable::native()
            .id(Phase::Game, Direction::Clientbound, "container_set_content")
            .unwrap();
        let handle = |payload: &[u8]| {
            crate::net::container_wire::handle_raw_container_packet(id, payload, &tx).unwrap()
        };
        handle(&payload).unwrap();
        let crate::net::NetworkEvent::ContainerContent {
            container_id,
            items,
            carried,
            state_id,
        } = rx.try_recv().unwrap()
        else {
            panic!("wrong event");
        };
        assert_eq!((container_id, state_id), (1, 9));
        assert!(items[0].is_empty() && carried.is_empty());
        assert_eq!(items[1].kind(), ItemKind::Bundle);

        payload.push(0xEE);
        assert!(handle(&payload).is_err());
    }
}
