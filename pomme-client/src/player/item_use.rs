//! A right click with the held item alone as vanilla's client answers it:
//! `Item.use`, which comes after a passing block use or in the air. It says
//! whether the click was spent, whether the hand starts using the item, and
//! which blocks (fluids, mostly) the client changes before the server does.

use azalea_inventory::components::{
    BlocksAttacks, Consumable, Damage, Equippable, Food, Instrument, KineticWeapon, MaxDamage,
    PotionContents, Recipes, Unbreakable, UseCooldown,
};
use azalea_inventory::{ItemStack, ItemStackData};
use azalea_registry::builtin::{EntityKind, ItemKind, Potion};
use azalea_registry::{Holder, HolderSet};
use glam::DVec3;

use super::block_level::{Block, Level};
use super::block_rules::growth;
use super::block_use::{CONSUME, Clicker, SUCCESS, component, is_clear_of_blocks, item_id};
use super::entity_use::UseResult;
use super::held_after::HeldAfter;
use super::interaction::{BlockHitResult, Worn, clip_cells, clip_shape, is_charged_crossbow};
use super::placement::{Changes, place};
use crate::physics::aabb::Aabb;
use crate::physics::block_shape::{self, CollisionContext};
use crate::position::BlockPos;
use crate::world::block::FluidKind;
use crate::world::block::model::Direction;

/// How long an item is held in use that ends only when let go.
const HELD: i32 = 72_000;

/// One hand's use of its item.
#[derive(Clone, Copy)]
pub struct ItemClick<'a> {
    pub by: &'a Clicker<'a>,
    pub stack: &'a ItemStackData,
    /// What a swappable equippable would swap with.
    pub worn: Worn<'a>,
    /// Every stack in the inventory, hands and armour included, for what a
    /// bow or crossbow shoots.
    pub inventory: &'a [&'a ItemStackData],
    /// The trident has an enchantment that spins its thrower (riptide).
    pub riptide: bool,
    /// `isInWaterOrRain`.
    pub wet: bool,
    /// `onClimbable`: a player on a ladder isn't in a boat's way.
    pub climbing: bool,
    /// `EnvironmentAttributes.WATER_EVAPORATES`: the nether.
    pub water_evaporates: bool,
}

/// What using the item came to.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemUse {
    pub result: UseResult,
    pub changes: Changes,
    /// `startUsingItem`: the hand starts to use the item, for as many ticks
    /// (`getUseDuration`).
    pub starts_use: Option<i32>,
    /// The held stack, which vanilla changes at once.
    pub held: HeldAfter,
    /// The item goes on cooldown for so many ticks, before the server says
    /// so.
    pub cooldown: Option<i32>,
}

/// `ClipContext.Fluid`.
#[derive(Clone, Copy, PartialEq)]
enum Fluids {
    None,
    Sources,
    Any,
}

/// `Item.use`, once its packet is on the way and the item isn't on cooldown.
pub fn use_item(click: &ItemClick) -> ItemUse {
    let by = click.by;
    let mut level = Level::new(by.table, by.chunks, by.block_tags);
    let mut held = HeldAfter::Same;
    let (result, starts_use) = if by.spectator {
        (UseResult::Pass, None)
    } else {
        click.use_in(&mut level, &mut held)
    };
    let done = matches!(result, UseResult::Success { .. });
    // `ItemStack.applyAfterUseComponentSideEffects`, for what is used up at
    // once; a horn is on cooldown for as long as it blows.
    let at_once = starts_use.unwrap_or(0) == 0 && click.stack.kind != ItemKind::Crossbow;
    let cooldown = if done && at_once {
        component::<UseCooldown>(click.stack).map(|cooldown| (cooldown.seconds * 20.0) as i32)
    } else {
        starts_use.filter(|_| click.stack.kind == ItemKind::GoatHorn)
    };
    ItemUse {
        result,
        changes: level.into_changes(),
        starts_use,
        held,
        cooldown,
    }
}

/// `Item.use` itself, by the stack's components.
pub(super) fn use_by_components(
    by: &Clicker,
    stack: &ItemStackData,
    worn: Option<&ItemStackData>,
    locked: bool,
) -> (UseResult, Option<i32>) {
    if let Some(consumable) = component::<Consumable>(stack) {
        // `Consumable.canConsume`.
        if component::<Food>(stack).is_some_and(|food| !by.can_eat(food.can_always_eat)) {
            return (UseResult::Fail, None);
        }
        let ticks = (consumable.consume_seconds * 20.0) as i32;
        return (CONSUME, (ticks > 0).then_some(ticks));
    }
    if let Some(equippable) = component::<Equippable>(stack).filter(|e| e.swappable) {
        return (swap_equipment(&equippable, stack, worn, locked), None);
    }
    if component::<BlocksAttacks>(stack).is_some() || component::<KineticWeapon>(stack).is_some() {
        return (CONSUME, Some(HELD));
    }
    (UseResult::Pass, None)
}

/// `Equippable.swapWithEquipmentSlot`.
fn swap_equipment(
    equippable: &Equippable,
    stack: &ItemStackData,
    worn: Option<&ItemStackData>,
    locked: bool,
) -> UseResult {
    let fits = match &equippable.allowed_entities {
        None => true,
        Some(HolderSet::Direct { contents }) => contents.contains(&EntityKind::Player),
        // No vanilla item names a tag here, and none of the tags but this
        // one has the player.
        Some(HolderSet::Named { contents, .. }) => contents
            .iter()
            .any(|id| id.to_string() == "minecraft:player"),
    };
    if !fits {
        UseResult::Pass
    } else if locked || worn.is_some_and(|worn| worn.is_same_item_and_components(stack)) {
        UseResult::Fail
    } else {
        SUCCESS
    }
}

/// `BrushItem.calculateHitResult`: whether the player looks at a block, by
/// its collision shape, and no entity is before it.
pub(super) fn brushes_block(by: &Clicker, level: &Level) -> bool {
    let end = by.eye + by.look.view_vector() * by.reach;
    let feet = CollisionContext::entity(by.aabb.min.y, by.sneaking, false);
    let hit = clip_cells(by.eye, end, &|x, y, z| {
        let block_pos = BlockPos { x, y, z };
        let data = level.block(block_pos).data;
        let shape = block_shape::collision_shape(data, y, &feet).unwrap_or(FULL_CUBE);
        let offset = data.outline_shape_position(x, y, z);
        let (hit_point, face, inside) = clip_shape(by.eye, end, offset, shape)?;
        Some(BlockHitResult {
            block_pos,
            face,
            hit_point,
            inside,
        })
    });
    let Some(hit) = hit else {
        return false;
    };
    !by.entities
        .iter()
        .filter(|entity| entity.pick_radius.is_some())
        .any(|entity| {
            entity.aabb.contains(by.eye) || entity.aabb.clip(by.eye, hit.hit_point).is_some()
        })
}

const FULL_CUBE: &[[f64; 6]] = &[[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]];

/// `Item.getPlayerPOVHitResult`: the first block, or fluid of the wanted
/// kind, in reach.
fn look_at(by: &Clicker, level: &Level, fluids: Fluids) -> Option<BlockHitResult> {
    let end = by.eye + by.look.view_vector() * by.reach;
    let held = by.hands[0].map(|stack| item_id(stack.kind));
    clip_cells(by.eye, end, &|x, y, z| {
        let block_pos = BlockPos { x, y, z };
        let block = level.block(block_pos);
        if block.is_air() {
            return None;
        }
        let clip = |offset: DVec3, boxes: &[[f64; 6]]| {
            let (hit_point, face, inside) = clip_shape(by.eye, end, offset, boxes)?;
            Some(BlockHitResult {
                block_pos,
                face,
                hit_point,
                inside,
            })
        };
        let shape = block_shape::outline_shape_holding_data(block.data, held.as_deref());
        let distance = |hit: &BlockHitResult| hit.hit_point.distance_squared(by.eye);
        let corner = DVec3::new(f64::from(x), f64::from(y), f64::from(z));
        // `clipWithInteractionOverride`.
        let solid = clip(block.data.outline_shape_position(x, y, z), shape).map(|hit| {
            match clip(corner, block_shape::interaction_shape(block.data)) {
                Some(filled) if distance(&filled) < distance(&hit) => BlockHitResult {
                    face: filled.face,
                    ..hit
                },
                _ => hit,
            }
        });
        let fluid = block.data.fluid();
        let picked = match fluids {
            Fluids::None => false,
            Fluids::Sources => fluid.amount == 8 && !fluid.falling,
            Fluids::Any => fluid.kind != FluidKind::Empty,
        };
        if !picked {
            return solid;
        }
        // `FlowingFluid.getShape`.
        let covered = level.above(block_pos).data.fluid().kind == fluid.kind;
        let height = if covered {
            1.0
        } else {
            f64::from(f32::from(fluid.amount) / 9.0)
        };
        let wet = clip(corner, &[[0.0, 0.0, 0.0, 1.0, height, 1.0]]);
        match (solid, wet) {
            (Some(solid), Some(wet)) if distance(&wet) < distance(&solid) => Some(wet),
            (None, wet) => wet,
            (solid, _) => solid,
        }
    })
}

impl ItemClick<'_> {
    /// `use`, item by item.
    fn use_in(&self, level: &mut Level, held: &mut HeldAfter) -> (UseResult, Option<i32>) {
        let by = self.by;
        let when = |success: bool| (if success { SUCCESS } else { UseResult::Pass }, None);
        let name = item_id(self.stack.kind);
        match name.as_str() {
            "bow" if by.creative || self.has_projectile(false) => (CONSUME, Some(HELD)),
            // Loaded, it shoots at once.
            "crossbow" if is_charged_crossbow(self.stack) => (CONSUME, None),
            "crossbow" if by.creative || self.has_projectile(true) => (CONSUME, Some(HELD)),
            "bow" | "crossbow" => (UseResult::Fail, None),
            "trident" if self.is_nearly_broken() || (self.riptide && !self.wet) => {
                (UseResult::Fail, None)
            }
            "trident" => (CONSUME, Some(HELD)),
            "bucket" => (self.fill_bucket(level, held), None),
            "water_bucket" | "lava_bucket" => (self.empty_bucket(level, &name, held), None),
            // `MobBucketItem`: what swims is the server's to put out.
            "pufferfish_bucket"
            | "salmon_bucket"
            | "cod_bucket"
            | "tropical_fish_bucket"
            | "axolotl_bucket"
            | "tadpole_bucket" => (self.empty_bucket(level, &name, held), None),
            // A dragon's breath can be bottled too, but only the server
            // knows whose cloud it is.
            "glass_bottle" => {
                let fills = look_at(by, level, Fluids::Sources)
                    .is_some_and(|hit| level.block(hit.block_pos).is_water());
                if fills {
                    *held = by.turns_into(water_bottle());
                }
                when(fills)
            }
            "lily_pad" | "frogspawn" => self.place_on_water(level, held),
            "ender_eye" => {
                let on_frame = look_at(by, level, Fluids::None)
                    .is_some_and(|hit| level.block(hit.block_pos).is("end_portal_frame"));
                if on_frame {
                    (UseResult::Pass, None)
                } else {
                    (CONSUME, Some(0))
                }
            }
            "firework_rocket" => when(by.gliding),
            "carrot_on_a_stick" | "warped_fungus_on_a_stick" => (UseResult::Pass, None),
            "snowball" | "egg" | "blue_egg" | "brown_egg" | "ender_pearl" | "experience_bottle"
            | "splash_potion" | "lingering_potion" | "wind_charge" => {
                *held = by.uses_one();
                (SUCCESS, None)
            }
            // The server alone draws the map.
            "map" | "fishing_rod" | "written_book" | "writable_book" => (SUCCESS, None),
            "goat_horn" => match component::<Instrument>(self.stack) {
                Some(instrument) => (CONSUME, Some(instrument_ticks(&instrument))),
                None => (UseResult::Fail, None),
            },
            "knowledge_book" => {
                // Even one that teaches nothing.
                *held = by.uses_one();
                let known = component::<Recipes>(self.stack).is_some_and(|r| !r.recipes.is_empty());
                (if known { SUCCESS } else { UseResult::Fail }, None)
            }
            "spyglass" => (CONSUME, Some(1200)),
            _ if crate::ui::bundle::is_bundle(self.stack) => (SUCCESS, Some(200)),
            _ if name.ends_with("_spawn_egg") => {
                when(look_at(by, level, Fluids::Sources).is_some())
            }
            _ if name.ends_with("_boat") || name.ends_with("_raft") => (self.boat(level), None),
            _ => self.use_components(held),
        }
    }

    /// `Item.use`, and what it leaves of the stack.
    fn use_components(&self, held: &mut HeldAfter) -> (UseResult, Option<i32>) {
        let used = use_by_components(self.by, self.stack, self.worn.stack, self.worn.locked);
        match used {
            (SUCCESS, _) => *held = HeldAfter::Equipped,
            (CONSUME, None) => *held = self.by.uses_one(),
            _ => {}
        }
        used
    }

    /// `Player.getProjectile`: something in either hand, or anywhere on the
    /// player, that the weapon shoots.
    fn has_projectile(&self, rockets: bool) -> bool {
        let arrow = |stack: &ItemStackData| self.by.item_in(Some(stack), "arrows");
        let held = |stack: &ItemStackData| {
            arrow(stack) || (rockets && stack.kind == ItemKind::FireworkRocket)
        };
        self.by.hands.into_iter().flatten().any(held)
            || self.inventory.iter().any(|stack| arrow(stack))
    }

    /// `ItemStack.nextDamageWillBreak`.
    fn is_nearly_broken(&self) -> bool {
        let (Some(max), Some(damage)) = (
            component::<MaxDamage>(self.stack),
            component::<Damage>(self.stack),
        ) else {
            return false;
        };
        component::<Unbreakable>(self.stack).is_none() && damage.amount >= max.amount - 1
    }

    /// `BucketItem.use` with an empty bucket.
    fn fill_bucket(&self, level: &mut Level, held: &mut HeldAfter) -> UseResult {
        let Some(hit) = look_at(self.by, level, Fluids::Sources) else {
            return UseResult::Pass;
        };
        let BlockHitResult {
            block_pos: pos,
            face,
            ..
        } = hit;
        if !self
            .by
            .may_use_at(level, pos.relative(face), face, self.stack)
        {
            return UseResult::Fail;
        }
        // `BucketPickup.pickupBlock`.
        let block = level.block(pos);
        let filled = match block.id() {
            "lava" if block.get("level") == "0" => ItemKind::LavaBucket,
            "water" if block.get("level") == "0" => ItemKind::WaterBucket,
            "bubble_column" => ItemKind::WaterBucket,
            "powder_snow" => ItemKind::PowderSnowBucket,
            "barrier" if !self.by.creative => return UseResult::Fail,
            _ if block.on("waterlogged") => ItemKind::WaterBucket,
            _ => return UseResult::Fail,
        };
        if block.on("waterlogged") {
            level.set_block(pos, block.with_on("waterlogged", false), 3);
            if !level.can_survive(block, pos) {
                level.set_block(pos, level.air(), 3);
            }
        } else {
            level.set_block(pos, level.air(), 11);
        }
        *held = self.by.turns_into(filled.into());
        SUCCESS
    }

    /// `BucketItem.use` with a full one.
    fn empty_bucket(&self, level: &mut Level, name: &str, held: &mut HeldAfter) -> UseResult {
        let Some(hit) = look_at(self.by, level, Fluids::None) else {
            return UseResult::Pass;
        };
        let beside = hit.block_pos.relative(hit.face);
        if !self.by.may_use_at(level, beside, hit.face, self.stack) {
            return UseResult::Fail;
        }
        let fluid = if name == "lava_bucket" {
            "lava"
        } else {
            "water"
        };
        let clicked = level.block(hit.block_pos);
        let pos = if fluid == "water" && takes_water(clicked) {
            hit.block_pos
        } else {
            beside
        };
        let poured = self
            .pour(level, pos, fluid, true)
            // Not there, so before the block that was clicked.
            .or_else(|| self.pour(level, beside, fluid, false));
        if poured == Some(true) {
            if !self.by.creative {
                *held = HeldAfter::Becomes(Box::new(ItemKind::Bucket.into()));
            }
            SUCCESS
        } else {
            UseResult::Fail
        }
    }

    /// `BucketItem.emptyContents` in one cell; `None` where it goes on to
    /// the cell beside the one clicked.
    fn pour(&self, level: &mut Level, pos: BlockPos, fluid: &str, first: bool) -> Option<bool> {
        let block = level.block(pos);
        // `canBeReplaced(fluid)`.
        let gives_way = block.data.replaceable() || !block.is_solid();
        let contains = fluid == "water"
            && block.has("waterlogged")
            && block.get("type") != "double"
            && (!block.is("barrier") || self.by.creative);
        let takes = block.is_air() || ((gives_way || contains) && !(first && self.by.sneaking));
        if !takes {
            return if first { None } else { Some(false) };
        }
        if fluid == "water" && self.water_evaporates {
            return Some(true);
        }
        if fluid == "water" && takes_water(block) {
            // `placeLiquid`: only these set anything on the client.
            let id = block.id();
            if (block.has("candles") || id.ends_with("campfire")) && !block.on("waterlogged") {
                let wet = block.with_on("waterlogged", true).with_on("lit", false);
                level.set_block(pos, wet, 3);
            }
            return Some(true);
        }
        let Some(source) = level.default_of(fluid) else {
            return Some(false);
        };
        let was_source = {
            let fluid = block.data.fluid();
            fluid.amount == 8 && !fluid.falling
        };
        Some(level.set_block(pos, source, 11) || was_source)
    }

    /// `PlaceOnWaterBlockItem.use`: the block goes over the water looked at.
    fn place_on_water(&self, level: &mut Level, held: &mut HeldAfter) -> (UseResult, Option<i32>) {
        let by = self.by;
        // A miss counts as a click on the last cell in reach.
        let mut hit = look_at(by, level, Fluids::Sources).unwrap_or_else(|| {
            let ray = by.look.view_vector() * by.reach;
            let end = by.eye + ray;
            BlockHitResult {
                block_pos: BlockPos::containing(end),
                face: Direction::approximate_nearest(-ray),
                hit_point: end,
                inside: false,
            }
        });
        hit.block_pos = hit.block_pos.relative(Direction::Up);
        let placed = place(by, level, self.stack, hit);
        if placed == UseResult::Fail && component::<Consumable>(self.stack).is_some() {
            return self.use_components(held);
        }
        if placed == SUCCESS {
            *held = by.uses_one();
        }
        (placed, None)
    }

    /// `BoatItem.use`.
    fn boat(&self, level: &Level) -> UseResult {
        let by = self.by;
        let Some(hit) = look_at(by, level, Fluids::Any) else {
            return UseResult::Pass;
        };
        // The player looks out from inside something.
        let ahead = by.aabb.expand(by.look.view_vector() * 5.0).deflate(-1.0);
        let within = by.entities.iter().any(|entity| {
            entity.pick_radius.is_some_and(|radius| {
                entity.aabb.intersects(&ahead) && entity.aabb.deflate(-radius).contains(by.eye)
            })
        });
        if within {
            return UseResult::Pass;
        }
        // `EntityType.OAK_BOAT` and the rest: all of one size.
        let half = f64::from(1.375_f32) / 2.0;
        let feet = hit.hit_point;
        let boat = Aabb::new(
            feet - DVec3::new(half, 0.0, half),
            feet + DVec3::new(half, f64::from(0.5625_f32), half),
        );
        // `noCollision(boat)`, where a boat meets all that can be pushed.
        let near = boat.deflate(-1.0e-7);
        let clear = is_clear_of_blocks(
            level,
            &boat,
            &CollisionContext::entity(feet.y, false, false),
        ) && (self.climbing || !by.aabb.intersects(&near))
            && !by
                .entities
                .iter()
                .any(|e| (e.solid || e.pushable) && e.aabb.intersects(&near));
        if clear { SUCCESS } else { UseResult::Fail }
    }
}

/// `PotionContents.createItemStack(POTION, WATER)`.
fn water_bottle() -> ItemStackData {
    let bottle = ItemStack::new(ItemKind::Potion, 1).with_component(PotionContents {
        potion: Some(Potion::Water),
        ..PotionContents::new()
    });
    match bottle {
        ItemStack::Present(bottle) => bottle,
        ItemStack::Empty => ItemKind::Potion.into(),
    }
}

/// A `LiquidBlockContainer`: a waterloggable block, or a plant of the sea,
/// which takes water without a change.
fn takes_water(block: Block) -> bool {
    block.has("waterlogged")
        || matches!(block.id(), "seagrass" | "tall_seagrass")
        || growth(block.id()).is_some_and(|growth| growth.head == "kelp")
}

/// `InstrumentItem.getUseDuration`; every horn of the registry blows for
/// seven seconds.
pub(super) fn instrument_ticks(instrument: &Instrument) -> i32 {
    match &instrument.value {
        Holder::Direct(data) => (data.use_duration * 20.0).floor() as i32,
        Holder::Reference(_) => 140,
    }
}
