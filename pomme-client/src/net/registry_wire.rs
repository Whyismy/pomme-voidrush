//! `registry_data`, what the server fills its data-driven registries with.
//!
//! An element is known by its place in its registry, so none may be left out.
//! azalea's own reader takes every element for a compound, which 26.3's block
//! transformers aren't, and its registries drop an enchantment with an effect
//! it can't read, which moves every one after it.

use std::io::Cursor;

use azalea_core::registry_holder::RegistryHolder;
use azalea_core::registry_holder::enchantment::EnchantmentData;
use azalea_protocol::packets::config::ClientboundConfigPacket;
use azalea_protocol::packets::config::c_registry_data::ClientboundRegistryData;
use azalea_protocol::read::{ReadPacketError, deserialize_packet};
use azalea_registry::identifier::Identifier;
use pomme_protocol::codec::Reader;
use pomme_protocol::{Direction, PacketTable, Phase};
use simdnbt::Deserialize;
use simdnbt::owned::{NbtCompound, NbtTag};

use crate::player::enchantments::RAW_ENCHANTMENTS;

/// The elements of a registry, in order; without data where a pack both sides
/// have holds it.
pub type Entries = Vec<(Identifier, Option<NbtCompound>)>;

/// A configuration frame in the native version's layout.
pub fn read_config(frame: &[u8]) -> Result<ClientboundConfigPacket, Box<ReadPacketError>> {
    match read_registry_data(frame) {
        Some(data) => Ok(ClientboundConfigPacket::RegistryData(data)),
        // Another packet, or one azalea says what's wrong with.
        None => deserialize_packet(&mut Cursor::new(frame)),
    }
}

/// `ClientboundRegistryDataPacket.STREAM_CODEC`. `None` for any other packet
/// and for a malformed one.
fn read_registry_data(frame: &[u8]) -> Option<ClientboundRegistryData> {
    let mut r = Reader::new(frame);
    let id = r.varint().ok()?;
    let name = PacketTable::native().name_of(Phase::Configuration, Direction::Clientbound, id)?;
    if name != "registry_data" {
        return None;
    }
    let registry_id = Identifier::new(r.identifier().ok()?);
    let entries = r.list(usize::MAX, |r| {
        let name = Identifier::new(r.identifier()?);
        let data = r.optional(|r| {
            let nbt = r.nbt()?;
            element(nbt).ok_or_else(|| r.error("bad NBT"))
        })?;
        Ok((name, data))
    });
    let entries = entries.ok()?;
    r.ensure_eof().ok()?;
    Some(ClientboundRegistryData {
        registry_id,
        entries,
    })
}

/// An element's data as a compound. One that isn't is wrapped the way
/// `NbtOps` wraps the elements of a mixed list.
fn element(nbt: &[u8]) -> Option<NbtCompound> {
    let tag = simdnbt::owned::read_tag(&mut Cursor::new(nbt)).ok()?;
    Some(match tag {
        NbtTag::Compound(compound) => compound,
        other => NbtCompound::from_values(vec![("".into(), other)]),
    })
}

/// Adds the elements of `registry`, each in its place.
pub fn append(registries: &mut RegistryHolder, registry: Identifier, mut entries: Entries) {
    if registry.to_string() == "minecraft:enchantment" {
        registries.append(RAW_ENCHANTMENTS.into(), entries.clone());
        for (name, data) in &mut entries {
            if let Some(data) = data {
                drop_unknown_effects(name, data);
            }
        }
    }
    registries.append(registry, entries);
}

/// Takes away the effects of an enchantment azalea can't read. Nothing in the
/// client goes by them.
fn drop_unknown_effects(name: &Identifier, enchantment: &mut NbtCompound) {
    let reads = |effects: &NbtCompound| {
        let effects = NbtTag::Compound(effects.clone());
        let mut bytes = Vec::new();
        NbtCompound::from_values(vec![("effects".into(), effects)]).write(&mut bytes);
        simdnbt::borrow::read_compound(&mut Cursor::new(&bytes[..]))
            .is_ok_and(|data| EnchantmentData::from_compound((&data).into()).is_ok())
    };
    let Some(effects) = enchantment.compound("effects") else {
        return;
    };
    if reads(effects) {
        return;
    }
    let known = effects.iter().filter_map(|(kind, effect)| {
        let one = NbtCompound::from_values(vec![(kind.into(), effect.clone())]);
        if reads(&one) {
            return Some((kind.into(), effect.clone()));
        }
        tracing::debug!("leaving out {name}'s effect {}", kind.to_str());
        None
    });
    let known = NbtCompound::from_values(known.collect());
    enchantment.remove("effects");
    enchantment.insert("effects", NbtTag::Compound(known));
}

#[cfg(test)]
mod tests {
    use pomme_protocol::wire::{write_utf, write_varint};
    use simdnbt::owned::NbtList;

    use super::*;

    fn compound(values: Vec<(&str, NbtTag)>) -> NbtCompound {
        let values = values.into_iter().map(|(key, tag)| (key.into(), tag));
        NbtCompound::from_values(values.collect())
    }

    fn frame(registry: &str, elements: &[(&str, Option<NbtTag>)]) -> Vec<u8> {
        let id = PacketTable::native()
            .id(
                Phase::Configuration,
                Direction::Clientbound,
                "registry_data",
            )
            .unwrap();
        let mut frame = Vec::new();
        write_varint(&mut frame, id);
        write_utf(&mut frame, registry);
        write_varint(&mut frame, elements.len() as u32);
        for (name, data) in elements {
            write_utf(&mut frame, name);
            frame.push(u8::from(data.is_some()));
            if let Some(tag) = data {
                tag.write(&mut frame);
            }
        }
        frame
    }

    fn registries(registry: &str, elements: &[(&str, Option<NbtTag>)]) -> RegistryHolder {
        let packet = read_config(&frame(registry, elements)).unwrap();
        let ClientboundConfigPacket::RegistryData(p) = packet else {
            panic!("wrong packet");
        };
        let mut holder = RegistryHolder::default();
        append(&mut holder, p.registry_id, p.entries);
        holder
    }

    #[test]
    fn an_element_can_be_any_tag() {
        let list = NbtTag::List(NbtList::String(vec!["a".into(), "b".into()]));
        let block = compound(vec![("blocks", NbtTag::String("#minecraft:logs".into()))]);
        let elements = [
            ("minecraft:strip", Some(list.clone())),
            ("minecraft:till", Some(NbtTag::Compound(block.clone()))),
            ("minecraft:known", None),
        ];
        let packet = read_config(&frame("minecraft:block_transformer", &elements)).unwrap();
        let ClientboundConfigPacket::RegistryData(p) = packet else {
            panic!("wrong packet");
        };
        assert_eq!(p.registry_id.to_string(), "minecraft:block_transformer");
        assert_eq!(p.entries[0].1, Some(compound(vec![("", list)])));
        assert_eq!(p.entries[1].1, Some(block));
        assert_eq!(p.entries[2].1, None);

        let holder = registries("minecraft:block_transformer", &elements[..2]);
        let name = |id| {
            holder
                .protocol_id_to_identifier(Identifier::new("minecraft:block_transformer"), id)
                .map(ToString::to_string)
        };
        assert_eq!(name(1).as_deref(), Some("minecraft:till"));
    }

    #[test]
    fn an_enchantment_with_unknown_effects_keeps_its_place() {
        let effects = compound(vec![
            ("minecraft:prevent_armor_change", {
                NbtTag::Compound(NbtCompound::new())
            }),
            ("minecraft:new_in_some_version", NbtTag::Int(1)),
        ]);
        let odd = compound(vec![("effects", NbtTag::Compound(effects))]);
        let plain = NbtTag::Compound(compound(vec![("max_level", NbtTag::Int(1))]));
        let holder = registries(
            "minecraft:enchantment",
            &[
                ("server:odd", Some(NbtTag::Compound(odd))),
                ("minecraft:mending", Some(plain)),
            ],
        );
        let names: Vec<_> = holder
            .enchantment
            .map
            .keys()
            .map(|k| k.to_string())
            .collect();
        assert_eq!(names, ["server:odd", "minecraft:mending"]);
    }

    #[test]
    fn other_packets_are_azaleas() {
        let id = PacketTable::native()
            .id(
                Phase::Configuration,
                Direction::Clientbound,
                "finish_configuration",
            )
            .unwrap();
        let packet = read_config(&[id as u8]).unwrap();
        assert!(matches!(
            packet,
            ClientboundConfigPacket::FinishConfiguration(_)
        ));
        // A cut-off one is an error, not a registry with fewer elements.
        let whole = frame("minecraft:wolf_variant", &[("minecraft:pale", None)]);
        assert!(read_config(&whole[..whole.len() - 1]).is_err());
    }
}
