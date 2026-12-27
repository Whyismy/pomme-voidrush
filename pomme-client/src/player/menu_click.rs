//! What a click does in a container menu: vanilla's
//! `AbstractContainerMenu.doClick` and the slots of its menus.
//!
//! The client applies a click before the server has, and tells the server
//! what it made of it: which slots changed, and to what. A server that sees
//! something else come out of the click sends the slots again, and one that
//! looks for modified clients can tell by it, so the outcome has to be
//! vanilla's down to the last component.

use std::collections::HashMap;
use std::ops::Range;

use azalea_inventory::components::{
    BundleContents, Damage, Enchantable, Enchantments, EquipmentSlot, Equippable, MapId, MaxDamage,
    MaxStackSize, StoredEnchantments, Unbreakable,
};
use azalea_inventory::operations::ClickType;
use azalea_inventory::{ItemStack, ItemStackData};
use azalea_registry::builtin::{EntityKind, ItemKind};
use azalea_registry::{DataRegistry, HolderSet, Registry};

use super::enchantments::EnchantmentRules;
use super::inventory::{can_fit_inside_container_items, item_resource_name};
use super::menu_results::{AnvilMenu, LoomMenu};
use crate::recipe::{Ingredient, ItemTags, RecipeData};
use crate::ui::bundle::{self, NO_SELECTION, Sound};
use crate::ui::furnace::FurnaceVariant;
use crate::ui::merchant::Offer;

/// Which container menu a click applies to. `Chest` covers every generic 9xN
/// menu (chests, ender chests, barrels, ...).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerKind {
    /// Vanilla `InventoryMenu`: the crafting result, its grid, the armor, the
    /// inventory, the hotbar and the offhand.
    Player,
    /// Vanilla `CraftingMenu`: the result, then the grid.
    CraftingTable,
    /// Vanilla `AbstractFurnaceMenu`: what is cooked, the fuel, the result.
    Furnace(FurnaceVariant),
    Chest {
        rows: u8,
    },
    ShulkerBox,
    /// Vanilla `HopperMenu`: five slots.
    Hopper,
    /// Vanilla `DispenserMenu` (a dispenser's or a dropper's): nine.
    Dispenser,
    /// Vanilla `GrindstoneMenu`: two inputs and the result.
    Grindstone,
    /// Vanilla `CartographyTableMenu`: the map, what is added, the result.
    Cartography,
    /// Vanilla `SmithingMenu`: template, base, addition and the result.
    Smithing,
    /// Vanilla `BrewingStandMenu`: three bottles, the ingredient, the fuel.
    BrewingStand,
    /// Vanilla `StonecutterMenu`: the input and what was picked from it.
    Stonecutter,
    /// Vanilla `MerchantMenu`: two payments and what they buy.
    Merchant,
    /// Vanilla `CrafterMenu`: its nine slots, and after the inventory a
    /// result that is only shown.
    Crafter,
    /// Vanilla `BeaconMenu`: the payment.
    Beacon,
    /// Vanilla `AbstractMountInventoryMenu`: the mount's saddle and body
    /// armor, then three rows of `columns` of a chest.
    Mount {
        columns: u8,
        mount: EntityKind,
    },
    /// Vanilla `LoomMenu`: a banner, a dye, a pattern item and the result.
    Loom,
    /// Vanilla `LecternMenu`: the book alone. The inventory's slots are
    /// kept after it only so slot arithmetic holds; none is shown.
    Lectern,
    /// Vanilla `AnvilMenu`: two inputs and the result.
    Anvil,
    /// Vanilla `EnchantmentMenu`: the item and the lapis lazuli.
    Enchantment,
    /// Vanilla `CreativeModeInventoryScreen.ItemPickerMenu`: what an item tab
    /// shows of its catalog, and the hotbar.
    Catalog,
}

/// Where a menu slot's stack is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// In the menu, by its place among the menu's own slots.
    Own(usize),
    /// In the player's `Inventory`, by vanilla's index: the hotbar 0-8, the
    /// rest 9-35, the armor from feet to head 36-39, the offhand 40.
    Inventory(usize),
}

/// The cells of the creative catalog on the screen at once.
pub const CATALOG_SLOTS: usize = 45;
/// The slots of the player's `Inventory`.
const INVENTORY_SLOTS: usize = 41;
/// `Inventory.SLOT_OFFHAND`, which is also what a swap's button calls it.
pub const OFFHAND: usize = 40;
/// `Inventory.items`: the slots a stack can be added to.
const ITEM_SLOTS: usize = 36;
/// `Container.getMaxStackSize`.
const CONTAINER_LIMIT: i32 = 99;

impl ContainerKind {
    pub fn slot_count(self) -> usize {
        match self {
            // The crafter's result comes after the inventory, and so does
            // the offhand of the player's own menu.
            Self::Player | Self::Crafter => self.inv_start() + 37,
            Self::Catalog => CATALOG_SLOTS + 9,
            _ => self.inv_start() + 36,
        }
    }

    /// First menu slot backed by the player inventory; menu slot `i` maps to
    /// player inventory slot `i - inv_start() + 9` from here on.
    pub fn inv_start(self) -> usize {
        match self {
            Self::Player => 9,
            Self::CraftingTable => 10,
            Self::Chest { rows } => usize::from(rows) * 9,
            Self::ShulkerBox => 27,
            Self::Hopper | Self::BrewingStand => 5,
            Self::Dispenser | Self::Crafter => 9,
            Self::Furnace(_)
            | Self::Anvil
            | Self::Grindstone
            | Self::Cartography
            | Self::Merchant => 3,
            Self::Smithing | Self::Loom => 4,
            Self::Lectern | Self::Beacon => 1,
            Self::Mount { columns, .. } => 2 + 3 * usize::from(columns),
            Self::Enchantment | Self::Stonecutter => 2,
            Self::Catalog => CATALOG_SLOTS,
        }
    }

    /// The slot that shows what the menu makes, which nothing is put in.
    fn result_slot(self) -> Option<usize> {
        Some(match self {
            Self::Player | Self::CraftingTable => 0,
            Self::Stonecutter => 1,
            Self::Furnace(_)
            | Self::Anvil
            | Self::Grindstone
            | Self::Cartography
            | Self::Merchant => 2,
            Self::Smithing | Self::Loom => 3,
            Self::Crafter => 45,
            _ => return None,
        })
    }

    /// Whether the client works something out itself from what is put in.
    pub fn makes_results(self) -> bool {
        matches!(
            self,
            Self::Anvil
                | Self::Smithing
                | Self::Grindstone
                | Self::Cartography
                | Self::Loom
                | Self::Stonecutter
                | Self::Merchant
                | Self::Enchantment
        )
    }

    /// Whether two slots show the same container.
    pub fn shares_container(self, a: usize, b: usize) -> bool {
        let container = |slot: usize| match self.place(slot) {
            Place::Inventory(_) => 0,
            // A mount's saddle and body armor have one each.
            Place::Own(own @ 0..=1) if matches!(self, Self::Mount { .. }) => 1 + own,
            Place::Own(_) => {
                let has_own = !matches!(self, Self::Furnace(_) | Self::Merchant);
                3 + usize::from(has_own && self.result_slot() == Some(slot))
            }
        };
        container(a) == container(b)
    }

    /// What the container behind a slot cuts a stack down to
    /// (`SimpleContainer.setItem`); a crafting grid's, a result's and the
    /// player's take it as it is.
    fn container_limit(self, slot: usize) -> Option<i32> {
        let Place::Own(own) = self.place(slot) else {
            return None;
        };
        let is_result = self.result_slot() == Some(slot);
        match self {
            Self::Player | Self::CraftingTable | Self::Crafter => None,
            Self::Mount { .. } if own < 2 => None,
            Self::Furnace(_) | Self::Merchant | Self::Loom => Some(CONTAINER_LIMIT),
            Self::Beacon => Some(1),
            _ => (!is_result).then_some(CONTAINER_LIMIT),
        }
    }

    /// `stack` as it stays when it is put in `slot`.
    pub fn settle(self, slot: usize, mut stack: ItemStack) -> ItemStack {
        if let Some(stack) = stack.as_present_mut()
            && let Some(limit) = self.container_limit(slot)
        {
            stack.count = stack.count.min(limit.min(max_stack(stack)));
        }
        stack.update_empty();
        stack
    }

    /// Where the stack in menu slot `slot` is.
    pub fn place(self, slot: usize) -> Place {
        let start = self.inv_start();
        match self {
            Self::Player if (5..9).contains(&slot) => Place::Inventory(44 - slot),
            Self::Catalog if slot >= start => Place::Inventory(slot - start),
            _ if slot < start => Place::Own(slot),
            _ if slot < start + 27 => Place::Inventory(slot - start + 9),
            _ if slot < start + 36 => Place::Inventory(slot - start - 27),
            Self::Player => Place::Inventory(OFFHAND),
            _ => Place::Own(start),
        }
    }
}

/// `AbstractContainerMenu.SLOT_CLICKED_OUTSIDE`.
pub const OUTSIDE: i16 = -999;
/// What a screen calls the bare parts of its panel.
pub const NO_SLOT: i16 = -1;

/// One click, as `AbstractContainerMenu.clicked` takes it and the server is
/// told of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuClick {
    /// The slot, [`OUTSIDE`] the screen, or -1 where the screen has none.
    pub slot: i16,
    pub button: u8,
    pub input: ClickType,
}

/// What a drag over slots leaves in each (`quickcraftType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DragKind {
    /// An even share of the carried stack.
    Share = 0,
    /// A single item.
    One = 1,
    /// A full stack, with infinite materials only.
    Full = 2,
}

impl DragKind {
    fn of(id: u8) -> Option<Self> {
        Some(match id {
            0 => Self::Share,
            1 => Self::One,
            2 => Self::Full,
            _ => return None,
        })
    }

    /// `AbstractContainerMenu.getQuickCraftPlaceCount`.
    fn amount(self, slots: usize, carried: &ItemStackData) -> i32 {
        match self {
            Self::Share => carried.count / slots.max(1) as i32,
            Self::One => 1,
            Self::Full => max_stack(carried),
        }
    }
}

impl MenuClick {
    pub fn new(slot: i16, button: u8, input: ClickType) -> Self {
        Self {
            slot,
            button,
            input,
        }
    }

    /// Swaps a slot with the inventory's `to`: a hotbar slot or [`OFFHAND`].
    pub fn swap(slot: u16, to: usize) -> Self {
        Self::new(slot as i16, to as u8, ClickType::Swap)
    }

    /// The clicks of a drag over `slots`: its start, each slot, its end.
    pub fn drag(kind: DragKind, slots: &[u16]) -> impl Iterator<Item = Self> + '_ {
        let step = move |step: u8, slot| Self {
            slot,
            button: step | (kind as u8) << 2,
            input: ClickType::QuickCraft,
        };
        std::iter::once(step(0, OUTSIDE))
            .chain(slots.iter().map(move |slot| step(1, *slot as i16)))
            .chain(std::iter::once(step(2, OUTSIDE)))
    }
}

/// A drag between its start and its end.
#[derive(Clone, Debug)]
struct Drag {
    kind: DragKind,
    slots: Vec<usize>,
}

/// What an open menu keeps besides its stacks.
#[derive(Clone, Debug)]
pub struct MenuState {
    /// The menu's data values (`ClientboundContainerSetData`), e.g. furnace
    /// lit/cook progress or the anvil repair cost. Vanilla data slots are
    /// shorts; the enchanting table uses all 10 (costs, seed, clues) with -1
    /// sentinels, so values are kept sign-extended.
    pub data: [i16; 10],
    drag: Option<Drag>,
    pub anvil: AnvilMenu,
    pub loom: LoomMenu,
    /// `StonecutterMenu.input`: what the recipes on show are for.
    pub(super) stonecutter_input: ItemKind,
    /// A merchant's trades and the one picked (`MerchantContainer`).
    pub offers: Vec<Offer>,
    pub picked_offer: usize,
    pub active_offer: Option<usize>,
}

impl MenuState {
    pub fn new(kind: ContainerKind) -> Self {
        let mut data = [0; 10];
        match kind {
            // `selectedBannerPatternIndex` starts at none, as does
            // `selectedRecipeIndex`; `enchantClue` and `levelClue` too.
            ContainerKind::Loom | ContainerKind::Stonecutter => data[0] = -1,
            ContainerKind::Enchantment => data[4..].fill(-1),
            _ => {}
        }
        Self {
            data,
            drag: None,
            anvil: AnvilMenu::default(),
            loom: LoomMenu::default(),
            stonecutter_input: ItemKind::Air,
            offers: Vec::new(),
            picked_offer: 0,
            active_offer: None,
        }
    }

    /// The anvil's name field is to show another name.
    pub fn shows_name(&self) -> bool {
        self.anvil.shown.is_some()
    }
}

/// The banner patterns a loom with this pattern item offers, by their ids.
pub type Patterns<'a> = &'a dyn Fn(Option<&ItemStackData>) -> Vec<i32>;

/// What decides a click besides the menu: the player, and what the server
/// said of items.
#[derive(Clone, Copy)]
pub struct Rules<'a> {
    /// The server's version.
    pub protocol: i32,
    /// `Player.hasInfiniteMaterials`.
    pub infinite: bool,
    /// The hotbar slot in hand.
    pub selected: usize,
    /// `Player.canDropItems`.
    pub can_drop: bool,
    pub tags: &'a ItemTags,
    pub recipes: &'a RecipeData,
    pub enchantments: &'a EnchantmentRules,
    pub patterns: Patterns<'a>,
}

/// The versions whose rules differ.
const V26_1: i32 = 775;
pub const V26_3: i32 = 777;

impl Rules<'_> {
    pub(super) fn has_tag(&self, stack: &ItemStackData, tag: &str) -> bool {
        self.tags
            .get(tag)
            .is_some_and(|items| items.contains(&stack.kind.to_u32()))
    }

    /// `RecipePropertySet.test`.
    fn in_set(&self, stack: &ItemStackData, set: &str) -> bool {
        self.recipes
            .item_sets
            .get(set)
            .is_some_and(|items| items.contains(&stack.kind.to_u32()))
    }

    /// `AbstractFurnaceMenu.isFuel`.
    fn is_cooking_fuel(&self, stack: &ItemStackData) -> bool {
        if self.protocol >= V26_3
            && let Some(has) = self.sent_component(stack, "cooking_fuel")
        {
            return has;
        }
        // 26.3 marks fuel by a component, which its own woollen things have
        // by default. A burning item of the older versions is still one.
        let is_woollen = || {
            let name = item_resource_name(stack.kind);
            ["_cushion", "_wool_slab", "_wool_stairs"]
                .iter()
                .any(|end| name.ends_with(end))
        };
        self.tags.fuel().contains(&stack.kind.to_u32()) || self.protocol >= V26_3 && is_woollen()
    }

    /// `BrewingStandMenu.FuelSlot.mayPlaceItem`.
    fn is_brewing_fuel(&self, stack: &ItemStackData) -> bool {
        if self.protocol >= V26_3 {
            return self
                .sent_component(stack, "brewing_fuel")
                .unwrap_or(stack.kind == ItemKind::BlazePowder);
        }
        self.has_tag(stack, "minecraft:brewing_fuel")
    }

    /// `BrewingStandMenu.PotionSlot.mayPlace`.
    fn is_bottle(&self, stack: &ItemStackData) -> bool {
        if self.protocol >= V26_3 {
            return self.has_tag(stack, "minecraft:brewing_potion_inputs")
                || self.in_set(stack, "minecraft:brewing_input");
        }
        matches!(
            stack.kind,
            ItemKind::Potion
                | ItemKind::SplashPotion
                | ItemKind::LingeringPotion
                | ItemKind::GlassBottle
        )
    }

    /// `BrewingStandMenu.IngredientsSlot.mayPlace`; up to 26.2 the client
    /// goes by its own `PotionBrewing.isIngredient`.
    fn is_brewing_ingredient(&self, stack: &ItemStackData) -> bool {
        if self.protocol >= V26_3 {
            return self.in_set(stack, "minecraft:brewing_reagent");
        }
        BREWING_INGREDIENTS.contains(&stack.kind)
    }

    /// Whether `stack` has a component only the server's version knows, where
    /// the stack was sent with a say in it.
    fn sent_component(&self, stack: &ItemStackData, name: &str) -> Option<bool> {
        let codec = pomme_protocol::item::ItemCodec::for_protocol(self.protocol)?;
        let registry = pomme_protocol::ClientRegistry::DataComponentType;
        stack
            .component_patch
            .sent(self.protocol)
            .iter()
            .find(|sent| codec.registries().name_of(registry, sent.id) == Some(name))
            .map(|sent| sent.value.is_some())
    }

    /// `LoomMenu.isDyeItem`, and the slot's own check before 26.1.
    pub(super) fn is_loom_dye(&self, stack: &ItemStackData) -> bool {
        let has_color = super::menu_results::dye_color(stack).is_some();
        has_color && (self.protocol < V26_1 || self.has_tag(stack, "minecraft:loom_dyes"))
    }

    /// `LoomMenu.isPatternItem`, likewise.
    pub(super) fn is_loom_pattern(&self, stack: &ItemStackData) -> bool {
        use azalea_inventory::components::ProvidesBannerPatterns;
        let provides = stack.get_component::<ProvidesBannerPatterns>().is_some();
        provides && (self.protocol < V26_1 || self.has_tag(stack, "minecraft:loom_patterns"))
    }

    /// `StonecutterMenu`'s `acceptsInput`.
    fn is_cut(&self, stack: &ItemStackData) -> bool {
        self.recipes
            .stonecutter_recipes
            .iter()
            .any(|recipe| match &recipe.input {
                Ingredient::Items(items) => items.contains(&stack.kind.to_u32()),
                Ingredient::Tag(tag) => self.has_tag(stack, tag),
            })
    }

    /// `EnchantmentHelper.has` for `PREVENT_ARMOR_CHANGE`.
    fn is_bound(&self, stack: &ItemStack) -> bool {
        stack
            .get_component::<Enchantments>()
            .is_some_and(|enchantments| {
                enchantments
                    .levels
                    .keys()
                    .any(|id| self.enchantments.binds(id.protocol_id()))
            })
    }
}

/// `PotionBrewing.isIngredient` with vanilla's mixes.
const BREWING_INGREDIENTS: [ItemKind; 21] = [
    ItemKind::BlazePowder,
    ItemKind::BreezeRod,
    ItemKind::Cobweb,
    ItemKind::DragonBreath,
    ItemKind::FermentedSpiderEye,
    ItemKind::GhastTear,
    ItemKind::GlisteringMelonSlice,
    ItemKind::GlowstoneDust,
    ItemKind::GoldenCarrot,
    ItemKind::Gunpowder,
    ItemKind::MagmaCream,
    ItemKind::NetherWart,
    ItemKind::PhantomMembrane,
    ItemKind::Pufferfish,
    ItemKind::RabbitFoot,
    ItemKind::Redstone,
    ItemKind::SlimeBlock,
    ItemKind::SpiderEye,
    ItemKind::Stone,
    ItemKind::Sugar,
    ItemKind::TurtleHelmet,
];

/// What a click did that the menu's stacks don't show.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// The stacks that were dropped, each of which swings the arm.
    pub drops: Vec<ItemStack>,
    /// What an anvil's item is renamed to, which the server is told of as it
    /// happens.
    pub renames: Vec<String>,
    /// The levels an anvil took.
    pub levels_spent: i32,
    /// The experience a trade gave the merchant.
    pub merchant_xp: i32,
    pub sounds: Vec<Sound>,
}

/// An open menu: its slots, the player's inventory and the carried stack.
pub struct Menu<'a> {
    pub kind: ContainerKind,
    pub(super) rules: Rules<'a>,
    pub(super) state: &'a mut MenuState,
    /// The menu's own stacks.
    pub(super) own: Vec<ItemStack>,
    /// The player's, by vanilla's index.
    pub(super) inventory: Vec<ItemStack>,
    pub carried: ItemStack,
    /// `Player.experienceLevel`.
    pub(super) level: i32,
    pub outcome: Outcome,
}

/// What is left of a [`Menu`] once its clicks are done.
pub struct Left {
    /// The menu's stacks, slot by slot.
    pub slots: Vec<ItemStack>,
    /// The player's, by vanilla's index.
    pub inventory: Vec<ItemStack>,
    pub carried: ItemStack,
    pub outcome: Outcome,
}

impl<'a> Menu<'a> {
    /// The menu whose own stacks are the first of `slots`, over the player's
    /// `inventory` (by vanilla's index).
    pub fn new(
        kind: ContainerKind,
        rules: Rules<'a>,
        state: &'a mut MenuState,
        slots: &[ItemStack],
        inventory: Vec<ItemStack>,
        carried: ItemStack,
        level: i32,
    ) -> Self {
        let own = (0..kind.slot_count())
            .filter(|slot| matches!(kind.place(*slot), Place::Own(_)))
            .map(|slot| slots.get(slot).cloned().unwrap_or_default())
            .collect();
        let mut inventory = inventory;
        inventory.resize(INVENTORY_SLOTS, ItemStack::Empty);
        Self {
            kind,
            rules,
            state,
            own,
            inventory,
            carried,
            level,
            outcome: Outcome::default(),
        }
    }

    /// The menu's stacks, slot by slot.
    pub fn slots(&self) -> Vec<ItemStack> {
        (0..self.kind.slot_count())
            .map(|slot| self.item(slot).clone())
            .collect()
    }

    pub fn finish(self) -> Left {
        Left {
            slots: self.slots(),
            inventory: self.inventory,
            carried: self.carried,
            outcome: self.outcome,
        }
    }

    /// `Player.hasInfiniteMaterials`.
    pub fn is_infinite(&self) -> bool {
        self.rules.infinite
    }

    /// Picks an entry of the bundle in `slot`, or none.
    pub fn toggle_entry(&mut self, slot: usize, entry: i32) {
        bundle::toggle(self.item_mut(slot), entry);
    }

    /// The name an anvil's field is to show from now on, once.
    pub fn take_shown_name(&mut self) -> Option<String> {
        self.state.anvil.shown.take()
    }

    /// A copy of what a click on `index` is on.
    pub fn stack_at(&self, index: i16) -> ItemStack {
        let slot = usize::try_from(index).ok();
        let slot = slot.filter(|slot| *slot < self.kind.slot_count());
        slot.map_or(ItemStack::Empty, |slot| self.item(slot).clone())
    }

    /// `AbstractContainerMenu.clicked`, and the slots that changed by it.
    pub fn click(&mut self, click: MenuClick) -> Vec<(u16, ItemStack)> {
        let before = self.slots();
        self.do_click(click);
        let after = self.slots().into_iter().enumerate();
        after
            .zip(&before)
            .filter(|((_, after), before)| !matches(after, before))
            .map(|((slot, after), _)| (slot as u16, after))
            .collect()
    }

    /// `Slot.set`, for what the server says is in a slot, too.
    pub fn set(&mut self, slot: usize, stack: ItemStack) {
        if slot >= self.kind.slot_count() {
            return;
        }
        *self.item_mut(slot) = self.kind.settle(slot, stack);
        self.changed(slot);
    }

    /// `CrafterScreen.slotClicked`, before the click itself: one on an empty
    /// slot of a crafter shuts it or opens it. The slot, and whether it is
    /// open now.
    pub fn toggle_slot(&mut self, click: MenuClick) -> Option<(u32, bool)> {
        let slot = usize::try_from(click.slot).ok()?;
        if self.kind != ContainerKind::Crafter || slot >= 9 || self.item(slot).is_present() {
            return None;
        }
        let is_shut = self.state.data[slot] == 1;
        // What a key would bring in opens the slot for it.
        let from = self.inventory.get(usize::from(click.button));
        let is_open = match click.input {
            ClickType::Pickup if is_shut => true,
            ClickType::Pickup if self.carried.is_empty() => false,
            ClickType::Swap if is_shut && from.is_some_and(ItemStack::is_present) => true,
            _ => return None,
        };
        self.state.data[slot] = i16::from(!is_open);
        Some((slot as u32, is_open))
    }

    pub fn item(&self, slot: usize) -> &ItemStack {
        match self.kind.place(slot) {
            Place::Own(own) => &self.own[own],
            Place::Inventory(index) => &self.inventory[index],
        }
    }

    pub(super) fn item_mut(&mut self, slot: usize) -> &mut ItemStack {
        match self.kind.place(slot) {
            Place::Own(own) => &mut self.own[own],
            Place::Inventory(index) => &mut self.inventory[index],
        }
    }

    /// `AbstractContainerMenu.doClick`.
    pub(super) fn do_click(&mut self, click: MenuClick) {
        if click.input == ClickType::QuickCraft {
            self.drag(click);
            return;
        }
        if self.state.drag.take().is_some() {
            return;
        }
        let slot = usize::try_from(click.slot)
            .ok()
            .filter(|slot| *slot < self.kind.slot_count());
        let is_primary = click.button == 0;
        match (click.input, slot) {
            (ClickType::Pickup | ClickType::QuickMove, None) => {
                if click.slot == OUTSIDE && click.button <= 1 {
                    let all = self.carried.count();
                    let dropped = self.carried.split(if is_primary { all as u32 } else { 1 });
                    self.drop(&dropped);
                }
            }
            (ClickType::Pickup, Some(slot)) if click.button <= 1 => {
                if !self.bundle_click(slot, is_primary) {
                    self.pick_up_or_place(slot, is_primary);
                }
                self.changed(slot);
            }
            (ClickType::QuickMove, Some(slot)) if click.button <= 1 => {
                if self.may_pickup(slot) {
                    while let Some(moved) = self.quick_move(slot)
                        && self.item(slot).kind() == moved
                    {}
                }
            }
            (ClickType::Swap, Some(slot)) => {
                let button = usize::from(click.button);
                if button < 9 || button == OFFHAND {
                    self.swap(slot, button);
                }
            }
            (ClickType::Clone, Some(slot)) => {
                if self.rules.infinite
                    && self.carried.is_empty()
                    && let Some(stack) = self.item(slot).as_present()
                {
                    self.carried = with_count(stack, max_stack(stack));
                }
            }
            (ClickType::Throw, Some(slot)) => self.throw(slot, click.button),
            (ClickType::PickupAll, Some(slot)) => self.pick_up_all(slot, is_primary),
            _ => {}
        }
    }

    /// `doClick` for a drag: its start, a slot, or its end.
    fn drag(&mut self, click: MenuClick) {
        let (step, kind) = (click.button & 3, click.button >> 2 & 3);
        // Anything out of turn ends it.
        let drag = self.state.drag.take();
        let Some(carried) = self.carried.as_present().cloned() else {
            return;
        };
        match (drag, step) {
            (None, 0) => {
                let kind = DragKind::of(kind)
                    .filter(|kind| *kind != DragKind::Full || self.rules.infinite);
                self.state.drag = kind.map(|kind| Drag {
                    kind,
                    slots: Vec::new(),
                });
            }
            (Some(mut drag), 1) => {
                let slot = click.slot as usize;
                if slot < self.kind.slot_count()
                    && self.may_drag_to(slot, &carried)
                    && (drag.kind == DragKind::Full || carried.count > drag.slots.len() as i32)
                    && !drag.slots.contains(&slot)
                {
                    drag.slots.push(slot);
                }
                self.state.drag = Some(drag);
            }
            (Some(drag), 2) => self.end_drag(drag, &carried),
            _ => {}
        }
    }

    /// Whether a drag of `carried` takes in `slot`, as far as the slot goes.
    pub fn may_drag_to(&self, slot: usize, carried: &ItemStackData) -> bool {
        self.keeps_stacks(slot)
            && takes_more(self.item(slot), carried)
            && self.may_place(slot, carried)
    }

    /// Whether `slot` keeps what is put in it, as the creative inventory's
    /// catalog and its trash don't (`ItemPickerMenu.canDragTo`).
    fn keeps_stacks(&self, slot: usize) -> bool {
        let is_shown = self.kind == ContainerKind::Catalog && slot < CATALOG_SLOTS;
        slot < self.kind.slot_count() && !is_shown
    }

    fn end_drag(&mut self, drag: Drag, carried: &ItemStackData) {
        let count = drag.slots.len();
        match drag.slots[..] {
            [] => {}
            [slot] => self.do_click(MenuClick {
                slot: slot as i16,
                button: drag.kind as u8,
                input: ClickType::Pickup,
            }),
            _ if drag.kind != DragKind::Full && carried.count < count as i32 => {}
            _ => {
                let slots: Vec<u16> = drag.slots.iter().map(|slot| *slot as u16).collect();
                let (mut stacks, left) = self.shared_out(drag.kind, &slots, carried);
                for slot in slots {
                    if let Some(stack) = stacks.remove(&slot) {
                        self.set(usize::from(slot), stack);
                    }
                }
                self.carried = left;
            }
        }
    }

    /// What a drag of `carried` over `slots` leaves in them, and in hand.
    pub fn shared_out(
        &self,
        kind: DragKind,
        slots: &[u16],
        carried: &ItemStackData,
    ) -> (HashMap<u16, ItemStack>, ItemStack) {
        let mut left = carried.count;
        let mut stacks = HashMap::new();
        for slot in slots {
            let at = usize::from(*slot);
            if !self.may_drag_to(at, carried) {
                continue;
            }
            let had = self.item(at).count().max(0);
            let max = max_stack(carried).min(self.max_in(at, carried));
            let has = (kind.amount(slots.len(), carried) + had).min(max);
            left -= has - had;
            stacks.insert(*slot, with_count(carried, has));
        }
        (stacks, with_count(carried, left))
    }

    /// `doClick` for a plain click on a slot no bundle has a say in.
    fn pick_up_or_place(&mut self, slot: usize, all: bool) {
        let clicked = self.item(slot).clone();
        let Some(carried) = self.carried.as_present().cloned() else {
            if clicked.is_present() && self.may_pickup(slot) {
                let count = clicked.count();
                let amount = if all { count } else { (count + 1) / 2 };
                if let Some(taken) = self.try_remove(slot, amount, i32::MAX) {
                    self.carried = taken;
                    self.take(slot);
                }
            }
            return;
        };
        let amount = if all { carried.count } else { 1 };
        if clicked.is_empty() {
            self.insert_carried(slot, amount);
        } else if !self.may_pickup(slot) {
        } else if self.may_place(slot, &carried) {
            if same(&clicked, &self.carried) {
                self.insert_carried(slot, amount);
            } else if carried.count <= self.max_in(slot, &carried) {
                self.carried = clicked;
                self.set(slot, ItemStack::Present(carried));
            }
        } else if same(&clicked, &self.carried) {
            let room = max_stack(&carried) - carried.count;
            if let Some(taken) = self.try_remove(slot, clicked.count(), room) {
                grow(&mut self.carried, taken.count());
                self.take(slot);
            }
        }
    }

    fn insert_carried(&mut self, slot: usize, amount: i32) {
        let mut carried = std::mem::take(&mut self.carried);
        self.insert(slot, &mut carried, amount);
        self.carried = carried;
    }

    /// `doClick` for a stack swapped with one of the hotbar's or the offhand's.
    fn swap(&mut self, slot: usize, index: usize) {
        let held = self.inventory[index].clone();
        let clicked = self.item(slot).clone();
        let Some(stack) = held.as_present() else {
            if clicked.is_present() && self.may_pickup(slot) {
                self.inventory[index] = clicked;
                self.set(slot, ItemStack::Empty);
                self.take(slot);
            }
            return;
        };
        if clicked.is_present() && !self.may_pickup(slot) || !self.may_place(slot, stack) {
            return;
        }
        let max = self.max_in(slot, stack);
        if stack.count > max {
            let placed = self.inventory[index].split(max as u32);
            // The two are one where a hotbar slot is swapped with itself.
            let mut out = if self.kind.place(slot) == Place::Inventory(index) {
                self.inventory[index].clone()
            } else {
                clicked
            };
            self.set(slot, placed);
            if out.is_present() {
                self.take(slot);
                if !self.add_to_inventory(&mut out) {
                    self.drop(&out);
                }
            }
        } else {
            let had = clicked.is_present();
            self.inventory[index] = clicked;
            self.set(slot, held);
            if had {
                self.take(slot);
            }
        }
    }

    /// `doClick` for what is dropped from a slot.
    fn throw(&mut self, slot: usize, button: u8) {
        if self.carried.is_present() || !self.rules.can_drop {
            return;
        }
        let amount = match button {
            0 => 1,
            _ => self.item(slot).count(),
        };
        loop {
            let thrown = self.safe_take(slot, amount, i32::MAX);
            self.drop(&thrown);
            // A result slot fills again.
            let again =
                button == 1 && thrown.is_present() && self.item(slot).kind() == thrown.kind();
            if !again {
                break;
            }
        }
    }

    /// `doClick` for a double click: what matches the carried stack comes to
    /// it, from the slots that aren't full first.
    fn pick_up_all(&mut self, clicked: usize, forwards: bool) {
        if self.carried.is_empty() || self.item(clicked).is_present() && self.may_pickup(clicked) {
            return;
        }
        let count = self.kind.slot_count();
        for full_too in [false, true] {
            for at in 0..count {
                let slot = if forwards { at } else { count - 1 - at };
                let Some(carried) = self.carried.as_present().cloned() else {
                    return;
                };
                if carried.count >= max_stack(&carried) {
                    break;
                }
                let Some(stack) = self.item(slot).as_present() else {
                    continue;
                };
                let (has, is_full) = (stack.count, stack.count == max_stack(stack));
                if takes_more(self.item(slot), &carried)
                    && self.may_pickup(slot)
                    && self.gives_to_all(slot)
                    && (full_too || !is_full)
                {
                    let room = max_stack(&carried) - carried.count;
                    let taken = self.safe_take(slot, has, room);
                    grow(&mut self.carried, taken.count());
                }
            }
        }
    }

    /// `AbstractContainerMenu.canTakeItemForPickAll`.
    pub fn gives_to_all(&self, slot: usize) -> bool {
        match self.kind {
            _ if !self.keeps_stacks(slot) => false,
            ContainerKind::Merchant => false,
            ContainerKind::Player
            | ContainerKind::CraftingTable
            | ContainerKind::Smithing
            | ContainerKind::Stonecutter
            | ContainerKind::Cartography => self.kind.result_slot() != Some(slot),
            _ => true,
        }
    }

    /// `Player.drop`, whose client side is the swing of an arm.
    pub(super) fn drop(&mut self, stack: &ItemStack) {
        if stack.is_present() {
            self.outcome.drops.push(stack.clone());
        }
    }

    // ---- Slots ----

    /// `Slot.mayPlace`.
    pub fn may_place(&self, slot: usize, stack: &ItemStackData) -> bool {
        let own = match (self.kind, self.kind.place(slot)) {
            (ContainerKind::Player, Place::Inventory(index @ 36..=39)) => {
                return equips(stack, ARMOR[index - 36], EntityKind::Player);
            }
            (_, Place::Inventory(_)) => return true,
            (_, Place::Own(own)) => own,
        };
        if self.kind.result_slot() == Some(slot) {
            return false;
        }
        let rules = &self.rules;
        match (self.kind, own) {
            (ContainerKind::Furnace(_), 1) => {
                rules.is_cooking_fuel(stack) || stack.kind == ItemKind::Bucket
            }
            (ContainerKind::ShulkerBox, _) => can_fit_inside_container_items(stack.kind),
            (ContainerKind::Crafter, _) => self.state.data[own] != 1,
            (ContainerKind::Grindstone, _) => is_damageable(stack) || is_enchanted(stack),
            (ContainerKind::Cartography, 0) => stack.get_component::<MapId>().is_some(),
            (ContainerKind::Cartography, _) => matches!(
                stack.kind,
                ItemKind::Paper | ItemKind::Map | ItemKind::GlassPane
            ),
            (ContainerKind::Smithing, _) => rules.in_set(
                stack,
                [
                    "minecraft:smithing_template",
                    "minecraft:smithing_base",
                    "minecraft:smithing_addition",
                ][own],
            ),
            (ContainerKind::BrewingStand, 0..=2) => rules.is_bottle(stack),
            (ContainerKind::BrewingStand, 3) => rules.is_brewing_ingredient(stack),
            (ContainerKind::BrewingStand, _) => rules.is_brewing_fuel(stack),
            (ContainerKind::Loom, 0) => is_banner(stack),
            (ContainerKind::Loom, 1) => rules.is_loom_dye(stack),
            (ContainerKind::Loom, _) => rules.is_loom_pattern(stack),
            (ContainerKind::Enchantment, 1) => stack.kind == ItemKind::LapisLazuli,
            (ContainerKind::Beacon, _) => rules.has_tag(stack, "minecraft:beacon_payment_items"),
            (ContainerKind::Mount { mount, .. }, 0) => equips(stack, EquipmentSlot::Saddle, mount),
            (ContainerKind::Mount { mount, .. }, 1) => equips(stack, EquipmentSlot::Body, mount),
            _ => true,
        }
    }

    /// `Slot.mayPickup`.
    pub fn may_pickup(&self, slot: usize) -> bool {
        match (self.kind, self.kind.place(slot)) {
            // `ArmorSlot`: a curse of binding holds what is worn.
            (ContainerKind::Player, Place::Inventory(36..=39))
            | (ContainerKind::Mount { .. }, Place::Own(0 | 1)) => {
                self.rules.infinite || !self.rules.is_bound(self.item(slot))
            }
            (ContainerKind::Anvil, Place::Own(2)) => {
                let cost = i32::from(self.state.data[0]);
                (self.rules.infinite || self.level >= cost) && cost > 0
            }
            (ContainerKind::Merchant, Place::Own(2)) if self.rules.protocol >= V26_3 => {
                self.can_pay()
            }
            (ContainerKind::Crafter, Place::Own(9)) => false,
            _ => true,
        }
    }

    /// `Slot.allowModification`.
    fn may_modify(&self, slot: usize) -> bool {
        self.may_pickup(slot)
            && self
                .item(slot)
                .as_present()
                .is_none_or(|stack| self.may_place(slot, stack))
    }

    /// `Slot.getMaxStackSize` for `stack`.
    fn max_in(&self, slot: usize, stack: &ItemStackData) -> i32 {
        let limit = match (self.kind, self.kind.place(slot)) {
            (ContainerKind::Player, Place::Inventory(36..=39))
            | (ContainerKind::Mount { .. } | ContainerKind::Enchantment, Place::Own(0))
            | (ContainerKind::Mount { .. }, Place::Own(1))
            | (ContainerKind::Beacon, Place::Own(_))
            | (ContainerKind::BrewingStand, Place::Own(0..=2)) => 1,
            (ContainerKind::Furnace(_), Place::Own(1)) if stack.kind == ItemKind::Bucket => 1,
            _ => CONTAINER_LIMIT,
        };
        limit.min(max_stack(stack))
    }

    /// `Slot.setChanged`: what the menu does about it.
    pub(super) fn changed(&mut self, slot: usize) {
        if let Place::Own(own) = self.kind.place(slot) {
            self.own_changed(own);
        }
    }

    /// `Slot.onTake`: what goes with a stack taken from the slot.
    fn take(&mut self, slot: usize) {
        match self.kind.place(slot) {
            Place::Own(_) if self.kind.result_slot() == Some(slot) => self.take_result(slot),
            _ => self.changed(slot),
        }
    }

    /// `Container.removeItem`. A result comes out whole.
    pub(super) fn remove(&mut self, slot: usize, amount: i32) -> ItemStack {
        let is_whole = self.kind.result_slot() == Some(slot)
            && !matches!(self.kind, ContainerKind::Furnace(_) | ContainerKind::Loom);
        let item = self.item_mut(slot);
        if is_whole {
            return std::mem::take(item);
        }
        if amount <= 0 || item.is_empty() {
            return ItemStack::Empty;
        }
        let removed = item.split(amount as u32);
        self.changed(slot);
        removed
    }

    /// `Slot.tryRemove`.
    fn try_remove(&mut self, slot: usize, amount: i32, limit: i32) -> Option<ItemStack> {
        if !self.may_pickup(slot) || !self.may_modify(slot) && limit < self.item(slot).count() {
            return None;
        }
        let removed = self.remove(slot, amount.min(limit));
        if removed.is_empty() {
            return None;
        }
        if self.item(slot).is_empty() {
            self.set(slot, ItemStack::Empty);
        }
        Some(removed)
    }

    /// `Slot.safeTake`.
    fn safe_take(&mut self, slot: usize, amount: i32, limit: i32) -> ItemStack {
        let Some(taken) = self.try_remove(slot, amount, limit) else {
            return ItemStack::Empty;
        };
        self.take(slot);
        taken
    }

    /// `Slot.safeInsert`: as much of `amount` of `stack` as the slot takes.
    fn insert(&mut self, slot: usize, stack: &mut ItemStack, amount: i32) {
        let Some(data) = stack.as_present().filter(|data| self.may_place(slot, data)) else {
            return;
        };
        let has = self.item(slot).clone();
        let room = self.max_in(slot, data) - has.count();
        let amount = amount.min(data.count).min(room);
        if amount <= 0 {
            return;
        }
        if has.is_empty() {
            let placed = stack.split(amount as u32);
            self.set(slot, placed);
        } else if same(&has, stack) {
            shrink(stack, amount);
            let mut has = has;
            grow(&mut has, amount);
            self.set(slot, has);
        }
    }

    // ---- The player's inventory ----

    /// `Inventory.add`: whether `stack` went in, or some of it did. What is
    /// left stays in it.
    pub(super) fn add_to_inventory(&mut self, stack: &mut ItemStack) -> bool {
        let Some(data) = stack.as_present() else {
            return false;
        };
        if is_damaged(data) {
            if let Some(free) = self.free_slot() {
                self.inventory[free] = std::mem::take(stack);
                return true;
            }
        } else {
            let mut before;
            loop {
                before = stack.count();
                self.add_some(stack);
                if stack.is_empty() || stack.count() >= before {
                    break;
                }
            }
            if stack.count() < before {
                return true;
            }
        }
        if self.rules.infinite {
            *stack = ItemStack::Empty;
        }
        self.rules.infinite
    }

    /// `Inventory.addResource`.
    fn add_some(&mut self, stack: &mut ItemStack) {
        let Some(data) = stack.as_present().cloned() else {
            return;
        };
        let has_room = |index: &usize| {
            self.inventory[*index].as_present().is_some_and(|has| {
                has.is_same_item_and_components(&data)
                    && is_stackable(has)
                    && has.count < max_stack(has).min(CONTAINER_LIMIT)
            })
        };
        let index = [self.rules.selected, OFFHAND]
            .into_iter()
            .chain(0..ITEM_SLOTS)
            .find(has_room)
            .or_else(|| self.free_slot());
        let Some(index) = index else {
            return;
        };
        let has = self.inventory[index].count().max(0);
        let room = max_stack(&data).min(CONTAINER_LIMIT) - has;
        let amount = data.count.min(room);
        if amount > 0 {
            self.inventory[index] = with_count(&data, has + amount);
            shrink(stack, amount);
        }
    }

    /// `Inventory.getFreeSlot`.
    fn free_slot(&self) -> Option<usize> {
        (0..ITEM_SLOTS).find(|index| self.inventory[*index].is_empty())
    }

    // ---- Bundles ----

    /// `AbstractContainerMenu.tryItemClickBehaviourOverride`: whether a bundle
    /// took the click.
    fn bundle_click(&mut self, slot: usize, is_primary: bool) -> bool {
        let took = self.bundle_on_slot(slot, is_primary) || self.click_on_bundle(slot, is_primary);
        if took {
            self.inventory_changed();
        }
        took
    }

    /// `BundleItem.overrideStackedOnOther`: a carried bundle clicked on a
    /// slot.
    fn bundle_on_slot(&mut self, slot: usize, is_primary: bool) -> bool {
        let Some(mut contents) = bundle_contents(&self.carried) else {
            return false;
        };
        let clicked = self.item(slot).clone();
        if is_primary && let Some(clicked) = clicked.as_present() {
            // `BundleContents.Mutable.tryTransfer`.
            let mut taken = match bundle::room_for(&contents, clicked) {
                Some(room) => self.safe_take(slot, clicked.count, room),
                None => ItemStack::Empty,
            };
            let inserted = bundle::try_insert(&mut contents, &mut taken) > 0;
            self.outcome.sounds.push(Sound::insert(inserted));
        } else if !is_primary && clicked.is_empty() {
            if let Some(mut removed) = bundle::remove_one(&mut contents) {
                let count = removed.count();
                self.insert(slot, &mut removed, count);
                if removed.is_empty() {
                    self.outcome.sounds.push(Sound::RemoveOne);
                } else {
                    bundle::try_insert(&mut contents, &mut removed);
                }
            }
        } else {
            return false;
        }
        bundle::set_contents(&mut self.carried, contents);
        true
    }

    /// `BundleItem.overrideOtherStackedOnMe`: a click on a bundle in a slot.
    fn click_on_bundle(&mut self, slot: usize, is_primary: bool) -> bool {
        let Some(mut contents) = bundle_contents(self.item(slot)) else {
            return false;
        };
        let may_modify = self.may_modify(slot);
        if is_primary && self.carried.is_present() {
            let inserted = may_modify && bundle::try_insert(&mut contents, &mut self.carried) > 0;
            self.outcome.sounds.push(Sound::insert(inserted));
        } else if !is_primary && self.carried.is_empty() {
            if may_modify && let Some(removed) = bundle::remove_one(&mut contents) {
                self.outcome.sounds.push(Sound::RemoveOne);
                self.carried = removed;
            }
        } else {
            self.toggle_entry(slot, NO_SELECTION);
            return false;
        }
        bundle::set_contents(self.item_mut(slot), contents);
        true
    }

    // ---- Shift clicks ----

    /// `quickMoveStack`: sends the stack in `slot` to the other half of the
    /// menu, and says what item it was if there may be more to it.
    fn quick_move(&mut self, slot: usize) -> Option<ItemKind> {
        let mut stack = std::mem::take(self.item_mut(slot));
        let before = stack.as_present()?.clone();
        let end = self.send(slot, &before, &mut stack);
        *self.item_mut(slot) = stack.clone();
        if end == End::Stop {
            return None;
        }
        if stack.is_empty() {
            self.set(slot, ItemStack::Empty);
        } else {
            self.changed(slot);
        }
        if end == End::Take {
            if stack.count() == before.count {
                return None;
            }
            self.take(slot);
            // What doesn't fit in the inventory falls to the ground.
            let drops = matches!(
                (self.kind, slot),
                (ContainerKind::Player | ContainerKind::CraftingTable, 0)
                    | (ContainerKind::Stonecutter, 1)
            );
            if drops {
                self.drop(&stack);
            }
        }
        Some(before.kind)
    }

    /// Each menu's own way of sending `stack`, taken out of `slot`.
    fn send(&mut self, slot: usize, before: &ItemStackData, stack: &mut ItemStack) -> End {
        let start = self.kind.inv_start();
        let (inventory, hotbar) = (start..start + 27, start + 27..start + 36);
        let everything = start..start + 36;
        // The other of the inventory's two parts.
        let across = if hotbar.contains(&slot) {
            inventory.clone()
        } else {
            hotbar.clone()
        };
        let is_own = slot < start;
        let is_result = self.kind.result_slot() == Some(slot);
        let moved = match self.kind {
            ContainerKind::Player => {
                let wear = wear_slot(before);
                let armor = ARMOR.iter().position(|armor| Some(*armor) == wear);
                match (slot, armor) {
                    (0..=8, _) => self.move_to(stack, 9..45, slot == 0),
                    (_, Some(armor)) if self.item(8 - armor).is_empty() => {
                        self.move_to(stack, 8 - armor..9 - armor, false)
                    }
                    // The offhand's own stack is out of its slot only here.
                    (9..=44, _)
                        if wear == Some(EquipmentSlot::Offhand) && self.item(45).is_empty() =>
                    {
                        self.move_to(stack, 45..46, false)
                    }
                    (9..=44, _) => self.move_to(stack, across, false),
                    _ => self.move_to(stack, 9..45, false),
                }
            }
            ContainerKind::CraftingTable => {
                if is_own {
                    self.move_to(stack, everything, is_result)
                } else {
                    self.move_to(stack, 1..10, false) || self.move_to(stack, across, false)
                }
            }
            ContainerKind::Furnace(kind) => {
                let input = match kind {
                    FurnaceVariant::Furnace => "minecraft:furnace_input",
                    FurnaceVariant::BlastFurnace => "minecraft:blast_furnace_input",
                    FurnaceVariant::Smoker => "minecraft:smoker_input",
                };
                if is_own {
                    self.move_to(stack, everything, is_result)
                } else if self.rules.in_set(before, input) {
                    self.move_to(stack, 0..1, false)
                } else if self.rules.is_cooking_fuel(before) {
                    self.move_to(stack, 1..2, false)
                } else {
                    self.move_to(stack, across, false)
                }
            }
            // `ItemPickerMenu.quickMoveStack` does away with it.
            ContainerKind::Catalog => {
                *stack = ItemStack::Empty;
                return End::Stop;
            }
            ContainerKind::Chest { .. } | ContainerKind::ShulkerBox | ContainerKind::Hopper => {
                let moved = if is_own {
                    self.move_to(stack, everything, true)
                } else {
                    self.move_to(stack, 0..start, false)
                };
                return if moved { End::Leave } else { End::Stop };
            }
            ContainerKind::Dispenser | ContainerKind::Crafter | ContainerKind::Lectern => {
                if is_own {
                    self.move_to(stack, everything, true)
                } else {
                    self.move_to(stack, 0..start, false)
                }
            }
            ContainerKind::Grindstone => {
                if is_own {
                    self.move_to(stack, everything, is_result)
                } else if self.item(0).is_present() && self.item(1).is_present() {
                    self.move_to(stack, across, false)
                } else {
                    self.move_to(stack, 0..2, false)
                }
            }
            ContainerKind::Cartography => {
                if is_own {
                    self.move_to(stack, everything, is_result)
                } else if let Some(own) = (0..2).find(|own| self.may_place(*own, before)) {
                    self.move_to(stack, own..own + 1, false)
                } else {
                    self.move_to(stack, across, false)
                }
            }
            ContainerKind::Smithing | ContainerKind::Anvil => {
                let inputs = 0..start - 1;
                if is_own {
                    self.move_to(stack, everything, is_result)
                } else if self.kind == ContainerKind::Anvil
                    || inputs
                        .clone()
                        .any(|own| self.item(own).is_empty() && self.may_place(own, before))
                {
                    self.move_to(stack, inputs, false)
                } else {
                    self.move_to(stack, across, false)
                }
            }
            ContainerKind::BrewingStand => {
                if is_own {
                    self.move_to(stack, everything, true)
                } else if self.rules.is_brewing_fuel(before) {
                    if self.move_to(stack, 4..5, false)
                        || self.may_place(3, before) && !self.move_to(stack, 3..4, false)
                    {
                        return End::Stop;
                    }
                    true
                } else if self.may_place(3, before) {
                    self.move_to(stack, 3..4, false)
                } else if self.may_place(0, before) {
                    self.move_to(stack, 0..3, false)
                } else {
                    self.move_to(stack, across, false)
                }
            }
            ContainerKind::Stonecutter => {
                if is_own {
                    self.move_to(stack, everything, is_result)
                } else if self.rules.is_cut(before) {
                    self.move_to(stack, 0..1, false)
                } else {
                    self.move_to(stack, across, false)
                }
            }
            ContainerKind::Merchant => {
                if is_own {
                    self.move_to(stack, everything, is_result)
                } else {
                    self.move_to(stack, across, false)
                }
            }
            ContainerKind::Beacon => {
                let pays =
                    self.item(0).is_empty() && self.may_place(0, before) && before.count == 1;
                if is_own {
                    self.move_to(stack, everything, true)
                } else if pays {
                    self.move_to(stack, 0..1, false)
                } else {
                    self.move_to(stack, across, false)
                }
            }
            ContainerKind::Loom => {
                if is_own {
                    self.move_to(stack, everything, is_result)
                } else if let Some(own) = (0..3).find(|own| self.may_place(*own, before)) {
                    self.move_to(stack, own..own + 1, false)
                } else {
                    self.move_to(stack, across, false)
                }
            }
            ContainerKind::Enchantment => {
                if is_own {
                    self.move_to(stack, everything, true)
                } else if before.kind == ItemKind::LapisLazuli {
                    self.move_to(stack, 1..2, true)
                } else if self.item(0).is_empty() {
                    let one = stack.split(1);
                    self.set(0, one);
                    true
                } else {
                    false
                }
            }
            ContainerKind::Mount { .. } => {
                let takes = |own: usize| self.item(own).is_empty() && self.may_place(own, before);
                let moved = if is_own {
                    self.move_to(stack, everything, true)
                } else if takes(1) {
                    self.move_to(stack, 1..2, false)
                } else if takes(0) {
                    self.move_to(stack, 0..1, false)
                } else if self.move_to(stack, 2..start, false) {
                    true
                } else {
                    // The inventory and the hotbar trade, and that's it.
                    self.move_to(stack, across, false);
                    false
                };
                return if moved { End::Leave } else { End::Stop };
            }
        };
        if moved { End::Take } else { End::Stop }
    }

    /// Moves what a menu takes back out of a slot of its own to the inventory;
    /// whether any of it went.
    pub(super) fn move_out(&mut self, stack: &mut ItemStack) -> bool {
        let start = self.kind.inv_start();
        self.move_to(stack, start..start + 36, true)
    }

    /// `AbstractContainerMenu.moveItemStackTo`: whether any of `stack` went to
    /// `slots`, filling up what is there first.
    fn move_to(&mut self, stack: &mut ItemStack, slots: Range<usize>, backwards: bool) -> bool {
        let order = |at: usize| {
            if backwards {
                slots.end - 1 - at
            } else {
                slots.start + at
            }
        };
        let mut moved = false;
        if stack.as_present().is_some_and(is_stackable) {
            for slot in (0..slots.len()).map(order) {
                let Some(data) = stack.as_present() else {
                    break;
                };
                let Some(has) = self.item(slot).as_present() else {
                    continue;
                };
                if !has.is_same_item_and_components(data) {
                    continue;
                }
                let amount = data.count.min(self.max_in(slot, has) - has.count);
                if amount > 0 {
                    shrink(stack, amount);
                    grow(self.item_mut(slot), amount);
                    self.changed(slot);
                    moved = true;
                }
            }
        }
        for slot in (0..slots.len()).map(order) {
            let Some(data) = stack.as_present() else {
                break;
            };
            if self.item(slot).is_empty() && self.may_place(slot, data) {
                let amount = data.count.min(self.max_in(slot, data));
                let placed = stack.split(amount as u32);
                self.set(slot, placed);
                moved = true;
                break;
            }
        }
        moved
    }
}

/// How a menu's `quickMoveStack` ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// With nothing more to do.
    Stop,
    /// With the slot told it changed.
    Leave,
    /// With that and, if some of the stack went, `Slot.onTake`.
    Take,
}

/// The player's armor slots, by `EquipmentSlot.getIndex`.
const ARMOR: [EquipmentSlot; 4] = [
    EquipmentSlot::Feet,
    EquipmentSlot::Legs,
    EquipmentSlot::Chest,
    EquipmentSlot::Head,
];

/// `LivingEntity.getEquipmentSlotForItem`; `None` for the main hand.
fn wear_slot(stack: &ItemStackData) -> Option<EquipmentSlot> {
    stack.get_component::<Equippable>().map(|equip| equip.slot)
}

/// `LivingEntity.isEquippableInSlot` for a grown and tame `wearer`.
pub fn equips(stack: &ItemStackData, slot: EquipmentSlot, wearer: EntityKind) -> bool {
    stack
        .get_component::<Equippable>()
        .is_some_and(|equip| equip.slot == slot && may_wear(&equip, wearer))
}

/// `Equippable.canBeEquippedBy`.
pub fn may_wear(equippable: &Equippable, wearer: EntityKind) -> bool {
    match &equippable.allowed_entities {
        None => true,
        Some(HolderSet::Direct { contents }) => contents.contains(&wearer),
        // The default components name their wearers by tag.
        Some(HolderSet::Named { key, contents }) => {
            let has = |kinds: &[EntityKind]| kinds.contains(&wearer);
            match key.to_string().as_str() {
                "minecraft:can_equip_saddle" => has(&[
                    EntityKind::Horse,
                    EntityKind::SkeletonHorse,
                    EntityKind::ZombieHorse,
                    EntityKind::Donkey,
                    EntityKind::Mule,
                    EntityKind::Pig,
                    EntityKind::Strider,
                    EntityKind::Camel,
                    EntityKind::CamelHusk,
                    EntityKind::Nautilus,
                    EntityKind::ZombieNautilus,
                ]),
                "minecraft:can_equip_harness" => wearer == EntityKind::HappyGhast,
                "minecraft:can_wear_horse_armor" => {
                    has(&[EntityKind::Horse, EntityKind::ZombieHorse])
                }
                "minecraft:can_wear_nautilus_armor" => {
                    has(&[EntityKind::Nautilus, EntityKind::ZombieNautilus])
                }
                _ => {
                    let wearer = wearer.to_string();
                    contents.iter().any(|id| id.to_string() == wearer)
                }
            }
        }
    }
}

// ---- Stacks ----

/// `ItemStack.getMaxStackSize`.
pub fn max_stack(stack: &ItemStackData) -> i32 {
    stack
        .get_component::<MaxStackSize>()
        .map_or(1, |max| max.count)
}

/// `ItemStack.isDamageableItem`.
pub(super) fn is_damageable(stack: &ItemStackData) -> bool {
    stack.get_component::<MaxDamage>().is_some()
        && stack.get_component::<Unbreakable>().is_none()
        && stack.get_component::<Damage>().is_some()
}

/// `ItemStack.getDamageValue`.
pub(super) fn damage(stack: &ItemStackData) -> i32 {
    let damage = stack.get_component::<Damage>().map_or(0, |d| d.amount);
    damage.clamp(0, max_damage(stack).max(0))
}

pub(super) fn max_damage(stack: &ItemStackData) -> i32 {
    stack.get_component::<MaxDamage>().map_or(0, |d| d.amount)
}

/// `ItemStack.isDamaged`.
fn is_damaged(stack: &ItemStackData) -> bool {
    is_damageable(stack) && damage(stack) > 0
}

/// `ItemStack.isStackable`.
pub(super) fn is_stackable(stack: &ItemStackData) -> bool {
    max_stack(stack) > 1 && !is_damaged(stack)
}

/// `EnchantmentHelper.hasAnyEnchantments`.
pub(super) fn is_enchanted(stack: &ItemStackData) -> bool {
    stack
        .get_component::<Enchantments>()
        .is_some_and(|e| !e.levels.is_empty())
        || stack
            .get_component::<StoredEnchantments>()
            .is_some_and(|e| !e.enchantments.is_empty())
}

/// `ItemStack.isEnchantable`.
pub(super) fn is_enchantable(stack: &ItemStackData) -> bool {
    stack.get_component::<Enchantable>().is_some()
        && stack
            .get_component::<Enchantments>()
            .is_some_and(|e| e.levels.is_empty())
}

/// `BannerItem`.
pub(super) fn is_banner(stack: &ItemStackData) -> bool {
    item_resource_name(stack.kind).ends_with("_banner")
}

fn bundle_contents(stack: &ItemStack) -> Option<BundleContents> {
    let stack = stack
        .as_present()
        .filter(|stack| bundle::is_bundle(stack))?;
    bundle::contents(stack).map(std::borrow::Cow::into_owned)
}

/// `AbstractContainerMenu.canItemQuickReplace`, whether or not there is room
/// for all of `stack`.
pub fn takes_more(slot: &ItemStack, stack: &ItemStackData) -> bool {
    slot.as_present().is_none_or(|has| {
        has.is_empty() || has.is_same_item_and_components(stack) && has.count <= max_stack(stack)
    })
}

/// `ItemStack.matches`.
pub(super) fn matches(a: &ItemStack, b: &ItemStack) -> bool {
    a.is_empty() && b.is_empty() || a == b
}

/// `ItemStack.isSameItemSameComponents` for two stacks that aren't empty.
fn same(a: &ItemStack, b: &ItemStack) -> bool {
    match (a, b) {
        (ItemStack::Present(a), ItemStack::Present(b)) => a.is_same_item_and_components(b),
        _ => false,
    }
}

pub(super) fn with_count(stack: &ItemStackData, count: i32) -> ItemStack {
    let mut stack = stack.clone();
    stack.count = count;
    stack.into()
}

pub(super) fn grow(stack: &mut ItemStack, amount: i32) {
    if let Some(stack) = stack.as_present_mut() {
        stack.count += amount;
    }
    stack.update_empty();
}

pub(super) fn shrink(stack: &mut ItemStack, amount: i32) {
    grow(stack, -amount);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The player's own menu with `slots` in it, clicked by `act`.
    fn in_menu<R>(
        kind: ContainerKind,
        slots: &[(usize, ItemStack)],
        state: &mut MenuState,
        act: impl FnOnce(&mut Menu<'_>) -> R,
    ) -> (R, Left) {
        let (tags, recipes) = (ItemTags::default(), RecipeData::default());
        let enchantments = EnchantmentRules::default();
        let rules = Rules {
            protocol: V26_3,
            infinite: false,
            selected: 0,
            can_drop: true,
            tags: &tags,
            recipes: &recipes,
            enchantments: &enchantments,
            patterns: &|_| Vec::new(),
        };
        let mut menu = Menu::new(kind, rules, state, &[], Vec::new(), ItemStack::Empty, 0);
        for (slot, stack) in slots {
            menu.set(*slot, stack.clone());
        }
        let done = act(&mut menu);
        (done, menu.finish())
    }

    fn bundle(items: Vec<ItemStack>) -> ItemStack {
        ItemStack::new(ItemKind::Bundle, 1).with_component(BundleContents::new(items))
    }

    /// What `button` does to a bundle of stone and dirt with its second entry
    /// picked, in the player's menu.
    fn click_picked(button: u8) -> Left {
        let kind = ContainerKind::Player;
        let mut state = MenuState::new(kind);
        let stacks = vec![
            ItemStack::new(ItemKind::Stone, 3),
            ItemStack::new(ItemKind::Dirt, 2),
        ];
        let slots = [(9, bundle(stacks))];
        let (_, left) = in_menu(kind, &slots, &mut state, |menu| {
            menu.toggle_entry(9, 1);
            menu.click(MenuClick::new(9, button, ClickType::Pickup));
        });
        left
    }

    #[test]
    fn a_right_click_takes_the_picked_entry() {
        let left = click_picked(1);
        assert_eq!(left.carried.kind(), ItemKind::Dirt);
        assert_eq!(bundle::picked(&left.slots[9]), NO_SELECTION);
        assert_eq!(left.outcome.sounds, [Sound::RemoveOne]);
    }

    /// Taken up as it is, a bundle has none picked any more; put in another
    /// bundle it keeps what was.
    #[test]
    fn a_pick_ends_as_the_bundle_is_taken_up() {
        let left = click_picked(0);
        assert_eq!(left.carried.kind(), ItemKind::Bundle);
        assert_eq!(bundle::picked(&left.carried), NO_SELECTION);

        let kind = ContainerKind::Player;
        let mut state = MenuState::new(kind);
        let slots = [(9, bundle(vec![ItemStack::new(ItemKind::Stone, 3)]))];
        let (_, left) = in_menu(kind, &slots, &mut state, |menu| {
            menu.toggle_entry(9, 0);
            menu.carried = bundle(Vec::new());
            // Into the one in hand, and out of it somewhere else.
            menu.click(MenuClick::new(9, 0, ClickType::Pickup));
            menu.click(MenuClick::new(10, 1, ClickType::Pickup));
        });
        assert!(left.slots[9].is_empty());
        assert_eq!(bundle::picked(&left.slots[10]), 0);
    }

    /// A click opens a shut slot whatever is carried, shuts an open one only
    /// with nothing carried, and a hotbar key only ever opens.
    #[test]
    fn a_click_on_an_empty_crafter_slot_sets_its_state() {
        let kind = ContainerKind::Crafter;
        let toggled = |is_shut: bool, carries: bool, click: MenuClick| {
            let mut state = MenuState::new(kind);
            state.data[4] = i16::from(is_shut);
            // The first of the hotbar has something to bring in.
            let slots = [(36, ItemStack::new(ItemKind::Stone, 1))];
            let (toggled, _) = in_menu(kind, &slots, &mut state, |menu| {
                if carries {
                    menu.carried = ItemStack::new(ItemKind::Dirt, 1);
                }
                menu.toggle_slot(click)
            });
            assert_eq!(
                state.data[4] == 1,
                toggled.map_or(is_shut, |(_, open)| !open)
            );
            toggled.map(|(slot, is_open)| {
                assert_eq!(slot, 4);
                is_open
            })
        };
        let click = MenuClick::new(4, 0, ClickType::Pickup);
        assert_eq!(toggled(true, false, click), Some(true));
        assert_eq!(toggled(true, true, click), Some(true));
        assert_eq!(toggled(false, false, click), Some(false));
        assert_eq!(toggled(false, true, click), None);
        assert_eq!(toggled(true, false, MenuClick::swap(4, 0)), Some(true));
        assert_eq!(toggled(false, false, MenuClick::swap(4, 0)), None);
        assert_eq!(toggled(true, false, MenuClick::swap(4, 1)), None);
    }

    /// 26.3's cushions and woollen slabs and stairs burn, on 26.3 only.
    #[test]
    fn woollen_things_burn_on_26_3() {
        let kind = ContainerKind::Furnace(FurnaceVariant::Furnace);
        let mut state = MenuState::new(kind);
        let burns = |item: &str| {
            let item = item.parse().unwrap_or_else(|_| panic!("{item}"));
            ItemStackData::new(item, 1)
        };
        in_menu(kind, &[], &mut state, |menu| {
            for item in ["minecraft:red_cushion", "minecraft:red_wool_slab"] {
                assert!(menu.may_place(1, &burns(item)), "{item}");
            }
            assert!(!menu.may_place(1, &burns("minecraft:stone_slab")));
        });
    }
}
