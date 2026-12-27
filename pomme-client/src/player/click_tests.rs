//! Right clicks recorded on the real 1.21.11 client, one per line, held
//! against `use_block` and `use_item`.
//!
//! `T <kind> <tag> <names>` lines give the tags the rules ask for. A case is
//! `B|U main off hand mode extra food light x,y,z yaw,pitch hit entity scene
//! = result use-ticks screen changes inventory cooldown`: `B` clicks a block,
//! `U` uses the item alone; blocks are `x,y,z:state` round [`BASE`], and every
//! other cell is air. `mode` is the game mode's letter and flags (`s`neaking,
//! `o`perator, on cooldown `k`, `w`et, `g`liding, `extra` is `e`quipped, `n`
//! three of each held item). The inventory after it is `slot:item*count`.
//!
//! `POMME_CLICK_ORACLE=<file or folder>` runs a full dump instead of the
//! sample, and prints what differs.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::Arc;

use azalea_block::BlockState;
use azalea_inventory::components::{
    AdventureModePredicate, BannerPatternLayer, BannerPatterns, BlockEntityData, BlockPredicate,
    BlockState as BlockStateProperties, BlocksAttacks, CanPlaceOn, ChargedProjectiles, Consumable,
    Damage, DyedColor, Enchantments, EquipmentSlot, Equippable, Food, Instrument, JukeboxPlayable,
    KineticWeapon, MaxDamage, MaxStackSize, PotionContents, Recipes, Unbreakable,
};
use azalea_inventory::{ItemStack, ItemStackData};
use azalea_registry::builtin::{BlockEntityKind, BlockKind, EntityKind, ItemKind, Potion};
use azalea_registry::{HolderSet, Registry};
use glam::DVec3;

use super::block_use::{BlockClick, Clicker, NearEntity, component, use_block};
use super::entity_use::UseResult;
use super::interaction::{BlockHitResult, Worn};
use super::inventory::{
    ARMOR_EQUIPMENT, Inventory, item_resource_name, menu_slot_for_inventory_index,
};
use super::item_use::{ItemClick, use_item};
use crate::entity::components::LookDirection;
use crate::physics::aabb::Aabb;
use crate::position::BlockPos;
use crate::recipe::ItemTags;
use crate::world::block::model::Direction;
use crate::world::block::{BlockStateTable, BlockTags, block_tags_for_test};
use crate::world::chunk::{ChunkLightData, ChunkStore};
use crate::world::light::DataLayer;

/// Protocol of 1.21.11, whose state ids the cases have.
const PROTOCOL: i32 = 774;

const BASE: BlockPos = BlockPos { x: 8, y: 104, z: 8 };

type Blocks = Vec<(BlockPos, BlockState)>;

struct Oracle {
    table: BlockStateTable,
    block_tags: BlockTags,
    item_tags: ItemTags,
    campfire_inputs: HashSet<u32>,
    chunks: ChunkStore,
    stacks: HashMap<String, ItemStackData>,
}

fn item(name: &str) -> ItemKind {
    format!("minecraft:{name}")
        .parse()
        .unwrap_or_else(|_| panic!("no item {name}"))
}

/// An item with its variants, as `sword+worn+binding`.
fn stack(token: &str) -> ItemStackData {
    let (name, variants) = token.split_once('+').unwrap_or((token, ""));
    let kind = item(name);
    let mut stack = ItemStack::new(kind, 1);
    let max_damage =
        || component::<MaxDamage>(&ItemStackData::new(kind, 1)).map_or(0, |m| m.amount);
    let enchanted = |id: u32| Enchantments {
        levels: HashMap::from([(azalea_registry::data::Enchantment::from_u32(id).unwrap(), 1)]),
    };
    let head = |swappable: bool| Equippable {
        swappable,
        ..equippable()
    };
    for variant in variants.split('+').filter(|v| !v.is_empty()) {
        stack = match variant {
            "water" => stack.with_component(PotionContents {
                potion: Some(Potion::Water),
                ..PotionContents::new()
            }),
            "charged" => stack.with_component(ChargedProjectiles {
                items: vec![ItemStack::new(ItemKind::Arrow, 1)],
            }),
            "dyed" => stack.with_component(DyedColor { rgb: 255 }),
            "pattern" => stack.with_component(BannerPatterns {
                patterns: vec![BannerPatternLayer {
                    pattern: 0,
                    color: 0,
                }],
            }),
            "worn" => stack.with_component(Damage {
                amount: max_damage() - 1,
            }),
            "worn2" => stack.with_component(Damage {
                amount: max_damage() - 2,
            }),
            "riptide" => stack.with_component(enchanted(0)),
            "binding" => stack.with_component(enchanted(1)),
            "recipes" => stack.with_component(Recipes {
                recipes: vec!["minecraft:furnace".into()],
            }),
            "record" => {
                let mut nbt = simdnbt::owned::NbtCompound::new();
                nbt.insert("RecordItem", simdnbt::owned::NbtCompound::new());
                stack.with_component(BlockEntityData {
                    kind: BlockEntityKind::Jukebox,
                    data: nbt,
                })
            }
            "consumable" => stack.with_component(Consumable {
                consume_seconds: 2.0,
                ..Consumable::new()
            }),
            "instant" => stack.with_component(Consumable {
                consume_seconds: 0.0,
                ..Consumable::new()
            }),
            "food" | "always" => stack.with_component(Food {
                nutrition: 4,
                saturation: 1.0,
                can_always_eat: variant == "always",
            }),
            "equip" => stack.with_component(head(true)),
            "noswap" => stack.with_component(head(false)),
            "horseonly" => stack.with_component(Equippable {
                allowed_entities: Some(HolderSet::Direct {
                    contents: vec![EntityKind::Horse],
                }),
                ..equippable()
            }),
            "blocks" => stack.with_component(BlocksAttacks::new()),
            "disc" => stack.with_component::<JukeboxPlayable>(component(&ItemStackData::new(
                ItemKind::MusicDiscCat,
                1,
            ))),
            "noinstrument" => stack.with_component::<Instrument>(None),
            "noconsume" => stack.with_component::<Consumable>(None),
            "nofood" => stack.with_component::<Food>(None),
            "noequip" => stack.with_component::<Equippable>(None),
            "noblocks" => stack.with_component::<BlocksAttacks>(None),
            "nokinetic" => stack.with_component::<KineticWeapon>(None),
            "unbreakable" => stack.with_component(Unbreakable),
            "canplace=stone" => stack.with_component(CanPlaceOn {
                predicate: AdventureModePredicate {
                    predicates: vec![BlockPredicate {
                        blocks: Some(HolderSet::Direct {
                            contents: vec![BlockKind::Stone],
                        }),
                        properties: None,
                        nbt: None,
                    }],
                },
            }),
            _ => {
                let properties = variant
                    .strip_prefix("state:")
                    .unwrap_or_else(|| panic!("unknown variant {variant}"))
                    .split(';')
                    .filter_map(|p| p.split_once('='))
                    .map(|(key, value)| (key.to_owned(), value.to_owned()))
                    .collect();
                stack.with_component(BlockStateProperties { properties })
            }
        };
    }
    match stack {
        ItemStack::Present(data) => data,
        ItemStack::Empty => panic!("{token} is empty"),
    }
}

fn equippable() -> Equippable {
    Equippable {
        slot: EquipmentSlot::Head,
        allowed_entities: None,
        swappable: true,
        ..component::<Equippable>(&ItemStackData::new(ItemKind::IronHelmet, 1)).unwrap()
    }
}

/// `LivingEntity.onClimbable`: `#climbable`, but not `#can_glide_through` for
/// one who glides.
fn climbs(id: &str, gliding: bool) -> bool {
    let vines = id == "vine"
        || ["weeping_vines", "twisting_vines", "cave_vines"]
            .iter()
            .any(|vines| id.starts_with(vines));
    matches!(id, "ladder" | "scaffolding") || (vines && !gliding)
}

fn numbers(list: &str) -> Vec<f64> {
    list.split(',').map(|n| n.parse().unwrap()).collect()
}

fn blocks(list: &str) -> Blocks {
    if list == "-" {
        return Vec::new();
    }
    list.split(';')
        .map(|cell| {
            let (at, state) = cell.split_once(':').unwrap();
            let at = numbers(at);
            let pos = BlockPos {
                x: BASE.x + at[0] as i32,
                y: BASE.y + at[1] as i32,
                z: BASE.z + at[2] as i32,
            };
            (
                pos,
                BlockState::try_from(state.parse::<u32>().unwrap()).unwrap(),
            )
        })
        .collect()
}

impl Oracle {
    /// With the tags of the `T` lines.
    fn new<'a>(lines: impl Iterator<Item = &'a str>) -> Self {
        let table = BlockStateTable::for_protocol(PROTOCOL);
        let mut block_tags = Vec::new();
        let mut item_tags = Vec::new();
        let mut campfire_inputs = HashSet::new();
        for line in lines.filter_map(|line| line.strip_prefix("T ")) {
            let [kind, tag, names] = *line.split(' ').collect::<Vec<_>>() else {
                panic!("bad tag line {line}");
            };
            let names = names.split(',');
            let ids = names.clone().map(|name| item(name).to_u32());
            match kind {
                "block" => block_tags.push((tag, names.collect::<Vec<_>>())),
                "item" => item_tags.push((format!("minecraft:{tag}"), ids.collect())),
                _ => campfire_inputs.extend(ids),
            }
        }
        let entries: Vec<_> = block_tags
            .iter()
            .map(|(tag, names)| (*tag, names.as_slice()))
            .collect();
        Self {
            table,
            block_tags: block_tags_for_test(table, &entries),
            item_tags: ItemTags::from_entries(item_tags),
            campfire_inputs,
            chunks: ChunkStore::with_origin_chunk(),
            stacks: HashMap::new(),
        }
    }

    /// Runs one case; what came of it where that isn't what vanilla did.
    fn differs(&mut self, line: &str) -> Option<String> {
        let fields: Vec<&str> = line.split(' ').collect();
        let [
            way,
            main,
            off,
            hand,
            mode,
            extra,
            food,
            light,
            feet,
            look,
            hit,
            entity,
            scene,
            "=",
            result,
            ticks,
            screen,
            changes,
            inventory_after,
            cooldown,
        ] = fields[..]
        else {
            panic!("bad case {line}");
        };
        // What never gets as far as `use_item`: an empty hand, a spectator's
        // and an item on cooldown.
        let empty = matches!(if hand == "m" { main } else { off }, "-" | "air");
        if way != "B" && (empty || mode.starts_with('p') || mode.contains('k')) {
            return (result != "P" || changes != "-").then(|| format!("{line}\n  isn't used"));
        }
        for token in [main, off, extra] {
            if !matches!(token, "-" | "air") && !self.stacks.contains_key(token) {
                self.stacks.insert(token.to_owned(), stack(token));
            }
        }
        let many = mode.contains('n');
        let in_hand = |token: &str| {
            self.stacks.get(token).map(|stack| {
                let max = component::<MaxStackSize>(stack).map_or(64, |max| max.count);
                ItemStackData {
                    count: if many { max.min(3) } else { 1 },
                    ..stack.clone()
                }
            })
        };
        let (main_stack, off_stack) = (in_hand(main), in_hand(off));
        let scene = blocks(scene);
        for (pos, state) in &scene {
            self.chunks
                .set_block_state(pos.x, pos.y, pos.z, *state, self.table);
        }
        let sections = self.chunks.section_count() as usize + 2;
        let light = DataLayer::filled(light.parse().unwrap());
        self.chunks.light_data.insert(
            (0, 0),
            Arc::new(ChunkLightData {
                sky_sections: vec![None; sections],
                block_sections: vec![Some(light); sections],
                min_y: self.chunks.min_y(),
                has_sky: false,
                sky_top_section: None,
            }),
        );

        let held = |token: &str| self.stacks.get(token);
        let flag = |flag: char| mode[1..].contains(flag);
        let feet = numbers(feet);
        let feet = DVec3::new(feet[0], feet[1], feet[2]);
        let look: Vec<f32> = look.split(',').map(|n| n.parse().unwrap()).collect();
        let entities: Vec<NearEntity> = if entity == "-" {
            Vec::new()
        } else {
            let fields: Vec<&str> = entity.split(',').collect();
            let kind: EntityKind = format!("minecraft:{}", fields[0]).parse().unwrap();
            let at: Vec<f64> = fields[1..7].iter().map(|n| n.parse().unwrap()).collect();
            let aabb = Aabb::new(
                DVec3::new(at[0], at[1], at[2]),
                DVec3::new(at[3], at[4], at[5]),
            );
            let near = NearEntity::new(kind, aabb);
            // The class table is checked on the way.
            let bit = |on: bool| if on { '1' } else { '0' };
            let known: String = [near.blocks_building, near.solid, near.pick_radius.is_some()]
                .map(bit)
                .iter()
                .collect();
            assert_eq!(known, fields[7], "{kind}");
            vec![near]
        };
        let half = f64::from(0.6_f32) / 2.0;
        let clicker = Clicker {
            protocol: PROTOCOL,
            table: self.table,
            chunks: &self.chunks,
            block_tags: &self.block_tags,
            item_tags: &self.item_tags,
            campfire_inputs: &self.campfire_inputs,
            look: LookDirection::new(look[0], look[1]),
            view: LookDirection::new(look[0], look[1]),
            eye: feet + DVec3::Y * f64::from(1.62_f32),
            aabb: Aabb::new(
                feet - DVec3::new(half, 0.0, half),
                feet + DVec3::new(half, f64::from(1.8_f32), half),
            ),
            sneaking: flag('s'),
            creative: mode.starts_with('c'),
            adventure: mode.starts_with('a'),
            spectator: mode.starts_with('p'),
            game_master: flag('o'),
            food: food.parse().unwrap(),
            gliding: flag('g'),
            hands: [main_stack.as_ref(), off_stack.as_ref()],
            reach: 4.5,
            entities: &entities,
            dimension: "minecraft:overworld",
            creaking_active: false,
        };
        let main_hand = hand == "m";
        let (mine, my_changes, starts, opens, after, my_cooldown) = if way == "B" {
            let hit = numbers(hit);
            let used = use_block(&BlockClick {
                by: &clicker,
                hit: BlockHitResult {
                    block_pos: BlockPos {
                        x: hit[0] as i32,
                        y: hit[1] as i32,
                        z: hit[2] as i32,
                    },
                    face: Direction::VALUES[hit[3] as usize],
                    hit_point: DVec3::new(hit[4], hit[5], hit[6]),
                    inside: hit[7] == 1.0,
                },
                main_hand,
                cooldown: flag('k'),
            });
            (
                used.result,
                used.changes,
                used.starts_use,
                used.opens_screen,
                used.held,
                None,
            )
        } else {
            let extra_stack = held(extra);
            let (worn, inventory) = if flag('e') {
                (extra_stack, vec![])
            } else {
                (None, extra_stack.into_iter().collect())
            };
            let using = clicker.hands[usize::from(!main_hand)].unwrap();
            let slot = |stack| component::<Equippable>(stack).map(|e| e.slot);
            let worn = worn.filter(|worn| slot(worn) == slot(using));
            let used = use_item(&ItemClick {
                by: &clicker,
                stack: using,
                worn: Worn {
                    stack: worn,
                    locked: worn.is_some() && extra.contains("+binding") && !clicker.creative,
                },
                inventory: &inventory,
                riptide: (if main_hand { main } else { off }).contains("+riptide"),
                wet: flag('w'),
                climbing: scene.iter().any(|(pos, state)| {
                    *pos == BlockPos::containing(feet)
                        && climbs(self.table.block_state_data(*state).id(), flag('g'))
                }),
                water_evaporates: false,
            });
            (
                used.result,
                used.changes,
                used.starts_use,
                false,
                used.held,
                used.cooldown,
            )
        };

        // The inventory as it was, and what the click makes of it.
        let mut inventory = Inventory::new();
        let extra_at = match held(extra) {
            Some(extra) if flag('e') => {
                let worn = component::<Equippable>(extra).unwrap().slot;
                let armor = ARMOR_EQUIPMENT.iter().position(|slot| *slot == worn);
                armor.map_or(40, |i| 39 - i)
            }
            _ => 20,
        };
        for (index, stack) in [
            (0, main_stack.as_ref()),
            (40, off_stack.as_ref()),
            (extra_at, held(extra)),
        ] {
            if let Some(stack) = stack {
                let slot = menu_slot_for_inventory_index(index as u32).unwrap();
                inventory.set_slot(slot, ItemStack::Present(stack.clone()));
            }
        }
        after.apply(&mut inventory, 0, main_hand, mode.starts_with('c'));
        let my_inventory: Vec<String> = (0..=40)
            .filter_map(|index| {
                let slot = inventory.slot(menu_slot_for_inventory_index(index)?);
                let stack = slot.as_present()?;
                let name = item_resource_name(stack.kind);
                Some(format!("{index}:{name}*{}", stack.count))
            })
            .collect();
        let my_inventory = if my_inventory.is_empty() {
            "-".to_owned()
        } else {
            my_inventory.join(",")
        };
        let my_cooldown = match my_cooldown {
            _ if flag('k') => "100".to_owned(),
            Some(ticks) => ticks.to_string(),
            None => "-".to_owned(),
        };

        for (pos, _) in &scene {
            self.chunks
                .set_block_state(pos.x, pos.y, pos.z, BlockState::AIR, self.table);
        }
        let mine = match mine {
            UseResult::Success { swing: true } => "S",
            UseResult::Success { swing: false } => "C",
            UseResult::Pass => "P",
            UseResult::Fail => "F",
        };
        // A plant's new head has a random age.
        let settled = |mut blocks: Blocks| {
            for (_, state) in &mut blocks {
                let id = self.table.block_state_data(*state).id();
                if matches!(
                    id,
                    "kelp" | "weeping_vines" | "twisting_vines" | "cave_vines"
                ) {
                    *state = self.table.with_property(*state, "age", "0").unwrap();
                }
            }
            blocks.sort_by_key(|(pos, _)| (pos.x, pos.y, pos.z));
            blocks
        };
        let my_ticks = starts.map_or("-".to_owned(), |ticks| ticks.to_string());
        let theirs = settled(blocks(changes));
        let my_changes = settled(my_changes);
        let opens_block = screen != "-" && screen != "BookEditScreen";
        if mine == result
            && my_ticks == ticks
            && opens == opens_block
            && my_changes == theirs
            && my_inventory == inventory_after
            && my_cooldown == cooldown
        {
            return None;
        }
        let name = |blocks: &Blocks| {
            blocks
                .iter()
                .map(|(pos, state)| {
                    let data = self.table.block_state_data(*state);
                    let props: Vec<String> = data
                        .properties()
                        .entries()
                        .map(|(k, v)| format!("{k}={v}"))
                        .collect();
                    format!(
                        "{},{},{} {}[{}]",
                        pos.x - BASE.x,
                        pos.y - BASE.y,
                        pos.z - BASE.z,
                        data.id(),
                        props.join(",")
                    )
                })
                .collect::<Vec<_>>()
                .join("; ")
        };
        Some(format!(
            "{line}\n  scene {}\n  vanilla {result} {ticks} {} | {inventory_after} {cooldown}\n  pomme   {mine} {my_ticks} {} | {my_inventory} {my_cooldown}",
            name(&scene),
            name(&theirs),
            name(&my_changes),
        ))
    }
}

fn unpacked(bytes: &[u8]) -> String {
    let mut text = String::new();
    flate2::read::GzDecoder::new(bytes)
        .read_to_string(&mut text)
        .unwrap();
    text
}

/// Every recorded click comes out as it did in vanilla.
#[test]
fn clicks_do_what_vanilla_does() {
    let sample = unpacked(include_bytes!("data/clicks-1.21.11.txt.gz"));
    let mut oracle = Oracle::new(sample.lines());
    let Some(dump) = std::env::var_os("POMME_CLICK_ORACLE") else {
        let mut cases = 0;
        for line in sample.lines().filter(|line| !line.starts_with("T ")) {
            cases += 1;
            if let Some(difference) = oracle.differs(line) {
                panic!("{difference}");
            }
        }
        assert!(cases > 0);
        return;
    };

    let dump = std::path::PathBuf::from(dump);
    let files = if dump.is_dir() {
        let mut files: Vec<_> = std::fs::read_dir(dump)
            .unwrap()
            .map(|file| file.unwrap().path())
            .filter(|path| !path.ends_with("facts.txt"))
            .collect();
        files.sort();
        files
    } else {
        vec![dump]
    };
    let mut wrong = 0;
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let mut here = 0;
        for line in text.lines() {
            if let Some(difference) = oracle.differs(line) {
                println!("DIFF {difference}");
                here += 1;
            }
        }
        println!(
            "{}: {} cases, {here} differ",
            file.display(),
            text.lines().count()
        );
        wrong += here;
    }
    assert_eq!(wrong, 0);
}
