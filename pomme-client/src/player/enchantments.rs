//! What the client goes by of the server's enchantments when it works out an
//! anvil's or a grindstone's result (`Enchantment.EnchantmentDefinition`),
//! and the tags they are in.

use std::collections::HashMap;

use azalea_core::registry_holder::RegistryHolder;
use azalea_inventory::ItemStackData;
use azalea_registry::data::Enchantment;
use azalea_registry::identifier::Identifier;
use azalea_registry::{DataRegistry, Registry};
use simdnbt::owned::NbtCompound;

use crate::recipe::ItemTags;

/// Where the elements of the enchantment registry are kept as they came;
/// azalea's own type for them holds their effects only.
pub const RAW_ENCHANTMENTS: &str = "pomme:enchantment";

/// `EnchantmentTags.CURSE`.
const CURSES: &str = "minecraft:curse";

/// The enchantments of the server, by protocol id.
#[derive(Clone, Debug, Default)]
pub struct EnchantmentRules {
    definitions: Vec<Definition>,
    tags: HashMap<String, Vec<usize>>,
}

#[derive(Clone, Debug, Default)]
struct Definition {
    name: String,
    max_level: i32,
    anvil_cost: i32,
    /// The items it can go on.
    supported: Vec<String>,
    /// The enchantments it doesn't go with.
    exclusive: Vec<String>,
    /// It holds what is worn (`prevent_armor_change`).
    binds: bool,
}

impl EnchantmentRules {
    /// Takes the definitions of the registry the server filled.
    pub fn set_registry(&mut self, registries: &RegistryHolder) {
        let raw = registries.extra.get(&Identifier::new(RAW_ENCHANTMENTS));
        self.definitions = raw
            .iter()
            .flat_map(|registry| &registry.map)
            .map(|(name, data)| Definition {
                name: name.to_string(),
                max_level: data.int("max_level").unwrap_or(1),
                anvil_cost: data.int("anvil_cost").unwrap_or(0),
                supported: names(data, "supported_items"),
                exclusive: names(data, "exclusive_set"),
                binds: data
                    .compound("effects")
                    .is_some_and(|effects| effects.contains("minecraft:prevent_armor_change")),
            })
            .collect();
    }

    /// Takes the enchantment tags of an `update_tags`.
    pub fn set_tags(&mut self, tags: HashMap<String, Vec<usize>>) {
        self.tags = tags;
    }

    fn definition(&self, id: u32) -> Option<&Definition> {
        self.definitions.get(id as usize)
    }

    fn has_tag(&self, id: u32, tag: &str) -> bool {
        self.tags
            .get(tag)
            .is_some_and(|ids| ids.contains(&(id as usize)))
    }

    pub fn is_curse(&self, enchantment: Enchantment) -> bool {
        self.has_tag(enchantment.protocol_id(), CURSES)
    }

    /// Whether the enchantment has the `prevent_armor_change` effect.
    pub fn binds(&self, id: u32) -> bool {
        self.definition(id).is_some_and(|d| d.binds)
    }

    pub fn max_level(&self, enchantment: Enchantment) -> i32 {
        self.definition(enchantment.protocol_id())
            .map_or(1, |d| d.max_level)
    }

    pub fn anvil_cost(&self, enchantment: Enchantment) -> i32 {
        self.definition(enchantment.protocol_id())
            .map_or(0, |d| d.anvil_cost)
    }

    /// `Enchantment.canEnchant`.
    pub fn supports(
        &self,
        enchantment: Enchantment,
        stack: &ItemStackData,
        tags: &ItemTags,
    ) -> bool {
        let Some(definition) = self.definition(enchantment.protocol_id()) else {
            return false;
        };
        let id = stack.kind.to_u32();
        definition
            .supported
            .iter()
            .any(|name| match name.strip_prefix('#') {
                Some(tag) => tags.get(tag).is_some_and(|items| items.contains(&id)),
                None => *name == stack.kind.to_string(),
            })
    }

    /// `Enchantment.areCompatible` for two that aren't the same.
    pub fn are_compatible(&self, a: Enchantment, b: Enchantment) -> bool {
        let excludes = |a: u32, b: u32| {
            let (Some(a), Some(definition)) = (self.definition(a), self.definition(b)) else {
                return false;
            };
            a.exclusive.iter().any(|name| match name.strip_prefix('#') {
                Some(tag) => self.has_tag(b, tag),
                None => *name == definition.name,
            })
        };
        let (a, b) = (a.protocol_id(), b.protocol_id());
        !excludes(a, b) && !excludes(b, a)
    }
}

/// The names of a `HolderSet`: a tag's after a `#`, one element's or a
/// list's.
fn names(data: &NbtCompound, key: &str) -> Vec<String> {
    let full = |name: &str| match name.strip_prefix('#') {
        Some(tag) => format!("#{}", Identifier::new(tag)),
        None => Identifier::new(name).to_string(),
    };
    if let Some(name) = data.string(key) {
        return vec![full(&name.to_str())];
    }
    data.list(key)
        .and_then(|list| list.strings())
        .map(|names| names.iter().map(|name| full(&name.to_str())).collect())
        .unwrap_or_default()
}
