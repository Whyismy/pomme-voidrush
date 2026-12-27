//! What a click does in the creative inventory: vanilla's
//! `CreativeModeInventoryScreen.slotClicked`. The server isn't told of the
//! clicks there but of what comes of them: what a slot holds from now on,
//! and what is thrown into the world.

use azalea_inventory::ItemStack;
use azalea_inventory::operations::ClickType;

use super::inventory::{HOTBAR_START, PLAYER_SLOTS};
use super::menu_click::{
    CATALOG_SLOTS, ContainerKind, Menu, MenuClick, OUTSIDE, Place, grow, matches, max_stack,
    shrink, with_count,
};

/// The slot of the survival inventory tab that destroys what is put in it
/// (`destroyItemSlot`), after the player's own.
pub const TRASH: u16 = PLAYER_SLOTS as u16;

/// Something the creative inventory tells the server.
#[derive(Clone, Debug, PartialEq)]
pub enum Told {
    /// What a slot of the player's menu holds (`handleCreativeModeItemAdd`).
    Slot(u16, ItemStack),
    /// An arm swung for a stack that is dropped (`LivingEntity.drop`).
    Swing,
    /// A stack thrown into the world (`handleCreativeModeItemDrop`).
    Drop(ItemStack),
    /// Which entry of the bundle in a slot is picked, or -1.
    Bundle(u16, i32),
}

/// What the server was last told of each of the player's slots
/// (`AbstractContainerMenu.lastSlots`). It doesn't know of what a click tells
/// besides, so the next look at the slots tells that again.
#[derive(Clone, Debug)]
pub struct ToldSlots(Vec<ItemStack>);

impl Default for ToldSlots {
    fn default() -> Self {
        Self(vec![ItemStack::Empty; PLAYER_SLOTS])
    }
}

impl ToldSlots {
    /// `AbstractContainerMenu.broadcastChanges`, as the creative screen
    /// listens to it: tells of the player's `slots` that changed since.
    pub fn changes<'a>(&mut self, slots: impl IntoIterator<Item = &'a ItemStack>) -> Vec<Told> {
        let mut told = Vec::new();
        for (slot, (last, now)) in self.0.iter_mut().zip(slots).enumerate() {
            if !matches(last, now) {
                *last = now.clone();
                told.push(Told::Slot(slot as u16, now.clone()));
            }
        }
        told
    }
}

impl Menu<'_> {
    /// `slotClicked` on an item tab ([`ContainerKind::Catalog`]) or on the
    /// survival inventory's ([`ContainerKind::Player`]). `crafting` is what
    /// the player's menu has in the slots that aren't in its inventory, and
    /// `last` what the server knows of all of them.
    pub fn creative_click(
        &mut self,
        mut click: MenuClick,
        crafting: &[ItemStack],
        last: &mut ToldSlots,
    ) -> Vec<Told> {
        let mut told = Vec::new();
        if click.slot == OUTSIDE && click.input == ClickType::Pickup {
            click.input = ClickType::Throw;
        }
        if click.input == ClickType::Throw && !self.rules.can_drop {
            return told;
        }
        let slot = usize::try_from(click.slot).ok();
        if slot.is_some_and(|slot| !self.may_pickup(slot)) {
            return told;
        }
        let looks = if self.kind == ContainerKind::Catalog {
            let is_step = click.input == ClickType::QuickCraft;
            match slot {
                None if !is_step => {
                    self.throw_outside(click, &mut told);
                    false
                }
                Some(cell) if cell < CATALOG_SLOTS && !is_step => {
                    self.click_catalog(cell, click, &mut told)
                }
                _ => self.click_hotbar(slot, click, &mut told),
            }
        } else if slot == Some(usize::from(TRASH)) {
            if click.input == ClickType::QuickMove {
                for slot in 0..PLAYER_SLOTS {
                    self.set(slot, ItemStack::Empty);
                    told.push(Told::Slot(slot as u16, ItemStack::Empty));
                }
            } else {
                self.carried = ItemStack::Empty;
            }
            false
        } else {
            self.click_inventory(slot, click, &mut told)
        };
        if looks {
            let slots = (0..PLAYER_SLOTS).map(|slot| match ContainerKind::Player.place(slot) {
                Place::Inventory(index) => &self.inventory[index],
                Place::Own(own) if self.kind == ContainerKind::Player => &self.own[own],
                Place::Own(own) => crafting.get(own).unwrap_or(&ItemStack::Empty),
            });
            told.extend(last.changes(slots));
        }
        told
    }

    /// A click off the slots of an item tab, which throws what is in hand if
    /// it is off the screen.
    fn throw_outside(&mut self, click: MenuClick, told: &mut Vec<Told>) {
        if click.slot != OUTSIDE || !self.rules.can_drop {
            return;
        }
        match click.button {
            0 => throw(told, std::mem::take(&mut self.carried)),
            1 => throw(told, self.carried.split(1)),
            _ => {}
        }
    }

    /// A click on what the catalog shows, which stays as it is; whether the
    /// player's slots are looked at afterwards.
    fn click_catalog(&mut self, cell: usize, click: MenuClick, told: &mut Vec<Told>) -> bool {
        let shown = self.item(cell).as_present().cloned();
        let is_primary = click.button == 0;
        let full = shown.as_ref().map(|item| with_count(item, max_stack(item)));
        match click.input {
            ClickType::Swap => {
                let index = usize::from(click.button);
                let is_set = full.is_some();
                if let Some(full) = full {
                    self.inventory[index] = full;
                }
                return is_set;
            }
            ClickType::Clone => {
                if self.carried.is_empty() {
                    self.carried = full.unwrap_or_default();
                }
                return false;
            }
            ClickType::Throw => {
                if let (Some(item), Some(full)) = (shown, full) {
                    throw(
                        told,
                        if is_primary {
                            with_count(&item, 1)
                        } else {
                            full
                        },
                    );
                }
                return false;
            }
            _ => {}
        }
        let is_quick = click.input == ClickType::QuickMove;
        let carried = self.carried.as_present();
        match (shown, carried) {
            (Some(item), Some(carried)) if item.is_same_item_and_components(carried) => {
                if !is_primary {
                    shrink(&mut self.carried, 1);
                } else if is_quick {
                    self.carried = with_count(carried, max_stack(carried));
                } else if carried.count < max_stack(carried) {
                    grow(&mut self.carried, 1);
                }
            }
            (Some(item), None) => {
                let count = if is_quick {
                    max_stack(&item)
                } else {
                    item.count
                };
                self.carried = with_count(&item, count);
            }
            _ if is_primary => self.carried = ItemStack::Empty,
            _ => shrink(&mut self.carried, 1),
        }
        false
    }

    /// A click on the hotbar below the catalog, or a drag's start or end;
    /// whether the player's slots are looked at afterwards.
    fn click_hotbar(
        &mut self,
        slot: Option<usize>,
        click: MenuClick,
        told: &mut Vec<Told>,
    ) -> bool {
        let before = slot.map_or(ItemStack::Empty, |slot| self.item(slot).clone());
        self.click_and_drop(click, told);
        // `getQuickcraftHeader` of any click's button, a drag's or not.
        if click.button & 3 == 2 {
            for (at, stack) in self.inventory[..9].iter().enumerate() {
                told.push(Told::Slot((HOTBAR_START + at) as u16, stack.clone()));
            }
            return false;
        }
        let Some(slot) = slot else {
            return false;
        };
        // The menu itself drops nothing with something in hand.
        if click.input == ClickType::Throw
            && self.carried.is_present()
            && let Some(item) = before.as_present()
        {
            let count = if click.button == 0 { 1 } else { item.count };
            shrink(self.item_mut(slot), count);
            throw(told, with_count(item, count));
        }
        true
    }

    /// A click on the survival inventory tab, on a slot but the trash's or on
    /// none; whether the player's slots are looked at afterwards.
    fn click_inventory(
        &mut self,
        slot: Option<usize>,
        click: MenuClick,
        told: &mut Vec<Told>,
    ) -> bool {
        if click.input == ClickType::Throw {
            if let Some(slot) = slot
                && let Some(item) = self.item(slot).as_present()
            {
                let count = if click.button == 0 {
                    1
                } else {
                    max_stack(item)
                };
                let thrown = self.remove(slot, count);
                throw(told, thrown);
                told.push(Told::Slot(slot as u16, self.item(slot).clone()));
                return false;
            }
            if click.slot == OUTSIDE && self.carried.is_present() {
                throw(told, std::mem::take(&mut self.carried));
                return false;
            }
        }
        self.click_and_drop(click, told);
        true
    }

    /// `AbstractContainerMenu.clicked`. Only what is thrown there reaches the
    /// world; anything else that has no room is just gone.
    fn click_and_drop(&mut self, click: MenuClick, told: &mut Vec<Told>) {
        self.do_click(click);
        for stack in std::mem::take(&mut self.outcome.drops) {
            if click.input == ClickType::Throw {
                throw(told, stack);
            } else {
                told.push(Told::Swing);
            }
        }
    }
}

/// `Player.drop` and `handleCreativeModeItemDrop`.
fn throw(told: &mut Vec<Told>, stack: ItemStack) {
    if stack.is_present() {
        told.extend([Told::Swing, Told::Drop(stack)]);
    }
}

#[cfg(test)]
mod tests {
    use azalea_registry::builtin::ItemKind;

    use super::super::enchantments::EnchantmentRules;
    use super::super::menu_click::{MenuState, Rules, V26_3};
    use super::*;
    use crate::recipe::{ItemTags, RecipeData};

    const NOTHING: [Told; 0] = [];

    fn stack(kind: ItemKind, count: i32) -> ItemStack {
        ItemStack::new(kind, count)
    }

    /// A tab over the player's inventory, with stone, a sword and nothing
    /// else in the catalog.
    struct Tab {
        kind: ContainerKind,
        inventory: Vec<ItemStack>,
        carried: ItemStack,
        last: ToldSlots,
        can_drop: bool,
    }

    impl Tab {
        fn new(kind: ContainerKind) -> Self {
            Self {
                kind,
                inventory: vec![ItemStack::Empty; 41],
                carried: ItemStack::Empty,
                last: ToldSlots::default(),
                can_drop: true,
            }
        }

        fn click(&mut self, slot: i16, button: u8, input: ClickType) -> Vec<Told> {
            let (tags, recipes) = (ItemTags::default(), RecipeData::default());
            let enchantments = EnchantmentRules::default();
            let rules = Rules {
                protocol: V26_3,
                infinite: true,
                selected: 0,
                can_drop: self.can_drop,
                tags: &tags,
                recipes: &recipes,
                enchantments: &enchantments,
                patterns: &|_| Vec::new(),
            };
            let mut state = MenuState::new(self.kind);
            let slots = match self.kind {
                ContainerKind::Catalog => {
                    vec![stack(ItemKind::Stone, 1), stack(ItemKind::IronSword, 1)]
                }
                _ => Vec::new(),
            };
            let mut menu = Menu::new(
                self.kind,
                rules,
                &mut state,
                &slots,
                self.inventory.clone(),
                self.carried.clone(),
                0,
            );
            let click = MenuClick::new(slot, button, input);
            let told = menu.creative_click(click, &[], &mut self.last);
            let left = menu.finish();
            self.inventory = left.inventory;
            self.carried = left.carried;
            told
        }
    }

    #[test]
    fn the_catalog_gives_and_takes_back() {
        let mut tab = Tab::new(ContainerKind::Catalog);
        let mut hold = |slot, button, input| {
            assert_eq!(tab.click(slot, button, input), NOTHING);
            (tab.carried.kind(), tab.carried.count())
        };
        // One at a time, a full stack with shift, and one less by the right
        // button.
        assert_eq!(hold(0, 0, ClickType::Pickup), (ItemKind::Stone, 1));
        assert_eq!(hold(0, 0, ClickType::Pickup), (ItemKind::Stone, 2));
        assert_eq!(hold(0, 0, ClickType::QuickMove), (ItemKind::Stone, 64));
        assert_eq!(hold(0, 0, ClickType::Pickup), (ItemKind::Stone, 64));
        assert_eq!(hold(0, 1, ClickType::Pickup), (ItemKind::Stone, 63));
        assert_eq!(hold(7, 1, ClickType::Pickup), (ItemKind::Stone, 62));
        // Something else takes it back, as does an empty cell.
        assert_eq!(hold(1, 0, ClickType::Pickup), (ItemKind::Air, 0));
        assert_eq!(hold(1, 1, ClickType::Pickup), (ItemKind::IronSword, 1));
        assert_eq!(hold(1, 1, ClickType::Pickup), (ItemKind::Air, 0));
        assert_eq!(hold(0, 2, ClickType::Clone), (ItemKind::Stone, 64));
        assert_eq!(hold(1, 2, ClickType::Clone), (ItemKind::Stone, 64));
        assert_eq!(hold(7, 0, ClickType::Pickup), (ItemKind::Air, 0));
    }

    /// A key sets the slot it is for, throws a stack out of the catalog, or
    /// takes both from a slot that is there.
    #[test]
    fn keys_over_the_catalog() {
        let mut tab = Tab::new(ContainerKind::Catalog);
        let stone = |count| stack(ItemKind::Stone, count);
        assert_eq!(
            tab.click(0, 40, ClickType::Swap),
            [Told::Slot(45, stone(64))]
        );
        assert_eq!(tab.click(3, 5, ClickType::Swap), NOTHING);
        assert_eq!(
            tab.click(0, 0, ClickType::Throw),
            [Told::Swing, Told::Drop(stone(1))]
        );
        assert_eq!(
            tab.click(0, 1, ClickType::Throw),
            [Told::Swing, Told::Drop(stone(64))]
        );
        tab.can_drop = false;
        assert_eq!(tab.click(0, 1, ClickType::Throw), NOTHING);
    }

    /// What a throw tells doesn't count as told, so the next look at the
    /// slots tells it again.
    #[test]
    fn a_throw_from_the_inventory_is_told_twice() {
        let mut tab = Tab::new(ContainerKind::Player);
        let stone = |count| stack(ItemKind::Stone, count);
        tab.inventory[0] = stone(5);
        assert_eq!(
            tab.click(36, 0, ClickType::Throw),
            [Told::Swing, Told::Drop(stone(1)), Told::Slot(36, stone(4))]
        );
        assert_eq!(
            tab.click(20, 0, ClickType::Pickup),
            [Told::Slot(36, stone(4))]
        );
        assert_eq!(tab.click(20, 0, ClickType::Pickup), NOTHING);
    }

    /// The end of a drag tells of the whole hotbar, whatever it was over; and
    /// so does the third hotbar key, whose button looks the same.
    #[test]
    fn a_drag_tells_of_the_whole_hotbar() {
        let mut tab = Tab::new(ContainerKind::Catalog);
        tab.inventory[3] = stack(ItemKind::Dirt, 2);
        let told = tab.click(48, 2, ClickType::Swap);
        let empty = |at| Told::Slot(at, ItemStack::Empty);
        assert_eq!(told.len(), 9);
        assert_eq!(told[0], empty(36));
        assert_eq!(told[2], Told::Slot(38, stack(ItemKind::Dirt, 2)));
        assert_eq!(told[3], empty(39));
        assert_eq!(
            tab.click(48, 40, ClickType::Swap),
            [Told::Slot(38, stack(ItemKind::Dirt, 2))]
        );
    }

    #[test]
    fn off_the_screen_an_item_tab_throws_one_or_all() {
        let mut tab = Tab::new(ContainerKind::Catalog);
        let stone = |count| stack(ItemKind::Stone, count);
        tab.carried = stone(5);
        assert_eq!(tab.click(-1, 0, ClickType::Pickup), NOTHING);
        assert_eq!(
            tab.click(OUTSIDE, 1, ClickType::Pickup),
            [Told::Swing, Told::Drop(stone(1))]
        );
        assert_eq!(tab.click(OUTSIDE, 2, ClickType::Clone), NOTHING);
        assert_eq!(
            tab.click(OUTSIDE, 0, ClickType::Pickup),
            [Told::Swing, Told::Drop(stone(4))]
        );
        // The inventory's own throws all of it for either button.
        let mut tab = Tab::new(ContainerKind::Player);
        tab.carried = stone(5);
        assert_eq!(
            tab.click(OUTSIDE, 1, ClickType::Pickup),
            [Told::Swing, Told::Drop(stone(5))]
        );
    }

    #[test]
    fn the_trash_takes_the_stack_in_hand_or_everything() {
        let mut tab = Tab::new(ContainerKind::Player);
        tab.carried = stack(ItemKind::Stone, 5);
        tab.inventory[40] = stack(ItemKind::Shield, 1);
        assert_eq!(tab.click(TRASH as i16, 0, ClickType::Pickup), NOTHING);
        assert!(tab.carried.is_empty());
        let told = tab.click(TRASH as i16, 0, ClickType::QuickMove);
        assert_eq!(told.len(), PLAYER_SLOTS);
        assert!(tab.inventory.iter().all(ItemStack::is_empty));
    }
}
