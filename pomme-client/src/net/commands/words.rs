//! The names a command can have: what is in the registries, and what their
//! tags hold.

use std::collections::HashMap;
use std::sync::Arc;

use azalea_protocol::common::tags::TagMap;
use azalea_registry::identifier::Identifier;
use pomme_protocol::registries::RegistryTable;

/// The oldest version with a list of every registry.
const OLDEST_LISTED: i32 = 774;

const BLOCK: &str = "minecraft:block";

/// A block's properties with their values, and whether it has a block entity.
pub struct BlockWords {
    pub properties: Vec<(String, Vec<String>)>,
    pub has_entity: bool,
}

pub struct Tag {
    pub id: String,
    /// What it holds, by the server's numbers.
    pub entries: Vec<u32>,
}

/// What every server of a version has names for.
#[derive(Default)]
pub struct FixedWords {
    /// The entries of the registries the client comes with, in their order.
    pub registries: HashMap<String, Vec<String>>,
    pub blocks: HashMap<String, BlockWords>,
}

impl FixedWords {
    pub fn of(protocol: i32) -> Self {
        let id = |name: &String| {
            if name.contains(':') {
                name.clone()
            } else {
                format!("minecraft:{name}")
            }
        };
        let mut registries = HashMap::new();
        // An older version has what 1.21.11 has where nothing else is known.
        for protocol in [protocol.max(OLDEST_LISTED), protocol] {
            let table = RegistryTable::for_protocol(protocol);
            for (key, names) in table.unwrap_or_else(RegistryTable::native).every() {
                registries.insert(format!("minecraft:{key}"), names.iter().map(id).collect());
            }
        }
        let mut order = Vec::new();
        let mut blocks = HashMap::new();
        for listed in crate::world::block::listing(protocol) {
            let name = id(&listed.name);
            order.push(name.clone());
            let words = BlockWords {
                properties: listed.properties,
                has_entity: listed.has_entity,
            };
            blocks.insert(name, words);
        }
        registries.insert(BLOCK.to_owned(), order);
        Self { registries, blocks }
    }
}

/// What a server says its registries and their tags hold.
#[derive(Default)]
pub struct SentWords {
    registries: HashMap<String, Vec<String>>,
    tags: HashMap<String, Arc<[Tag]>>,
}

impl SentWords {
    /// More entries of `registry`, which follow those it has.
    pub fn add_entries<'a>(
        &mut self,
        registry: &Identifier,
        entries: impl IntoIterator<Item = &'a Identifier>,
    ) {
        let known = self.registries.entry(registry.to_string()).or_default();
        known.extend(entries.into_iter().map(Identifier::to_string));
    }

    /// The tags of some registries, in place of those sent for them before.
    pub fn add_tags(&mut self, tags: &TagMap) {
        for (registry, tags) in &tags.0 {
            let tags = tags.iter().map(|tag| Tag {
                id: tag.name.to_string(),
                entries: tag.elements.iter().map(|&id| id as u32).collect(),
            });
            self.tags.insert(registry.to_string(), tags.collect());
        }
    }

    /// The names there are once these were sent to a client that had `old`
    /// ones. A server that sends no registries leaves it those.
    pub fn after(self, old: &Words) -> Words {
        let mut words = old.clone();
        if !self.registries.is_empty() {
            let is_kept = |registry: &String| !self.registries.contains_key(registry);
            words.tags.retain(|registry, _| is_kept(registry));
            words.synchronized = Arc::new(self.registries);
        }
        words.tags.extend(self.tags);
        words
    }
}

/// The names the client knows of, all of them with their namespaces.
#[derive(Clone, Default)]
pub struct Words {
    pub protocol: i32,
    fixed: Arc<FixedWords>,
    /// The registries the server sent.
    synchronized: Arc<HashMap<String, Vec<String>>>,
    tags: HashMap<String, Arc<[Tag]>>,
}

impl Words {
    /// The names there are before the server sent any.
    pub fn new(protocol: i32, fixed: FixedWords) -> Self {
        Self {
            protocol,
            fixed: Arc::new(fixed),
            ..Self::default()
        }
    }

    /// The entries of `registry`, if the client has it.
    pub(super) fn entries(&self, registry: &str) -> Option<&[String]> {
        let sent = self.synchronized.get(registry);
        sent.or_else(|| self.fixed.registries.get(registry))
            .map(Vec::as_slice)
    }

    pub(super) fn has(&self, registry: &str, id: &str) -> bool {
        self.entries(registry)
            .is_some_and(|ids| ids.iter().any(|known| known == id))
    }

    pub(super) fn tags(&self, registry: &str) -> &[Tag] {
        self.tags.get(registry).map_or(&[], |tags| tags)
    }

    pub(super) fn has_tag(&self, registry: &str, id: &str) -> bool {
        self.tags(registry).iter().any(|tag| tag.id == id)
    }

    pub(super) fn block(&self, id: &str) -> Option<&BlockWords> {
        self.fixed.blocks.get(id)
    }

    /// The blocks a tag holds.
    pub(super) fn tagged_blocks(&self, tag: &str) -> Vec<&BlockWords> {
        let ids = self.entries(BLOCK).unwrap_or_default();
        let tag = self.tags(BLOCK).iter().find(|known| known.id == tag);
        tag.iter()
            .flat_map(|tag| &tag.entries)
            .filter_map(|&entry| self.block(ids.get(entry as usize)?))
            .collect()
    }
}
