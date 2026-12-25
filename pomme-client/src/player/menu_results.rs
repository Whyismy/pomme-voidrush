//! What a menu makes of what is put in it, and what taking that costs, as far
//! as vanilla's client works it out itself: an anvil's, a grindstone's, a
//! loom's and a merchant's results. The others are the server's to say, and
//! only cleared here.

use std::collections::HashMap;

use azalea_inventory::components::{
    BannerPatternLayer, BannerPatterns, CustomName, Damage, Dye, DyeColor, Enchantments, MaxDamage,
    RepairCost, Repairable, StoredEnchantments,
};
use azalea_inventory::{ItemStack, ItemStackData};
use azalea_registry::HolderSet;
use azalea_registry::builtin::ItemKind;
use azalea_registry::data::Enchantment;

use super::menu_click::{
    ContainerKind, Menu, damage, grow, is_damageable, is_enchantable, is_enchanted, matches,
    max_damage, max_stack, shrink, with_count,
};
use crate::ui::common::item_display_name;
use crate::ui::merchant::Offer;

/// `AnvilMenu.MAX_NAME_LENGTH`, in UTF-16 units.
pub const MAX_NAME_LENGTH: usize = 50;
/// An anvil's data slot for the levels it asks (`AnvilMenu.cost`).
const COST: usize = 0;
/// A loom's or a stonecutter's for what is picked, -1 for nothing.
const PICKED: usize = 0;
/// As many layers as a banner takes (`BannerPatternLayers`).
const MAX_LAYERS: usize = 6;

/// What an open anvil keeps (`AnvilMenu`).
#[derive(Clone, Debug, Default)]
pub struct AnvilMenu {
    /// How many of the second input the result takes (`repairItemCountCost`);
    /// 0 for all.
    repair_items: i32,
    only_renaming: bool,
    /// The name asked for (`itemName`), none before the first item.
    name: Option<String>,
    /// The first input as the screen last saw it (`lastSlots`).
    seen: ItemStack,
    /// Its name, until the screen's name field shows it.
    pub(super) shown: Option<String>,
}

/// What an open loom keeps (`LoomMenu`).
#[derive(Clone, Debug, Default)]
pub struct LoomMenu {
    /// The patterns on offer.
    patterns: Vec<i32>,
}

impl Menu<'_> {
    /// `Container.setChanged` of the container behind the menu's own slot
    /// `own`, which is where a menu works out its result.
    pub(super) fn own_changed(&mut self, own: usize) {
        match (self.kind, own) {
            (ContainerKind::Anvil, 0 | 1) => {
                self.look_at_anvil();
                self.make_anvil_result();
            }
            // Recipes are the server's to know.
            (ContainerKind::Smithing, 0..=2) => self.own[3] = ItemStack::Empty,
            (ContainerKind::Grindstone, 0 | 1) => {
                self.own[2] = self.grind(&self.own[0], &self.own[1]);
            }
            (ContainerKind::Cartography, _) => {
                if self.own[..2].iter().any(ItemStack::is_empty) {
                    self.own[2] = ItemStack::Empty;
                }
            }
            (ContainerKind::Loom, 0..=2) => self.loom_changed(),
            (ContainerKind::Stonecutter, 0) => {
                let input = self.own[0].kind();
                if input != self.state.stonecutter_input {
                    self.state.stonecutter_input = input;
                    self.state.data[PICKED] = -1;
                    self.own[1] = ItemStack::Empty;
                }
            }
            (ContainerKind::Merchant, _) => self.find_offer(),
            // `EnchantmentMenu.slotsChanged`: no costs, no clues.
            (ContainerKind::Enchantment, _) => {
                if !self.own[0].as_present().is_some_and(is_enchantable) {
                    self.state.data[..3].fill(0);
                    self.state.data[4..].fill(-1);
                }
            }
            _ => {}
        }
    }

    /// `slotsChanged` for the player's inventory, which a bundle tells the
    /// menu of. Some don't look which container it is.
    pub(super) fn inventory_changed(&mut self) {
        if matches!(
            self.kind,
            ContainerKind::Loom
                | ContainerKind::Stonecutter
                | ContainerKind::Cartography
                | ContainerKind::Merchant
        ) {
            self.own_changed(0);
        }
    }

    /// `Slot.onTake` of the slot with the menu's result.
    pub(super) fn take_result(&mut self, slot: usize) {
        match self.kind {
            ContainerKind::Player => self.use_ingredients(2),
            ContainerKind::CraftingTable => self.use_ingredients(3),
            ContainerKind::Anvil => self.take_anvil_result(),
            ContainerKind::Smithing => {
                for input in 0..3 {
                    if self.own[input].is_present() {
                        let mut left = self.own[input].clone();
                        shrink(&mut left, 1);
                        self.set(input, left);
                    }
                }
            }
            ContainerKind::Grindstone => {
                self.set(0, ItemStack::Empty);
                self.set(1, ItemStack::Empty);
            }
            ContainerKind::Cartography => {
                self.remove(0, 1);
                self.remove(1, 1);
                self.changed(slot);
            }
            ContainerKind::Loom => {
                self.remove(0, 1);
                self.remove(1, 1);
                if self.own[..2].iter().any(ItemStack::is_empty) {
                    self.state.data[PICKED] = -1;
                }
            }
            ContainerKind::Stonecutter => {
                if self.remove(0, 1).is_present() {
                    self.own[1] = ItemStack::Empty;
                }
            }
            ContainerKind::Merchant => self.take_trade(),
            _ => self.changed(slot),
        }
    }

    // ---- Crafting ----

    /// `ResultSlot.onTake`: one of each ingredient goes, and what it leaves
    /// behind takes its place.
    fn use_ingredients(&mut self, width: usize) {
        let filled = |cell: &usize| self.own[1 + cell].is_present();
        let cells: Vec<usize> = (0..width * width).filter(filled).collect();
        for cell in cells {
            let slot = 1 + cell;
            let left_over = crafting_remainder(self.own[slot].kind());
            self.remove(slot, 1);
            let Some(left_over) = left_over else {
                continue;
            };
            let mut left_over = ItemStack::new(left_over, 1);
            let has = &self.own[slot];
            if has.is_empty() {
                self.set(slot, left_over);
            } else if let (Some(has), Some(new)) = (has.as_present(), left_over.as_present())
                && has.is_same_item_and_components(new)
            {
                let count = has.count;
                grow(&mut left_over, count);
                self.set(slot, left_over);
            } else if !self.add_to_inventory(&mut left_over) {
                self.drop(&left_over);
            }
        }
    }

    // ---- Anvil ----

    /// `AnvilScreen.slotChanged`, for a first input the screen hasn't seen:
    /// its name field shows the item's name, which renames nothing yet.
    fn look_at_anvil(&mut self) {
        if matches(&self.own[0], &self.state.anvil.seen) {
            return;
        }
        self.state.anvil.seen = self.own[0].clone();
        let name = self.own[0].as_present().map(item_display_name);
        let name = name.unwrap_or_default();
        self.rename(&name);
        self.state.anvil.shown = Some(name);
    }

    /// `AnvilScreen.onNameChanged`: what the name field says now.
    pub fn rename(&mut self, text: &str) {
        let Some(input) = self.own[0].as_present() else {
            return;
        };
        let is_own_name =
            input.get_component::<CustomName>().is_none() && text == item_display_name(input);
        let name = if is_own_name { "" } else { text };
        // `AnvilMenu.setItemName`.
        let name: String = name.chars().filter(|c| is_chat_char(*c)).collect();
        if name.encode_utf16().count() > MAX_NAME_LENGTH
            || self.state.anvil.name.as_ref() == Some(&name)
        {
            return;
        }
        self.own[2] = named(&self.own[2], &name);
        self.state.anvil.name = Some(name.clone());
        self.make_anvil_result();
        self.outcome.renames.push(name);
    }

    fn set_anvil_cost(&mut self, cost: i32) {
        // More than a short holds is more than anyone can pay.
        self.state.data[COST] = cost.min(i32::from(i16::MAX)) as i16;
    }

    /// `AnvilMenu.createResult`.
    fn make_anvil_result(&mut self) {
        let made = self.anvil_result();
        self.state.anvil.only_renaming = false;
        let Some(made) = made else {
            self.set_anvil_cost(0);
            self.own[2] = ItemStack::Empty;
            return;
        };
        self.state.anvil.repair_items = made.repair_items;
        let mut cost = made.cost;
        let mut result = made.result;
        if made.price <= 0 {
            result = ItemStack::Empty;
        }
        let only_renaming = made.naming > 0 && made.naming == made.price;
        if only_renaming {
            cost = cost.min(39);
            self.state.anvil.only_renaming = true;
        }
        self.set_anvil_cost(cost);
        if cost >= 40 && !self.rules.infinite {
            result = ItemStack::Empty;
        }
        self.own[2] = result;
    }

    /// What the anvil's inputs make and ask; `None` where they don't go
    /// together.
    fn anvil_result(&mut self) -> Option<AnvilResult> {
        let input = self.own[0].as_present()?;
        enchantments(input)?;
        let addition = self.own[1].as_present();
        let mut result = input.clone();
        let mut enchants = enchantments(&result).unwrap_or_default();
        let repair_cost = |stack: &ItemStackData| {
            stack
                .get_component::<RepairCost>()
                .map_or(0, |cost| i64::from(cost.cost as i32))
        };
        let tax = repair_cost(input) + addition.map_or(0, repair_cost);
        let (mut price, mut repair_items) = (0, 0);

        if let Some(addition) = addition {
            let is_book = addition.get_component::<StoredEnchantments>().is_some();
            if is_damageable(&result) && self.repairs(input, addition) {
                let step = |result: &ItemStackData| damage(result).min(max_damage(result) / 4);
                if step(&result) <= 0 {
                    return self.anvil_refuses(repair_items);
                }
                while step(&result) > 0 && repair_items < addition.count {
                    let left = damage(&result) - step(&result);
                    set_damage(&mut result, left);
                    price += 1;
                    repair_items += 1;
                }
            } else {
                if !is_book && (result.kind != addition.kind || !is_damageable(&result)) {
                    return self.anvil_refuses(repair_items);
                }
                if is_damageable(&result) && !is_book {
                    let max = max_damage(&result);
                    let left = |stack| max_damage(stack) - damage(stack);
                    let whole = left(input) + left(addition) + max * 12 / 100;
                    let new_damage = (max - whole).max(0);
                    if new_damage < damage(&result) {
                        set_damage(&mut result, new_damage);
                        price += 2;
                    }
                }
                let (mut fits, mut misfits) = (false, false);
                let rules = self.rules.enchantments;
                let mut added: Vec<_> = enchantments(addition)
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                added.sort_by_key(|(id, _)| *id);
                for (id, level) in added {
                    let has = enchants.get(&id).copied().unwrap_or(0);
                    let mut level = if has == level {
                        level + 1
                    } else {
                        level.max(has)
                    };
                    let mut may = rules.supports(id, input, self.rules.tags)
                        || self.rules.infinite
                        || input.kind == ItemKind::EnchantedBook;
                    for other in enchants.keys() {
                        if *other != id && !rules.are_compatible(id, *other) {
                            may = false;
                            price += 1;
                        }
                    }
                    if !may {
                        misfits = true;
                        continue;
                    }
                    fits = true;
                    level = level.min(rules.max_level(id));
                    set_level(&mut enchants, id, level);
                    let mut each = rules.anvil_cost(id);
                    if is_book {
                        each = (each / 2).max(1);
                    }
                    price += each * level;
                    if input.count > 1 {
                        price = 40;
                    }
                }
                if misfits && !fits {
                    return self.anvil_refuses(repair_items);
                }
            }
        }

        let mut naming = 0;
        let has_name = input.get_component::<CustomName>().is_some();
        match self
            .state
            .anvil
            .name
            .as_deref()
            .filter(|name| !is_blank(name))
        {
            Some(name) if name != item_display_name(input) => {
                naming = 1;
                result = named(&result.into(), name).as_present()?.clone();
            }
            None if has_name => {
                naming = 1;
                result = named(&result.into(), "").as_present()?.clone();
            }
            _ => {}
        }
        price += naming;
        let cost = if price <= 0 {
            0
        } else {
            (tax + i64::from(price)).clamp(0, i64::from(i32::MAX)) as i32
        };
        let mut worked = repair_cost(&result);
        if let Some(addition) = addition {
            worked = worked.max(repair_cost(addition));
        }
        if naming != price || naming == 0 {
            worked = work_more(worked);
        }
        let result = ItemStack::Present(result).with_component(RepairCost {
            cost: worked as u32,
        });
        Some(AnvilResult {
            result: with_enchantments(result, enchants),
            price,
            naming,
            cost,
            repair_items,
        })
    }

    /// Inputs that make nothing, which `createResult` notices once it has
    /// started on them.
    fn anvil_refuses(&mut self, repair_items: i32) -> Option<AnvilResult> {
        self.state.anvil.repair_items = repair_items;
        None
    }

    /// `ItemStack.isValidRepairItem`.
    fn repairs(&self, stack: &ItemStackData, material: &ItemStackData) -> bool {
        stack
            .get_component::<Repairable>()
            .is_some_and(|repairable| match &repairable.items {
                HolderSet::Direct { contents } => contents.contains(&material.kind),
                HolderSet::Named { key, .. } => self.rules.has_tag(material, &key.to_string()),
            })
    }

    /// `AnvilMenu.onTake`.
    fn take_anvil_result(&mut self) {
        if !self.rules.infinite {
            let cost = i32::from(self.state.data[COST]);
            self.level = (self.level - cost).max(0);
            self.outcome.levels_spent += cost;
        }
        let repair_items = self.state.anvil.repair_items;
        if repair_items > 0 {
            let mut left = self.own[1].clone();
            shrink(&mut left, repair_items);
            self.set(1, left);
        } else if !self.state.anvil.only_renaming {
            self.set(1, ItemStack::Empty);
        }
        self.set_anvil_cost(0);
        self.set(0, ItemStack::Empty);
    }

    // ---- Grindstone ----

    /// `GrindstoneMenu.computeResult`.
    fn grind(&self, first: &ItemStack, second: &ItemStack) -> ItemStack {
        if first.count() > 1 || second.count() > 1 {
            return ItemStack::Empty;
        }
        match (first.as_present(), second.as_present()) {
            (Some(one), None) | (None, Some(one)) if is_enchanted(one) => {
                self.disenchanted(one.clone())
            }
            (Some(first), Some(second)) if first.kind == second.kind => {
                self.ground_together(first, second)
            }
            _ => ItemStack::Empty,
        }
    }

    /// `GrindstoneMenu.mergeItems`.
    fn ground_together(&self, first: &ItemStackData, second: &ItemStackData) -> ItemStack {
        let max = max_damage(first).max(max_damage(second));
        let left = |stack| max_damage(stack) - damage(stack);
        let whole = left(first) + left(second) + max * 5 / 100;
        let mut merged = first.clone();
        merged.count = 1;
        if is_damageable(first) {
            merged = with(merged, MaxDamage { amount: max });
            set_damage(&mut merged, (max - whole).max(0));
        } else {
            if max_stack(first) < 2 || first != second {
                return ItemStack::Empty;
            }
            merged.count = 2;
        }
        // `mergeEnchantsFrom`.
        if let Some(mut levels) = enchantments(&merged) {
            for (id, level) in enchantments(second).unwrap_or_default() {
                let has = levels.get(&id).copied().unwrap_or(0);
                if !self.rules.enchantments.is_curse(id) || has == 0 {
                    set_level(&mut levels, id, level.max(has));
                }
            }
            merged = match with_enchantments(merged.into(), levels) {
                ItemStack::Present(merged) => merged,
                ItemStack::Empty => return ItemStack::Empty,
            };
        }
        self.disenchanted(merged)
    }

    /// `GrindstoneMenu.removeNonCursesFrom`.
    fn disenchanted(&self, stack: ItemStackData) -> ItemStack {
        let mut curses = enchantments(&stack).unwrap_or_default();
        curses.retain(|id, _| self.rules.enchantments.is_curse(*id));
        let worked = (0..curses.len()).fold(0, |cost, _| work_more(cost));
        let is_plain_book = stack.kind == ItemKind::EnchantedBook && curses.is_empty();
        let mut stack = with_enchantments(stack.into(), curses);
        if is_plain_book && let Some(stack) = stack.as_present_mut() {
            stack.kind = ItemKind::Book;
        }
        stack.with_component(RepairCost {
            cost: worked as u32,
        })
    }

    // ---- Loom ----

    /// `LoomMenu.slotsChanged`.
    fn loom_changed(&mut self) {
        let (banner, dye) = (self.own[0].clone(), self.own[1].clone());
        let (Some(banner), true) = (banner.as_present(), dye.is_present()) else {
            self.own[3] = ItemStack::Empty;
            self.state.loom.patterns.clear();
            self.state.data[PICKED] = -1;
            return;
        };
        let picked = usize::try_from(self.state.data[PICKED]).ok();
        let picked = picked
            .and_then(|at| self.state.loom.patterns.get(at))
            .copied();
        let patterns = (self.rules.patterns)(self.own[2].as_present());
        let at = if patterns.len() == 1 {
            Some(0)
        } else {
            picked.and_then(|picked| patterns.iter().position(|pattern| *pattern == picked))
        };
        self.state.loom.patterns = patterns;
        self.state.data[PICKED] = at.map_or(-1, |at| at as i16);
        let layers = banner
            .get_component::<BannerPatterns>()
            .map_or(0, |layers| layers.patterns.len());
        match at {
            Some(_) if layers >= MAX_LAYERS => {
                self.state.data[PICKED] = -1;
                self.own[3] = ItemStack::Empty;
            }
            Some(at) => self.weave(at),
            None => self.own[3] = ItemStack::Empty,
        }
    }

    /// `LoomMenu.setupResultSlot`.
    fn weave(&mut self, at: usize) {
        let made = self.woven(at).unwrap_or_default();
        if !matches(&made, &self.own[3]) {
            self.own[3] = made;
        }
    }

    fn woven(&self, at: usize) -> Option<ItemStack> {
        let pattern = *self.state.loom.patterns.get(at)?;
        let color = dye_color(self.own[1].as_present()?)? as i32;
        let banner = with_count(self.own[0].as_present()?, 1);
        let mut layers = banner
            .get_component::<BannerPatterns>()
            .map_or_else(Vec::new, |layers| layers.patterns.clone());
        layers.push(BannerPatternLayer { pattern, color });
        Some(banner.with_component(BannerPatterns { patterns: layers }))
    }

    /// `clickMenuButton` of the menus whose client does something about it:
    /// picks a loom's pattern or a stonecutter's recipe, of `recipes` ones.
    /// Whether the server is told.
    pub fn pick(&mut self, at: usize, recipes: usize) -> bool {
        match self.kind {
            ContainerKind::Loom => {
                if at >= self.state.loom.patterns.len() {
                    return false;
                }
                self.state.data[PICKED] = at as i16;
                self.weave(at);
                true
            }
            ContainerKind::Stonecutter => {
                if self.state.data[PICKED] == at as i16 {
                    return false;
                }
                if at < recipes {
                    self.state.data[PICKED] = at as i16;
                    // What the recipe makes is the server's to say.
                    self.own[1] = ItemStack::Empty;
                }
                true
            }
            _ => true,
        }
    }

    // ---- Merchant ----

    /// `MerchantContainer.updateSellItem`: what the payments buy.
    fn find_offer(&mut self) {
        self.state.active_offer = None;
        let (first, second) = self.payments();
        if first.is_empty() {
            self.own[2] = ItemStack::Empty;
            return;
        }
        if self.state.offers.is_empty() {
            return;
        }
        let in_stock = |at: &usize| !self.state.offers[*at].is_out_of_stock();
        let found = self.offer_for(&first, &second);
        let mut active = found;
        let mut made = found.filter(in_stock);
        if made.is_none() {
            made = self.offer_for(&second, &first).filter(in_stock);
            active = made.or(active);
        }
        self.own[2] = made.map_or(ItemStack::Empty, |at| self.state.offers[at].result.clone());
        self.state.active_offer = active;
    }

    /// The payments, the only one first.
    fn payments(&self) -> (ItemStack, ItemStack) {
        if self.own[0].is_empty() {
            (self.own[1].clone(), ItemStack::Empty)
        } else {
            (self.own[0].clone(), self.own[1].clone())
        }
    }

    /// `MerchantOffers.getRecipeFor`: the picked trade, but for the first
    /// one, or else the first the payments do for.
    fn offer_for(&self, first: &ItemStack, second: &ItemStack) -> Option<usize> {
        let offers = &self.state.offers;
        let picked = self.state.picked_offer;
        let candidates = if picked > 0 && picked < offers.len() {
            picked..picked + 1
        } else {
            0..offers.len()
        };
        candidates
            .into_iter()
            .find(|at| offers[*at].is_met_by(first, second))
    }

    /// `MerchantResultSlot.mayPickup`.
    pub(super) fn can_pay(&self) -> bool {
        self.state
            .active_offer
            .and_then(|at| self.state.offers.get(at))
            .is_some_and(|offer| {
                offer.is_met_by(&self.own[0], &self.own[1])
                    || offer.is_met_by(&self.own[1], &self.own[0])
            })
    }

    /// `MerchantResultSlot.onTake`.
    fn take_trade(&mut self) {
        let Some(at) = self.state.active_offer else {
            return;
        };
        let Some(offer) = self.state.offers.get_mut(at) else {
            return;
        };
        let (mut first, mut second) = (self.own[0].clone(), self.own[1].clone());
        self.outcome.merchant_xp += offer.xp;
        if offer.take(&mut first, &mut second) || offer.take(&mut second, &mut first) {
            offer.uses += 1;
            self.set(0, first);
            self.set(1, second);
        }
    }

    /// `MerchantScreen.postButtonClick`: picks trade `at`, and moves what it
    /// costs in from the inventory (`MerchantMenu.tryMoveItems`).
    pub fn pick_offer(&mut self, at: usize) {
        self.state.picked_offer = at;
        self.find_offer();
        let Some(offer) = self.state.offers.get(at).cloned() else {
            return;
        };
        for slot in 0..2 {
            let mut old = self.own[slot].clone();
            if old.is_present() {
                if !self.move_out(&mut old) {
                    return;
                }
                self.set(slot, old);
            }
        }
        if self.own[..2].iter().any(ItemStack::is_present) {
            return;
        }
        self.pay(0, &offer.base_cost_a);
        self.pay(1, &offer.cost_b);
    }

    /// `MerchantMenu.moveFromInventoryToPaymentSlot`.
    fn pay(&mut self, slot: usize, cost: &ItemStack) {
        let Some(cost) = cost.as_present() else {
            return;
        };
        for from in 3..39 {
            let stack = self.item(from).clone();
            let Some(data) = stack.as_present().filter(|data| covers(data, cost)) else {
                continue;
            };
            let paid = self.own[slot].clone();
            if paid
                .as_present()
                .is_some_and(|paid| !paid.is_same_item_and_components(data))
            {
                continue;
            }
            let max = max_stack(data);
            let amount = (max - paid.count()).min(data.count);
            let count = paid.count() + amount;
            let mut left = stack.clone();
            shrink(&mut left, amount);
            self.set(from, left);
            self.set(slot, with_count(data, count));
            if count >= max {
                break;
            }
        }
    }
}

struct AnvilResult {
    result: ItemStack,
    price: i32,
    /// 1 where the item is given or loses a name.
    naming: i32,
    cost: i32,
    repair_items: i32,
}

impl Offer {
    /// `MerchantOffer.isOutOfStock`.
    pub fn is_out_of_stock(&self) -> bool {
        self.uses >= self.max_uses
    }

    /// `MerchantOffer.satisfiedBy`.
    fn is_met_by(&self, first: &ItemStack, second: &ItemStack) -> bool {
        let meets = |stack: &ItemStack, cost: &ItemStackData, count: i32| {
            stack
                .as_present()
                .is_some_and(|stack| covers(stack, cost) && stack.count >= count)
        };
        let Some(cost) = self.base_cost_a.as_present() else {
            return false;
        };
        meets(first, cost, self.cost_a().count())
            && match self.cost_b.as_present() {
                Some(cost) => meets(second, cost, cost.count),
                None => second.is_empty(),
            }
    }

    /// `MerchantOffer.take`.
    fn take(&self, first: &mut ItemStack, second: &mut ItemStack) -> bool {
        if !self.is_met_by(first, second) {
            return false;
        }
        shrink(first, self.cost_a().count());
        shrink(second, self.cost_b.count());
        true
    }
}

/// `ItemCost.test`.
fn covers(stack: &ItemStackData, cost: &ItemStackData) -> bool {
    stack.kind == cost.kind && stack.has_components(&cost.component_patch)
}

/// `Item.getCraftingRemainder`.
fn crafting_remainder(item: ItemKind) -> Option<ItemKind> {
    Some(match item {
        ItemKind::WaterBucket | ItemKind::LavaBucket | ItemKind::MilkBucket => ItemKind::Bucket,
        ItemKind::DragonBreath | ItemKind::HoneyBottle => ItemKind::GlassBottle,
        _ => return None,
    })
}

/// The colour a dye gives a banner's pattern.
pub(super) fn dye_color(stack: &ItemStackData) -> Option<DyeColor> {
    stack.get_component::<Dye>().map(|dye| dye.color)
}

/// The enchantments an anvil and a grindstone go by
/// (`EnchantmentHelper.getComponentType`): a book's are stored ones. `None`
/// for an item that can't have any.
fn enchantments(stack: &ItemStackData) -> Option<HashMap<Enchantment, i32>> {
    if stack.kind == ItemKind::EnchantedBook {
        let stored = stack.get_component::<StoredEnchantments>()?;
        Some(stored.into_owned().enchantments)
    } else {
        Some(stack.get_component::<Enchantments>()?.into_owned().levels)
    }
}

fn with_enchantments(stack: ItemStack, levels: HashMap<Enchantment, i32>) -> ItemStack {
    if stack.kind() == ItemKind::EnchantedBook {
        stack.with_component(StoredEnchantments {
            enchantments: levels,
        })
    } else {
        stack.with_component(Enchantments { levels })
    }
}

/// `ItemEnchantments.Mutable.set`.
fn set_level(levels: &mut HashMap<Enchantment, i32>, id: Enchantment, level: i32) {
    if level > 0 {
        levels.insert(id, level.min(255));
    } else {
        levels.remove(&id);
    }
}

/// `ItemStack.setDamageValue`.
fn set_damage(stack: &mut ItemStackData, value: i32) {
    let amount = value.clamp(0, max_damage(stack).max(0));
    *stack = with(stack.clone(), Damage { amount });
}

fn with<T>(stack: ItemStackData, component: T) -> ItemStackData
where
    T: azalea_inventory::components::EncodableDataComponent
        + azalea_inventory::components::DataComponentTrait,
{
    match ItemStack::Present(stack.clone()).with_component(component) {
        ItemStack::Present(changed) => changed,
        ItemStack::Empty => stack,
    }
}

/// The stack under a name of the player's; none for a blank one.
fn named(stack: &ItemStack, name: &str) -> ItemStack {
    let name = (!is_blank(name)).then(|| CustomName { name: name.into() });
    stack.clone().with_component::<CustomName>(name)
}

/// `StringUtil.isAllowedChatCharacter`.
fn is_chat_char(c: char) -> bool {
    c != '§' && c >= ' ' && c != '\u{7f}'
}

/// `StringUtil.isBlank`.
fn is_blank(text: &str) -> bool {
    text.chars().all(char::is_whitespace)
}

/// `AnvilMenu.calculateIncreasedRepairCost`.
fn work_more(cost: i64) -> i64 {
    (cost * 2 + 1).min(i64::from(i32::MAX))
}
