//! What a right click on an entity does as far as the client can tell:
//! vanilla's `Entity.interactAt` and `Player.interactOn` with the level on
//! the client side, which decide whether the arm swings, whether the held
//! item is used as well and whether the other hand gets its turn.

use azalea_inventory::ItemStackData;
use azalea_inventory::components::{CustomName, EquipmentSlot, Equippable, MaxDamage};
use azalea_registry::builtin::EntityKind;
use azalea_registry::{HolderSet, Registry};
use glam::DVec3;
use uuid::Uuid;

use super::interaction::stack_component;
use crate::entity::{LivingEntity, is_llama};
use crate::recipe::ItemTags;

/// Vanilla `InteractionResult` as `startUseItem` reads it; `swing` is a
/// `SwingSource.CLIENT` success.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UseResult {
    Success { swing: bool },
    Pass,
    Fail,
}

/// `InteractionResult.SUCCESS`.
const SUCCESS: UseResult = UseResult::Success { swing: true };
/// `CONSUME` and `SUCCESS_SERVER`: done, but the arm stays still.
const CONSUME: UseResult = UseResult::Success { swing: false };

/// What clicking an entity came to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntityUse {
    /// `interactAt` settled it, so `interact` never runs (and before 26.1
    /// its packet is never sent).
    pub at: bool,
    pub result: UseResult,
}

impl EntityUse {
    fn interact(result: UseResult) -> Self {
        Self { at: false, result }
    }
}

/// Something without health that the crosshair can pick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Thing {
    /// `Interaction`, by its response flag.
    Interaction {
        response: bool,
    },
    /// Takes no clicks of its own: an end crystal, a primed cart.
    Inert,
    /// `ItemFrame`, by whether it holds something.
    Frame {
        holds: bool,
    },
    Boat {
        chest: bool,
    },
    /// The one that can be ridden.
    Minecart {
        ridden: bool,
    },
    /// A cart whose click always does something (`AbstractMinecartContainer`,
    /// `MinecartFurnace`).
    WorkingCart,
    CommandCart,
    /// What a hit does nothing to on the client: a painting, a falling
    /// block, primed TNT, a projectile a hit sends back.
    Unhurt,
    LeashKnot,
    /// `Cushion`, by whether someone sits on it.
    Cushion {
        ridden: bool,
    },
}

impl Thing {
    /// `Entity.hurtClient` for what an attack gets as far as hurting: a
    /// frame and an unanswering `Interaction` stop it short.
    pub fn lands(self) -> bool {
        !matches!(
            self,
            Self::Interaction { .. }
                | Self::Frame { .. }
                | Self::Unhurt
                | Self::LeashKnot
                | Self::Cushion { .. }
        )
    }
}

/// The hand and the player of one click.
#[derive(Clone, Copy)]
pub struct Click<'a> {
    pub tags: &'a ItemTags,
    pub stack: Option<&'a ItemStackData>,
    pub main_hand: bool,
    /// `Player.isSecondaryUseActive`: the keys as of the last tick.
    pub sneaking: bool,
    pub game_master: bool,
    pub player: Uuid,
    /// Where the player's feet are.
    pub position: DVec3,
}

/// What ties the clicked entity to others.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ties {
    /// `Entity.isVehicle`: someone rides it.
    pub ridden: bool,
    /// It can't seat the player and says so, as a camel does from 26.3 on.
    pub refuses: bool,
    pub leash: Leash,
    /// Something is leashed to it.
    pub holds_leash: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Leash {
    #[default]
    None,
    /// The local player holds it.
    Mine,
    OtherPlayer,
    /// A fence knot or a mob does.
    Other,
}

impl Click<'_> {
    fn item(&self) -> String {
        self.stack.map_or_else(String::new, |stack| {
            super::inventory::item_resource_name(stack.kind)
        })
    }

    fn holds(&self, name: &str) -> bool {
        self.item() == name
    }

    fn in_tag(&self, tag: &str) -> bool {
        self.stack.is_some_and(|stack| {
            self.tags
                .get(&format!("minecraft:{tag}"))
                .is_some_and(|items| items.contains(&stack.kind.to_u32()))
        })
    }

    fn equippable(&self) -> Option<Equippable> {
        self.stack.and_then(stack_component::<Equippable>)
    }

    /// `DyeItem.getDyeColor`'s id.
    fn dye(&self) -> Option<u8> {
        let item = self.item();
        let color = item.strip_suffix("_dye")?;
        DYES.iter().position(|dye| *dye == color).map(|id| id as u8)
    }

    /// The leash half of `Entity.interact`, the same for a mob and a boat.
    fn leash(&self, ties: Ties) -> UseResult {
        if self.holds("shears") && (ties.leash != Leash::None || ties.holds_leash) {
            return SUCCESS;
        }
        UseResult::Pass
    }

    fn leash_end(&self, ties: Ties) -> UseResult {
        match ties.leash {
            Leash::Mine => SUCCESS,
            Leash::OtherPlayer => UseResult::Pass,
            _ if self.holds("lead") => CONSUME,
            _ => UseResult::Pass,
        }
    }
}

const DYES: [&str; 16] = [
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

/// A click on something without health.
pub fn use_thing(click: &Click, thing: Thing, ties: Ties) -> EntityUse {
    EntityUse::interact(match thing {
        Thing::Interaction { response } => UseResult::Success { swing: response },
        Thing::Inert | Thing::Unhurt => UseResult::Pass,
        Thing::LeashKnot => SUCCESS,
        Thing::Cushion { ridden } if click.sneaking || ridden => UseResult::Pass,
        Thing::Cushion { .. } => CONSUME,
        Thing::Frame { holds } if holds || click.stack.is_some() => SUCCESS,
        Thing::Frame { .. } => UseResult::Pass,
        Thing::Boat { chest } => first([click.leash(ties), click.leash_end(ties)], || {
            if !click.sneaking || chest {
                SUCCESS
            } else {
                UseResult::Pass
            }
        }),
        Thing::Minecart { ridden } if click.sneaking || ridden => UseResult::Pass,
        Thing::Minecart { .. } | Thing::WorkingCart => SUCCESS,
        Thing::CommandCart if click.game_master => SUCCESS,
        Thing::CommandCart => UseResult::Pass,
    })
}

/// The first of `results` that isn't a pass, or else `last`'s.
fn first<const N: usize>(results: [UseResult; N], last: impl FnOnce() -> UseResult) -> UseResult {
    results
        .into_iter()
        .find(|result| *result != UseResult::Pass)
        .unwrap_or_else(last)
}

/// `Minecraft.startUseItem` on a living entity.
pub fn use_living(click: &Click, entity: &LivingEntity, ties: Ties) -> EntityUse {
    let kind = entity.entity_type;
    if kind == EntityKind::ArmorStand && !entity.is_armor_stand_marker() && !click.holds("name_tag")
    {
        return EntityUse {
            at: true,
            result: CONSUME,
        };
    }
    let mob = !matches!(
        kind,
        EntityKind::Player | EntityKind::Mannequin | EntityKind::ArmorStand
    );
    let own = if mob {
        mob_interact_first(click, entity, ties)
    } else {
        UseResult::Pass
    };
    // `Player.interactOn`: what the entity passes up, the item may take.
    EntityUse::interact(match own {
        UseResult::Success { .. } => own,
        // `InteractionResult.FAIL` consumes nothing, so the item is asked
        // after it as well.
        _ => match item_on_living(click, entity) {
            UseResult::Pass => UseResult::Pass,
            taken => taken,
        },
    })
}

/// `Mob.interact`.
fn mob_interact_first(click: &Click, mob: &LivingEntity, ties: Ties) -> UseResult {
    if mob.health <= 0.0 {
        return UseResult::Pass;
    }
    // `checkAndHandleImportantInteractions`.
    if click.holds("name_tag") {
        let named = item_on_living(click, mob);
        if named != UseResult::Pass {
            return named;
        }
    }
    if click.item().ends_with("_spawn_egg") {
        return CONSUME;
    }
    // `Entity.interact`.
    let owner = mob.owner == Some(click.player);
    let sheared_gear = click.holds("shears")
        && !click.sneaking
        && !ties.ridden
        && (mob.entity_type != EntityKind::Wolf || owner)
        && mob.equipment.values().any(|stack| {
            stack
                .as_present()
                .and_then(stack_component::<Equippable>)
                .is_some_and(|equippable| equippable.can_be_sheared)
        });
    first(
        [
            click.leash(ties),
            if sheared_gear {
                SUCCESS
            } else {
                UseResult::Pass
            },
            click.leash_end(ties),
        ],
        || match mob_interact(click, mob, ties) {
            // `Mob.interact` keeps only what was consumed.
            UseResult::Fail => UseResult::Pass,
            result => result,
        },
    )
}

/// `ItemStack.interactLivingEntity`: an item that goes on what it is used
/// on, a name tag or a dye.
fn item_on_living(click: &Click, entity: &LivingEntity) -> UseResult {
    let Some(stack) = click.stack else {
        return UseResult::Pass;
    };
    if let Some(equippable) = click.equippable()
        && equippable.equip_on_interact
        && fits(&equippable, entity)
        && !worn(entity, equippable.slot)
        && entity.health > 0.0
    {
        return SUCCESS;
    }
    if click.holds("name_tag") {
        let named = stack_component::<CustomName>(stack).is_some();
        return if named && entity.entity_type != EntityKind::Player {
            SUCCESS
        } else {
            UseResult::Pass
        };
    }
    if entity.entity_type == EntityKind::Sheep
        && !entity.is_sheared
        && click
            .dye()
            .is_some_and(|dye| dye != entity.wool_color.unwrap_or(0))
    {
        return SUCCESS;
    }
    UseResult::Pass
}

fn worn(entity: &LivingEntity, slot: EquipmentSlot) -> bool {
    entity
        .equipment(slot)
        .is_some_and(|stack| stack.as_present().is_some())
}

/// `LivingEntity.isEquippableInSlot` for the slots only animals have.
fn fits(equippable: &Equippable, entity: &LivingEntity) -> bool {
    let kind = entity.entity_type;
    let allowed = match &equippable.allowed_entities {
        None => true,
        Some(HolderSet::Direct { contents }) => contents.contains(&kind),
        // The default components name their animals by tag.
        Some(HolderSet::Named { key, .. }) => match key.to_string().as_str() {
            "minecraft:can_equip_saddle" => {
                crate::entity::is_equine(&kind)
                    || matches!(
                        kind,
                        EntityKind::Pig
                            | EntityKind::Strider
                            | EntityKind::Camel
                            | EntityKind::CamelHusk
                            | EntityKind::Nautilus
                            | EntityKind::ZombieNautilus
                    )
            }
            "minecraft:can_equip_harness" => kind == EntityKind::HappyGhast,
            "minecraft:can_wear_horse_armor" => {
                matches!(kind, EntityKind::Horse | EntityKind::ZombieHorse)
            }
            "minecraft:can_wear_nautilus_armor" => {
                matches!(kind, EntityKind::Nautilus | EntityKind::ZombieNautilus)
            }
            _ => false,
        },
    };
    allowed && can_use_slot(entity, equippable.slot)
}

/// `LivingEntity.canUseSlot` for the slots only animals have: some of them
/// must be grown, alive and tame to have anything on.
fn can_use_slot(mob: &LivingEntity, slot: EquipmentSlot) -> bool {
    use EntityKind as K;
    let grown = mob.health > 0.0 && !mob.is_baby;
    match (mob.entity_type, slot) {
        (K::Donkey | K::Mule, EquipmentSlot::Saddle)
        | (K::Nautilus | K::ZombieNautilus, EquipmentSlot::Saddle | EquipmentSlot::Body) => {
            grown && mob.is_tame
        }
        (K::Camel | K::CamelHusk | K::Pig | K::Strider, EquipmentSlot::Saddle)
        | (K::HappyGhast | K::SulfurCube, EquipmentSlot::Body) => grown,
        // A horse keeps its saddle in death.
        _ => true,
    }
}

/// `LivingEntity.hasValidEquippableItemForSlot`: whether `mob` has on what
/// belongs in `slot`, and may.
pub fn wears(mob: &LivingEntity, slot: EquipmentSlot) -> bool {
    mob.equipment(slot)
        .and_then(|stack| stack_component::<Equippable>(stack.as_present()?))
        .is_some_and(|equippable| equippable.slot == slot && fits(&equippable, mob))
}

/// `Animal.mobInteract`: food hurries the young along, and the grown leave
/// it to the server.
fn animal(entity: &LivingEntity, food: bool) -> UseResult {
    match (food, entity.is_baby) {
        (true, true) => SUCCESS,
        (true, false) => CONSUME,
        _ => UseResult::Pass,
    }
}

/// Every `mobInteract`, as its client side has it.
fn mob_interact(click: &Click, mob: &LivingEntity, ties: Ties) -> UseResult {
    use EntityKind as K;
    let kind = mob.entity_type;
    let (baby, tame) = (mob.is_baby, mob.is_tame);
    let owner = mob.owner == Some(click.player);
    let empty = click.stack.is_none();
    let hurt = mob.health < mob.max_health;
    let when = |does: bool, or: UseResult| if does { SUCCESS } else { or };
    let simple = |tag: &str| animal(mob, click.in_tag(tag));
    match kind {
        K::Cow => when(click.holds("bucket") && !baby, simple("cow_food")),
        K::Goat => when(click.holds("bucket") && !baby, simple("goat_food")),
        K::Mooshroom => {
            // `MushroomCow.Variant.BROWN` takes a flower for its next stew.
            let flower = mob.variant == 1
                && (click.in_tag("small_flowers")
                    || matches!(click.item().as_str(), "torchflower" | "wither_rose"));
            when(
                (!baby && (click.holds("bowl") || click.holds("shears") || click.holds("bucket")))
                    || flower,
                simple("cow_food"),
            )
        }
        K::Chicken => simple("chicken_food"),
        K::Rabbit => simple("rabbit_food"),
        K::Fox => simple("fox_food"),
        K::Turtle => simple("turtle_food"),
        K::Frog => simple("frog_food"),
        K::Hoglin => simple("hoglin_food"),
        K::Sniffer => simple("sniffer_food"),
        K::Bee => when(
            matches!(
                click.item().as_str(),
                "wither_rose" | "open_eyeblossom" | "closed_eyeblossom"
            ) && click.in_tag("bee_food"),
            simple("bee_food"),
        ),
        K::Sheep if click.holds("shears") => CONSUME,
        K::Sheep => simple("sheep_food"),
        K::Allay => {
            let carries = worn(mob, EquipmentSlot::Mainhand);
            // A server from before the tag takes the one item in it.
            let shard = click.in_tag("duplicates_allays") || click.holds("amethyst_shard");
            let duplicates = mob.allay.dancing && !mob.allay.has_duplicated && shard;
            when(
                duplicates || (!carries && !empty) || (carries && click.main_hand && empty),
                UseResult::Pass,
            )
        }
        K::Armadillo if click.holds("brush") && !baby => SUCCESS,
        K::Armadillo if mob.armadillo.is_scared() => UseResult::Fail,
        K::Armadillo => simple("armadillo_food"),
        K::Axolotl => when(click.holds("water_bucket"), simple("axolotl_food")),
        K::Cod | K::Salmon | K::Pufferfish | K::TropicalFish => {
            when(click.holds("water_bucket"), UseResult::Pass)
        }
        K::Tadpole => when(
            click.in_tag("frog_food") || click.holds("water_bucket"),
            UseResult::Pass,
        ),
        K::Dolphin => when(click.in_tag("fishes"), UseResult::Pass),
        K::Camel | K::CamelHusk => {
            if click.sneaking && !baby {
                return SUCCESS;
            }
            let food = click.in_tag(match kind {
                K::Camel => "camel_food",
                _ => "camel_husk_food",
            });
            first([item_on_living(click, mob)], || {
                if ties.refuses && !food {
                    UseResult::Fail
                } else {
                    CONSUME
                }
            })
        }
        K::SkeletonHorse if !tame => UseResult::Pass,
        K::Horse
        | K::Donkey
        | K::Mule
        | K::ZombieHorse
        | K::SkeletonHorse
        | K::Llama
        | K::TraderLlama => horse(click, mob, ties),
        K::HappyGhast => {
            if baby {
                return simple("happy_ghast_food");
            }
            first([item_on_living(click, mob)], || {
                when(
                    worn(mob, EquipmentSlot::Body) && !click.sneaking,
                    simple("happy_ghast_food"),
                )
            })
        }
        K::Panda => {
            if mob.panda.is_on_back() {
                return SUCCESS;
            }
            // Only the young take it before the server says so.
            if click.in_tag("panda_food") && baby {
                CONSUME
            } else {
                UseResult::Pass
            }
        }
        K::Pig | K::Strider => {
            let food = click.in_tag(if kind == K::Pig {
                "pig_food"
            } else {
                "strider_food"
            });
            let rides =
                !food && worn(mob, EquipmentSlot::Saddle) && !ties.ridden && !click.sneaking;
            when(rides, animal(mob, food))
        }
        K::Wolf => wolf(click, mob, owner, hurt),
        K::Cat => {
            let food = click.in_tag("cat_food");
            if !tame {
                return when(food, UseResult::Pass);
            }
            if !owner {
                return animal(mob, food);
            }
            if click.dye().is_some_and(|dye| dye != mob.collar_color) || (food && hurt) {
                return SUCCESS;
            }
            first([animal(mob, food)], || SUCCESS)
        }
        // `Ocelot.isTrusting`.
        K::Ocelot => {
            let near = click.position.distance_squared(mob.position.into()) < 9.0;
            when(
                !tame && near && click.in_tag("ocelot_food"),
                simple("ocelot_food"),
            )
        }
        K::Parrot => when(
            (!tame && click.in_tag("parrot_food"))
                || click.in_tag("parrot_poisonous_food")
                || (mob.on_ground && tame && owner),
            UseResult::Pass,
        ),
        K::SnowGolem => when(
            click.holds("shears") && mob.snow_golem_pumpkin,
            UseResult::Pass,
        ),
        K::CopperGolem => when(empty && worn(mob, EquipmentSlot::Mainhand), UseResult::Pass),
        K::IronGolem => when(click.holds("iron_ingot") && hurt, UseResult::Pass),
        K::Creeper => when(click.in_tag("creeper_igniters"), UseResult::Pass),
        K::Bogged => when(click.holds("shears") && !mob.is_sheared, UseResult::Pass),
        K::Piglin => when(
            click.holds("gold_ingot") && !baby && !worn(mob, EquipmentSlot::Offhand),
            UseResult::Pass,
        ),
        K::ZombieVillager if click.holds("golden_apple") => CONSUME,
        K::Villager if mob.sleeping_pos.is_some() => UseResult::Pass,
        K::Villager => SUCCESS,
        K::WanderingTrader => when(!baby, UseResult::Pass),
        K::Nautilus | K::ZombieNautilus => {
            let food = click.in_tag(if tame {
                "nautilus_food"
            } else {
                "nautilus_taming_items"
            });
            if baby {
                return animal(mob, food);
            }
            if (tame && click.sneaking) || (food && hurt) {
                return SUCCESS;
            }
            first([item_on_living(click, mob)], || {
                when(tame && !click.sneaking && !food, animal(mob, food))
            })
        }
        _ => UseResult::Pass,
    }
}

/// Whether the click has the player get on by `AbstractHorse.doPlayerRide`,
/// which puts a rearing mount's hooves down before the server has a say. Not
/// asked of camels and llamas: they never rear.
pub fn mounts(click: &Click, mob: &LivingEntity, ties: Ties) -> bool {
    use EntityKind as K;
    let kind = mob.entity_type;
    let opens = mob.is_tame && click.sneaking;
    if !crate::entity::is_equine(&kind)
        || mob.is_baby
        || ties.ridden
        || opens
        || kind == K::SkeletonHorse && !mob.is_tame
    {
        return false;
    }
    if click.stack.is_none() {
        return true;
    }
    // Food, what angers an untamed one, a chest and what it can wear all come
    // first.
    let food = kind != K::SkeletonHorse
        && click.in_tag(match kind {
            K::ZombieHorse => "zombie_horse_food",
            _ => "horse_food",
        });
    let chested = matches!(kind, K::Donkey | K::Mule);
    let armor = click
        .equippable()
        .is_some_and(|equippable| equippable.slot == EquipmentSlot::Body && fits(&equippable, mob));
    !food
        && mob.is_tame
        && !(chested && !mob.has_chest && click.holds("chest"))
        && item_on_living(click, mob) == UseResult::Pass
        && !(armor && !worn(mob, EquipmentSlot::Body))
}

/// `Horse.mobInteract`, `AbstractChestedHorse.mobInteract` and the
/// `AbstractHorse.mobInteract` under them.
fn horse(click: &Click, mob: &LivingEntity, ties: Ties) -> UseResult {
    use EntityKind as K;
    let kind = mob.entity_type;
    let llama = is_llama(kind);
    let food = click.in_tag(match kind {
        K::ZombieHorse => "zombie_horse_food",
        _ if llama => "llama_food",
        _ => "horse_food",
    });
    let opens = !mob.is_baby && mob.is_tame && click.sneaking;
    if kind != K::SkeletonHorse && !ties.ridden && !opens && click.stack.is_some() {
        if food {
            // `fedFood`: the server says whether it was eaten.
            return CONSUME;
        }
        let chested = matches!(kind, K::Donkey | K::Mule) || llama;
        if !mob.is_tame || (chested && !mob.has_chest && click.holds("chest")) {
            return SUCCESS;
        }
    }
    if ties.ridden || mob.is_baby {
        return animal(mob, food);
    }
    // Its inventory opens, or the player gets on.
    SUCCESS
}

fn wolf(click: &Click, mob: &LivingEntity, owner: bool, hurt: bool) -> UseResult {
    let food = click.in_tag("wolf_food");
    if !mob.is_tame {
        return animal(mob, food);
    }
    if food && hurt {
        return SUCCESS;
    }
    if owner && let Some(dye) = click.dye() {
        return if dye == mob.collar_color {
            UseResult::Pass
        } else {
            SUCCESS
        };
    }
    let armored = worn(mob, EquipmentSlot::Body);
    if click.holds("wolf_armor") && !armored && owner && !mob.is_baby {
        return SUCCESS;
    }
    let mendable = mob
        .equipment(EquipmentSlot::Body)
        .and_then(|stack| stack.as_present())
        .is_some_and(|armor| {
            stack_component::<MaxDamage>(armor).is_some()
                && stack_component::<azalea_inventory::components::Damage>(armor)
                    .is_some_and(|damage| damage.amount > 0)
        });
    if mob.is_sitting && owner && mendable && click.holds("armadillo_scute") {
        return SUCCESS;
    }
    first([animal(mob, food)], || {
        if owner { SUCCESS } else { UseResult::Pass }
    })
}

#[cfg(test)]
mod tests {
    use azalea_registry::builtin::ItemKind;

    use super::*;
    use crate::entity::components::{LookDirection, Position};

    fn mob(kind: EntityKind) -> LivingEntity {
        let mut mob = LivingEntity::new(
            kind,
            Position::new(0.5, 80.0, 0.5),
            LookDirection::default(),
            Uuid::nil(),
        );
        mob.is_tame = true;
        mob
    }

    fn click<'a>(tags: &'a ItemTags, stack: Option<&'a ItemStackData>) -> Click<'a> {
        Click {
            tags,
            stack,
            main_hand: true,
            sneaking: false,
            game_master: false,
            player: Uuid::nil(),
            position: DVec3::ZERO,
        }
    }

    /// Whoever climbs a horse calms it at once; feeding it, looking into its
    /// bags or sharing it doesn't.
    #[test]
    fn getting_on_a_horse_is_told_from_other_clicks() {
        let tags = ItemTags::default();
        let bare = click(&tags, None);
        let horse = mob(EntityKind::Horse);
        assert!(mounts(&bare, &horse, Ties::default()));
        let stone = ItemStackData::new(ItemKind::Stone, 1);
        assert!(mounts(&click(&tags, Some(&stone)), &horse, Ties::default()));

        let sneaking = Click {
            sneaking: true,
            ..click(&tags, None)
        };
        assert!(!mounts(&sneaking, &horse, Ties::default()));
        let ridden = Ties {
            ridden: true,
            ..Ties::default()
        };
        assert!(!mounts(&bare, &horse, ridden));
        let chest = ItemStackData::new(ItemKind::Chest, 1);
        let chest = click(&tags, Some(&chest));
        assert!(mounts(&chest, &horse, Ties::default()));
        assert!(!mounts(&chest, &mob(EntityKind::Donkey), Ties::default()));
        assert!(!mounts(&bare, &mob(EntityKind::Pig), Ties::default()));

        // An untamed one lets a bare hand on, but anything held angers it.
        let mut wild = mob(EntityKind::Horse);
        wild.is_tame = false;
        assert!(mounts(&bare, &wild, Ties::default()));
        assert!(!mounts(&click(&tags, Some(&stone)), &wild, Ties::default()));
    }

    /// The click on a camel without room is over up to 26.2; from 26.3 on the
    /// item in hand has its turn.
    #[test]
    fn a_full_camel_leaves_the_click_to_the_item() {
        let tags = ItemTags::default();
        let camel = mob(EntityKind::Camel);
        let full = Ties {
            ridden: true,
            ..Ties::default()
        };
        assert_eq!(mob_interact(&click(&tags, None), &camel, full), CONSUME);
        let refused = Ties {
            refuses: true,
            ..full
        };
        assert_eq!(
            mob_interact(&click(&tags, None), &camel, refused),
            UseResult::Fail
        );
    }
}
