//! What a right click does to the held stack on the client at once, before
//! the server's word on the slot comes: `ItemStack.consume`, and
//! `ItemUtils.createFilledResult` for an item turned into another.

use azalea_inventory::components::{Equippable, MaxStackSize};
use azalea_inventory::{ItemStack, ItemStackData};

use super::block_use::component;
use super::inventory::{
    ARMOR_EQUIPMENT, ARMOR_START, HOTBAR_START, Inventory, MAIN_START, OFFHAND,
};

/// The held stack after a click. Creative mode is already allowed for: what
/// it keeps is `Same`.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum HeldAfter {
    /// As it was, or changed by the server alone.
    #[default]
    Same,
    /// So many are used up.
    Used(i32),
    /// One of the stack became this: it is what the hand holds if that was
    /// the last, else it goes into the inventory.
    Becomes(Box<ItemStackData>),
    /// The stack stays and this goes into the inventory. `unless_owned`: not
    /// where one like it is there already, as creative mode has it.
    Gains {
        stack: Box<ItemStackData>,
        unless_owned: bool,
    },
    /// One is put on, and what was worn comes off
    /// (`Equippable.swapWithEquipmentSlot`).
    Equipped,
}

impl HeldAfter {
    /// Changes the inventory by it. What there is no room for is dropped by
    /// the server.
    pub fn apply(&self, inventory: &mut Inventory, selected: u8, main_hand: bool, creative: bool) {
        let main = HOTBAR_START + usize::from(selected.min(8));
        let hand = if main_hand { main } else { OFFHAND };
        match self {
            Self::Same => {}
            Self::Used(count) => {
                take(inventory, hand, *count);
            }
            Self::Becomes(result) => {
                if take(inventory, hand, 1) {
                    inventory.set_slot(hand, ItemStack::Present((**result).clone()));
                } else {
                    add(inventory, main, (**result).clone());
                }
            }
            Self::Gains {
                stack,
                unless_owned,
            } => {
                let owned = inventory.slots()[ARMOR_START..]
                    .iter()
                    .filter_map(present)
                    .any(|s| s.is_same_item_and_components(stack));
                if !(*unless_owned && owned) {
                    add(inventory, main, (**stack).clone());
                }
            }
            Self::Equipped => equip(inventory, main, hand, creative),
        }
    }
}

fn present(slot: &ItemStack) -> Option<&ItemStackData> {
    slot.as_present().filter(|stack| stack.count > 0)
}

/// `ItemStack.shrink` in a slot; whether that was the last.
fn take(inventory: &mut Inventory, slot: usize, count: i32) -> bool {
    let left = present(inventory.slot(slot)).and_then(|stack| {
        let left = stack.count - count;
        (left > 0).then(|| ItemStackData {
            count: left,
            ..stack.clone()
        })
    });
    let last = left.is_none();
    inventory.set_slot(slot, left.map_or(ItemStack::Empty, ItemStack::Present));
    last
}

/// `Inventory.add`: onto stacks like it, the held one first, then into the
/// first free slot.
fn add(inventory: &mut Inventory, main: usize, mut stack: ItemStackData) {
    let max = component::<MaxStackSize>(&stack).map_or(64, |max| max.count);
    // `Inventory` order: the hotbar, then the rows above it.
    let slots = || (HOTBAR_START..OFFHAND).chain(MAIN_START..HOTBAR_START);
    for slot in [main, OFFHAND].into_iter().chain(slots()) {
        let Some(there) = present(inventory.slot(slot)) else {
            continue;
        };
        let moved = stack.count.min(max - there.count);
        if moved > 0 && there.is_same_item_and_components(&stack) {
            let there = ItemStackData {
                count: there.count + moved,
                ..there.clone()
            };
            inventory.set_slot(slot, ItemStack::Present(there));
            stack.count -= moved;
            if stack.count == 0 {
                return;
            }
        }
    }
    let free = slots().find(|slot| present(inventory.slot(*slot)).is_none());
    if let Some(slot) = free {
        inventory.set_slot(slot, ItemStack::Present(stack));
    }
}

fn equip(inventory: &mut Inventory, main: usize, hand: usize, creative: bool) {
    let Some(held) = present(inventory.slot(hand)).cloned() else {
        return;
    };
    let slot = component::<Equippable>(&held).and_then(|equippable| {
        if equippable.slot == azalea_inventory::components::EquipmentSlot::Offhand {
            return Some(OFFHAND);
        }
        let armor = ARMOR_EQUIPMENT.iter().position(|s| *s == equippable.slot);
        armor.map(|i| ARMOR_START + i)
    });
    let Some(slot) = slot else {
        return;
    };
    let worn = present(inventory.slot(slot)).cloned();
    if held.count > 1 {
        inventory.set_slot(slot, ItemStack::Present(ItemStackData { count: 1, ..held }));
        if !creative {
            take(inventory, hand, 1);
        }
        if let Some(worn) = worn {
            add(inventory, main, worn);
        }
        return;
    }
    inventory.set_slot(slot, ItemStack::Present(held));
    if worn.is_some() || !creative {
        inventory.set_slot(hand, worn.map_or(ItemStack::Empty, ItemStack::Present));
    }
}
