//! The mouse and the keys over a menu's slots: vanilla's
//! `AbstractContainerScreen`, which turns presses, drags and releases into
//! the menu's clicks. With nothing in hand a press takes something up; with
//! something, the release puts it down, over every slot in between.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use azalea_inventory::ItemStack;
use azalea_inventory::operations::ClickType;
use winit::event::MouseButton;

use super::bundle::{self, NO_SELECTION};
use super::common::SLOT_SIZE;
use crate::app::input::{Action, HOTBAR_SLOTS, InputKey, KeyBindings};
use crate::player::menu_click::{
    DragKind, Menu, MenuClick, NO_SLOT, OFFHAND, OUTSIDE, V26_3, max_stack, takes_more,
};

/// The two presses of a double click are less apart than this
/// (`MouseHandler`).
const DOUBLE_CLICK: Duration = Duration::from_millis(250);

/// Something the mouse or a key did, as far as a menu's screen cares.
#[derive(Clone, Copy, Debug)]
pub enum MenuEvent {
    Press {
        button: MouseButton,
        at: (f32, f32),
        shift: bool,
        time: Instant,
    },
    Release {
        button: MouseButton,
        at: (f32, f32),
        shift: bool,
    },
    /// How far the wheel turned, in notches.
    Scroll { x: f32, y: f32 },
    /// A key, its repeats included, or a controller's button.
    Key { input: InputKey, ctrl: bool },
}

/// A part of a container screen besides its slots that takes a press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Widget {
    /// The screen sees to it itself.
    Own,
    /// One of the menu's buttons, by its number; any mouse button does.
    Menu(u32),
    /// A merchant's trade, by its place in the list.
    Trade(usize),
}

/// Where the parts of a container screen are, in pixels.
#[derive(Clone, Debug, Default)]
pub struct SlotLayout {
    /// The panel. What is off it is outside the screen.
    pub panel: [f32; 4],
    /// What else isn't outside, such as an open recipe book.
    pub beside: Vec<[f32; 4]>,
    pub slots: Vec<(u16, [f32; 4])>,
    pub widgets: Vec<([f32; 4], Widget)>,
}

impl SlotLayout {
    /// Adds a slot whose stack is drawn at (x, y); it reaches a GUI pixel
    /// further on each side (`AbstractContainerScreen.isHovering`).
    pub fn add_slot(&mut self, slot: u16, x: f32, y: f32, scale: f32) {
        let size = (SLOT_SIZE + 2.0) * scale;
        self.slots.push((slot, [x - scale, y - scale, size, size]));
    }

    pub fn slot_at(&self, at: (f32, f32)) -> Option<u16> {
        let slot = self.slots.iter().find(|(_, rect)| holds(rect, at))?;
        Some(slot.0)
    }

    /// The number of the slot at `at`, [`NO_SLOT`] or [`OUTSIDE`].
    fn index_at(&self, at: (f32, f32)) -> i16 {
        let is_outside = !holds(&self.panel, at) && !self.beside.iter().any(|r| holds(r, at));
        if is_outside {
            OUTSIDE
        } else {
            self.slot_at(at).map_or(NO_SLOT, |slot| slot as i16)
        }
    }

    fn widget_at(&self, at: (f32, f32), button: MouseButton) -> Option<Widget> {
        let takes =
            |widget: &Widget| button == MouseButton::Left || matches!(widget, Widget::Menu(_));
        let found = self.widgets.iter();
        let found = found.filter(|(rect, widget)| takes(widget) && holds(rect, at));
        found.map(|(_, widget)| *widget).next()
    }
}

pub(super) fn holds([x, y, w, h]: &[f32; 4], (at_x, at_y): (f32, f32)) -> bool {
    at_x >= *x && at_x < x + w && at_y >= *y && at_y < y + h
}

/// What a drag shows before it ends: the stacks it would leave, and what
/// would be left in hand.
#[derive(Clone, Debug, PartialEq)]
pub struct DragPreview {
    pub slots: HashMap<u16, ItemStack>,
    pub carried: ItemStack,
}

/// What the mouse and the keys work with besides the menu.
#[derive(Clone, Copy)]
pub struct Screen<'a> {
    /// As it was last drawn.
    pub layout: &'a SlotLayout,
    pub bindings: &'a KeyBindings,
    /// The server's version.
    pub protocol: i32,
}

impl Screen<'_> {
    fn binds(&self, action: Action, button: MouseButton) -> bool {
        self.bindings.matches(action, &InputKey::Mouse(button))
    }

    /// What a click calls the button (`getContainerClickButton`). The other
    /// buttons' numbers moved on by one with 26.3's window library.
    fn number(&self, button: MouseButton) -> u8 {
        let back = if self.protocol >= V26_3 { 4 } else { 3 };
        match button {
            MouseButton::Left => 0,
            MouseButton::Right => 1,
            MouseButton::Middle => 2,
            MouseButton::Back => back,
            MouseButton::Forward => back + 1,
            MouseButton::Other(number) => number.min(i8::MAX as u16) as u8,
        }
    }
}

/// Does to the menu what the mouse and the keys ask for, and tells the server
/// of it.
pub trait Actions {
    fn click(&mut self, menu: &mut Menu<'_>, click: MenuClick);
    /// Presses a part of the screen; whether it takes the press.
    fn press(&mut self, menu: &mut Menu<'_>, widget: Widget) -> bool;
    /// An entry of the bundle in `slot` is selected, or none any more.
    fn selected(&mut self, slot: u16, entry: i32);
}

/// `AbstractContainerScreen.slotClicked`. A bundle that goes elsewhere has no
/// entry selected any more (`BundleMouseActions.onSlotClicked`).
pub fn click_slot(menu: &mut Menu<'_>, click: MenuClick, actions: &mut dyn Actions) {
    if matches!(click.input, ClickType::QuickMove | ClickType::Swap)
        && let Ok(slot) = u16::try_from(click.slot)
    {
        stop_hovering(menu, slot, actions);
    }
    actions.click(menu, click);
}

/// `BundleMouseActions.onStopHovering`: a bundle the cursor is off has no
/// entry selected, which the server is told in any case.
pub fn stop_hovering(menu: &mut Menu<'_>, slot: u16, actions: &mut dyn Actions) {
    let stack = menu.stack_at(slot as i16);
    if stack.as_present().is_some_and(bundle::is_bundle) {
        toggle_entry(menu, slot, NO_SELECTION, actions);
    }
}

/// `BundleMouseActions.toggleSelectedBundleItem`.
fn toggle_entry(menu: &mut Menu<'_>, slot: u16, entry: i32, actions: &mut dyn Actions) {
    menu.toggle_entry(usize::from(slot), entry);
    actions.selected(slot, entry);
}

/// A press with a stack in hand, until the button is let go.
#[derive(Clone, Debug)]
struct Drag {
    button: MouseButton,
    kind: DragKind,
    /// The slots it went over that take the stack, in order.
    slots: Vec<u16>,
}

/// What an open menu's screen keeps of the mouse.
pub struct ContainerMouse {
    /// Where everything was drawn last; nothing before the screen was, when
    /// what comes in was not for it yet.
    layout: Option<SlotLayout>,
    /// The slot under the cursor when the screen was last drawn, which is
    /// what a key goes by (`hoveredSlot`).
    hovered: Option<u16>,
    /// `MouseHandler.activeButton`.
    held: Option<MouseButton>,
    last_press: Option<(Instant, MouseButton)>,
    /// `lastClickSlot`.
    last_slot: Option<u16>,
    /// `doubleclick`.
    is_double: bool,
    /// `skipNextRelease`: what the press did was all.
    skip_release: bool,
    /// `InventoryScreen.buttonClicked`: the recipe book's button had the
    /// press.
    pub book_toggled: bool,
    /// What the last shift-click was on (`lastQuickMoved`).
    last_quick_moved: ItemStack,
    drag: Option<Drag>,
    /// What the wheel turned short of a notch (`ScrollWheelHandler`).
    wheel: (f32, f32),
}

impl Default for ContainerMouse {
    fn default() -> Self {
        Self {
            layout: None,
            hovered: None,
            held: None,
            last_press: None,
            last_slot: None,
            is_double: false,
            // That button went down before the screen was there.
            skip_release: true,
            book_toggled: false,
            last_quick_moved: ItemStack::Empty,
            drag: None,
            wheel: (0.0, 0.0),
        }
    }
}

impl ContainerMouse {
    /// The screen was drawn, with the cursor over the slot `hovered`. The
    /// slot it is off now.
    pub fn drawn(&mut self, layout: Option<SlotLayout>, hovered: Option<u16>) -> Option<u16> {
        self.layout = layout;
        let before = std::mem::replace(&mut self.hovered, hovered);
        before.filter(|_| before != hovered)
    }

    /// The slot the cursor was over when the screen was last drawn.
    pub fn hovered(&self) -> Option<u16> {
        self.hovered
    }

    /// Where everything was drawn last, until it is drawn again.
    pub fn take_layout(&mut self) -> Option<SlotLayout> {
        self.layout.take()
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// The slots on the screen make way for others before it is drawn again.
    /// The one the cursor was on.
    pub fn lose_slots(&mut self) -> Option<u16> {
        // A press on another is no second one on the last.
        self.last_slot = Some(u16::MAX);
        self.hovered.take()
    }

    /// Leaves a drag without the slots it went over.
    pub fn restart_drag(&mut self) {
        if let Some(drag) = &mut self.drag {
            drag.slots.clear();
        }
    }

    /// The button that is down, by the press last seen.
    pub fn held(&self) -> Option<MouseButton> {
        self.held
    }

    /// The button was let go over something that has nothing to do with the
    /// slots.
    pub fn let_go(&mut self) {
        self.held = None;
    }

    /// The recipe book had the press, or on a screen too narrow for both all
    /// there is of it.
    pub fn press_elsewhere(&mut self, button: MouseButton, time: Instant) -> bool {
        let is_double = self.last_press.is_some_and(|(last, with)| {
            with == button && time.saturating_duration_since(last) < DOUBLE_CLICK
        });
        self.last_press = Some((time, button));
        self.held = Some(button);
        is_double
    }

    /// `mouseClicked`.
    pub fn press(
        &mut self,
        menu: &mut Menu<'_>,
        screen: Screen<'_>,
        (button, at): (MouseButton, (f32, f32)),
        shift: bool,
        time: Instant,
        actions: &mut dyn Actions,
    ) {
        let is_double = self.press_elsewhere(button, time);
        if let Some(widget) = screen.layout.widget_at(at, button)
            && actions.press(menu, widget)
        {
            return;
        }

        let slot = screen.layout.slot_at(at);
        self.is_double = is_double && self.last_slot == slot;
        self.last_slot = slot;
        self.skip_release = false;
        let clones = menu.is_infinite() && screen.binds(Action::PickBlock, button);
        if !clones && !matches!(button, MouseButton::Left | MouseButton::Right) {
            self.swap_with_button(menu, screen, button, actions);
            return;
        }
        let index = screen.layout.index_at(at);
        if index == NO_SLOT || self.drag.is_some() {
            return;
        }
        if menu.carried.is_present() {
            self.drag = Some(Drag {
                button,
                kind: match button {
                    MouseButton::Left => DragKind::Share,
                    MouseButton::Right => DragKind::One,
                    _ => DragKind::Full,
                },
                slots: Vec::new(),
            });
            return;
        }
        let input = if clones {
            ClickType::Clone
        } else if index == OUTSIDE {
            ClickType::Throw
        } else if shift {
            self.last_quick_moved = menu.stack_at(index);
            ClickType::QuickMove
        } else {
            ClickType::Pickup
        };
        let button = screen.number(button);
        click_slot(menu, MenuClick::new(index, button, input), actions);
        self.skip_release = true;
    }

    /// `checkHotbarMouseClicked`: every hotbar key that is this button.
    fn swap_with_button(
        &self,
        menu: &mut Menu<'_>,
        screen: Screen<'_>,
        button: MouseButton,
        actions: &mut dyn Actions,
    ) {
        let Some(slot) = self.hovered else { return };
        if menu.carried.is_present() {
            return;
        }
        if screen.binds(Action::SwapOffhand, button) {
            click_slot(menu, MenuClick::swap(slot, OFFHAND), actions);
            return;
        }
        for (hotbar, action) in HOTBAR_SLOTS.into_iter().enumerate() {
            if screen.binds(action, button) {
                click_slot(menu, MenuClick::swap(slot, hotbar), actions);
            }
        }
    }

    /// `mouseDragged`, once in a frame the cursor moved in: a drag takes in
    /// the slot under it.
    pub fn moved(&mut self, menu: &Menu<'_>, layout: &SlotLayout, at: (f32, f32)) {
        let (Some(drag), true) = (&mut self.drag, self.held.is_some()) else {
            return;
        };
        let (Some(slot), Some(carried)) = (layout.slot_at(at), menu.carried.as_present()) else {
            return;
        };
        let has_more = drag.kind == DragKind::Full || carried.count > drag.slots.len() as i32;
        if has_more && !drag.slots.contains(&slot) && menu.may_drag_to(usize::from(slot), carried) {
            drag.slots.push(slot);
        }
    }

    /// `mouseReleased`.
    pub fn release(
        &mut self,
        menu: &mut Menu<'_>,
        screen: Screen<'_>,
        (button, at): (MouseButton, (f32, f32)),
        shift: bool,
        actions: &mut dyn Actions,
    ) {
        self.held = None;
        if std::mem::take(&mut self.book_toggled) {
            return;
        }
        let slot = screen.layout.slot_at(at);
        let index = screen.layout.index_at(at);
        let number = screen.number(button);
        if self.is_double
            && button == MouseButton::Left
            && let Some(slot) = slot
            && menu.gives_to_all(usize::from(slot))
        {
            if shift {
                self.quick_move_like(menu, usize::from(slot), number, actions);
            } else {
                let all = MenuClick::new(index, number, ClickType::PickupAll);
                click_slot(menu, all, actions);
            }
            self.is_double = false;
            self.drag = None;
            return;
        }
        if self.drag.as_ref().is_some_and(|drag| drag.button != button) {
            self.drag = None;
            self.skip_release = true;
            return;
        }
        if std::mem::take(&mut self.skip_release) {
            return;
        }
        let drag = self.drag.take();
        if let Some(drag) = drag.filter(|drag| !drag.slots.is_empty()) {
            for step in MenuClick::drag(drag.kind, &drag.slots) {
                click_slot(menu, step, actions);
            }
        } else if menu.carried.is_present() {
            let input = if screen.binds(Action::PickBlock, button) {
                ClickType::Clone
            } else if shift && index != OUTSIDE {
                self.last_quick_moved = menu.stack_at(index);
                ClickType::QuickMove
            } else {
                ClickType::Pickup
            };
            click_slot(menu, MenuClick::new(index, number, input), actions);
        }
    }

    /// `mouseScrolled`: the wheel goes through the entries of the bundle under
    /// the cursor, if there is one.
    pub fn scrolled(
        &mut self,
        menu: &mut Menu<'_>,
        by: (f32, f32),
        actions: &mut dyn Actions,
    ) -> bool {
        let Some(slot) = self.hovered else {
            return false;
        };
        let stack = menu.stack_at(slot as i16);
        let shown = stack
            .as_present()
            .filter(|stack| bundle::is_bundle(stack))
            .and_then(bundle::contents)
            .map_or(0, |contents| bundle::shown_count(contents.items.len()));
        if shown == 0 {
            return false;
        }
        let wheel = bundle::whole_notches(&mut self.wheel, by);
        let selected = bundle::picked(&stack);
        let next = bundle::next_selection(wheel, selected, shown);
        if next != selected {
            toggle_entry(menu, slot, next, actions);
        }
        true
    }

    /// A double shift-click moves everything like what the first one took
    /// out of the same container.
    fn quick_move_like(
        &self,
        menu: &mut Menu<'_>,
        clicked: usize,
        button: u8,
        actions: &mut dyn Actions,
    ) {
        let Some(like) = self.last_quick_moved.as_present() else {
            return;
        };
        for slot in 0..menu.kind.slot_count() {
            let stack = menu.item(slot);
            if stack.is_present()
                && takes_more(stack, like)
                && menu.may_pickup(slot)
                && menu.kind.shares_container(slot, clicked)
            {
                let one = MenuClick::new(slot as i16, button, ClickType::QuickMove);
                click_slot(menu, one, actions);
            }
        }
    }

    /// `checkHotbarKeyPressed`: a key for a hotbar slot or the offhand swaps
    /// what is under the cursor with that, with nothing in hand. Whether it
    /// was one.
    pub fn swap_key(
        &self,
        menu: &mut Menu<'_>,
        bindings: &KeyBindings,
        input: InputKey,
        actions: &mut dyn Actions,
    ) -> bool {
        let Some(slot) = self.hovered.filter(|_| menu.carried.is_empty()) else {
            return false;
        };
        let is = |action: Action| bindings.matches(action, &input);
        let to = if is(Action::SwapOffhand) {
            Some(OFFHAND)
        } else {
            HOTBAR_SLOTS.into_iter().position(is)
        };
        let Some(to) = to else { return false };
        click_slot(menu, MenuClick::swap(slot, to), actions);
        true
    }

    /// `keyPressed`, for a key no text field took.
    pub fn key(
        &self,
        menu: &mut Menu<'_>,
        bindings: &KeyBindings,
        input: InputKey,
        ctrl: bool,
        actions: &mut dyn Actions,
    ) {
        self.swap_key(menu, bindings, input, actions);
        let Some(slot) = self.hovered else { return };
        if menu.stack_at(slot as i16).is_empty() {
            return;
        }
        let is = |action: Action| bindings.matches(action, &input);
        if is(Action::PickBlock) {
            let clone = MenuClick::new(slot as i16, 0, ClickType::Clone);
            click_slot(menu, clone, actions);
        } else if is(Action::DropItem) {
            let throw = MenuClick::new(slot as i16, ctrl.into(), ClickType::Throw);
            click_slot(menu, throw, actions);
        }
    }

    /// What the drag shows, once it is over a slot (`extractSlot`). Slots
    /// that don't take the stack any more are left out of it from here on.
    pub fn preview(&mut self, menu: &Menu<'_>) -> Option<DragPreview> {
        let drag = self.drag.as_mut()?;
        let carried = menu.carried.as_present()?;
        match drag.slots[..] {
            [] => None,
            // Over a single slot it shows none.
            [only] => Some(DragPreview {
                slots: HashMap::from([(only, ItemStack::Empty)]),
                carried: menu.carried.clone(),
            }),
            _ => {
                let takes = |slot: &u16| takes_more(menu.item(usize::from(*slot)), carried);
                drag.slots.retain(takes);
                let (slots, mut left) = menu.shared_out(drag.kind, &drag.slots, carried);
                if drag.kind == DragKind::Full {
                    let mut full = carried.clone();
                    full.count = max_stack(carried);
                    left = full.into();
                }
                Some(DragPreview {
                    slots,
                    carried: left,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use azalea_registry::builtin::ItemKind;

    use super::*;
    use crate::player::enchantments::EnchantmentRules;
    use crate::player::menu_click::{ContainerKind, MenuState, Rules};
    use crate::recipe::{ItemTags, RecipeData};

    /// A chest of a row over the inventory, with the slots on one line from
    /// (0, 0), 18 apart, and all of it on a panel 1000 wide.
    struct Chest {
        mouse: ContainerMouse,
        slots: Vec<ItemStack>,
        inventory: Vec<ItemStack>,
        carried: ItemStack,
        layout: SlotLayout,
        bindings: KeyBindings,
        infinite: bool,
        now: Instant,
    }

    type Clicks = Vec<(i16, u8, ClickType)>;

    /// Lists what is done, and does it.
    #[derive(Default)]
    struct Record {
        clicks: Clicks,
        pressed: Vec<Widget>,
        refuses: bool,
        selected: Vec<(u16, i32)>,
    }

    impl Actions for Record {
        fn click(&mut self, menu: &mut Menu<'_>, click: MenuClick) {
            menu.click(click);
            self.clicks.push((click.slot, click.button, click.input));
        }

        fn press(&mut self, _: &mut Menu<'_>, widget: Widget) -> bool {
            self.pressed.push(widget);
            !self.refuses
        }

        fn selected(&mut self, slot: u16, entry: i32) {
            self.selected.push((slot, entry));
        }
    }

    impl Chest {
        fn new(stacks: &[(usize, ItemKind, i32)]) -> Self {
            let mut slots = vec![ItemStack::Empty; 45];
            for (slot, kind, count) in stacks {
                slots[*slot] = ItemStack::new(*kind, *count);
            }
            let mut layout = SlotLayout {
                panel: [0.0, 0.0, 1000.0, 100.0],
                ..SlotLayout::default()
            };
            for slot in 0..45u16 {
                layout.add_slot(slot, f32::from(slot) * 18.0 + 1.0, 1.0, 1.0);
            }
            Self {
                mouse: ContainerMouse::default(),
                slots,
                inventory: vec![ItemStack::Empty; 41],
                carried: ItemStack::Empty,
                layout,
                bindings: KeyBindings::default(),
                infinite: false,
                now: Instant::now(),
            }
        }

        /// Runs `act` on the menu.
        fn act(
            &mut self,
            record: &mut Record,
            act: impl FnOnce(&mut ContainerMouse, &mut Menu<'_>, Screen<'_>, &mut Record),
        ) {
            let kind = ContainerKind::Chest { rows: 1 };
            let (tags, recipes) = (ItemTags::default(), RecipeData::default());
            let enchantments = EnchantmentRules::default();
            let rules = Rules {
                protocol: V26_3,
                infinite: self.infinite,
                selected: 0,
                can_drop: true,
                tags: &tags,
                recipes: &recipes,
                enchantments: &enchantments,
                patterns: &|_| Vec::new(),
            };
            let mut state = MenuState::new(kind);
            let mut menu = Menu::new(
                kind,
                rules,
                &mut state,
                &self.slots,
                std::mem::take(&mut self.inventory),
                std::mem::take(&mut self.carried),
                0,
            );
            let screen = Screen {
                layout: &self.layout,
                bindings: &self.bindings,
                protocol: V26_3,
            };
            act(&mut self.mouse, &mut menu, screen, record);
            let left = menu.finish();
            self.slots = left.slots;
            self.inventory = left.inventory;
            self.carried = left.carried;
        }

        fn at(slot: i32) -> (f32, f32) {
            match slot {
                // On the panel, but off the slots; and off it.
                -1 => (900.0, 50.0),
                -999 => (500.0, 200.0),
                slot => (slot as f32 * 18.0 + 5.0, 5.0),
            }
        }

        fn press(&mut self, button: MouseButton, slot: i32, shift: bool) -> Clicks {
            let (now, on) = (self.now, (button, Self::at(slot)));
            let mut record = Record::default();
            self.act(&mut record, |mouse, menu, screen, record| {
                mouse.press(menu, screen, on, shift, now, record);
            });
            record.clicks
        }

        fn release(&mut self, button: MouseButton, slot: i32, shift: bool) -> Clicks {
            let on = (button, Self::at(slot));
            let mut record = Record::default();
            self.act(&mut record, |mouse, menu, screen, record| {
                mouse.release(menu, screen, on, shift, record);
            });
            record.clicks
        }

        fn move_to(&mut self, slot: i32) {
            self.act(&mut Record::default(), |mouse, menu, screen, _| {
                mouse.moved(menu, screen.layout, Self::at(slot));
            });
        }

        fn key(&mut self, action: Action, slot: u16, ctrl: bool) -> Clicks {
            let inputs = self.bindings.inputs_for_action(action);
            let input = inputs.copied().next().unwrap();
            let mut record = Record::default();
            self.act(&mut record, |mouse, menu, screen, record| {
                mouse.drawn(None, Some(slot));
                mouse.key(menu, screen.bindings, input, ctrl, record);
            });
            record.clicks
        }
    }

    use MouseButton::{Left, Middle, Right};

    /// The button that opened a chest is let go over it.
    #[test]
    fn the_release_of_what_opened_the_screen_does_nothing() {
        let mut chest = Chest::new(&[]);
        chest.carried = ItemStack::new(ItemKind::Stone, 1);
        assert_eq!(chest.release(Right, 3, false), []);
        assert_eq!(chest.release(Right, 3, false), [(3, 1, ClickType::Pickup)]);
    }

    #[test]
    fn a_press_takes_up_and_a_release_puts_down() {
        let mut chest = Chest::new(&[(0, ItemKind::Stone, 10)]);
        assert_eq!(chest.press(Left, 0, false), [(0, 0, ClickType::Pickup)]);
        assert_eq!(chest.release(Left, 0, false), []);
        assert_eq!(chest.carried.count(), 10);

        chest.now += Duration::from_secs(1);
        assert_eq!(chest.press(Right, 2, false), []);
        assert_eq!(chest.release(Right, 2, false), [(2, 1, ClickType::Pickup)]);
        assert_eq!((chest.slots[2].count(), chest.carried.count()), (1, 9));
    }

    /// Any move while the button is down makes it a drag, over one slot too.
    #[test]
    fn a_drag_is_told_step_by_step() {
        let mut chest = Chest::new(&[(5, ItemKind::Dirt, 1)]);
        chest.carried = ItemStack::new(ItemKind::Stone, 9);
        chest.press(Left, 0, false);
        for slot in [0, 1, 1, 5, -1, 2] {
            chest.move_to(slot);
        }
        let shown = {
            let mut shown = None;
            chest.act(&mut Record::default(), |mouse, menu, _, _| {
                shown = mouse.preview(menu);
            });
            shown.unwrap()
        };
        assert_eq!(shown.slots[&1].count(), 3);
        assert_eq!(shown.slots.len(), 3);
        assert_eq!(shown.carried.count(), 0);
        let quick = ClickType::QuickCraft;
        assert_eq!(
            chest.release(Left, 5, false),
            [
                (-999, 0, quick),
                (0, 1, quick),
                (1, 1, quick),
                (2, 1, quick),
                (-999, 2, quick)
            ]
        );
        assert_eq!(
            chest.slots[..3].iter().map(ItemStack::count).sum::<i32>(),
            9
        );

        chest.carried = ItemStack::new(ItemKind::Stone, 9);
        chest.now += Duration::from_secs(1);
        chest.press(Right, 7, false);
        chest.move_to(7);
        assert_eq!(
            chest.release(Right, 7, false),
            [(-999, 4, quick), (7, 5, quick), (-999, 6, quick)]
        );
        assert_eq!((chest.slots[7].count(), chest.carried.count()), (1, 8));
    }

    #[test]
    fn the_other_button_calls_a_drag_off() {
        let mut chest = Chest::new(&[]);
        chest.carried = ItemStack::new(ItemKind::Stone, 9);
        chest.press(Left, 0, false);
        chest.move_to(0);
        chest.press(Right, 0, false);
        assert_eq!(chest.release(Right, 0, false), []);
        assert_eq!(chest.release(Left, 0, false), []);
        assert_eq!(chest.carried.count(), 9);
    }

    #[test]
    fn a_double_click_gathers_as_it_is_let_go() {
        let mut chest = Chest::new(&[(0, ItemKind::Stone, 10), (4, ItemKind::Stone, 5)]);
        chest.press(Left, 0, false);
        chest.release(Left, 0, false);
        chest.now += Duration::from_millis(249);
        assert_eq!(chest.press(Left, 0, false), []);
        assert_eq!(
            chest.release(Left, 0, false),
            [(0, 0, ClickType::PickupAll)]
        );
        assert_eq!(chest.carried.count(), 15);

        // Too late, or on another slot, it puts down.
        chest.now += Duration::from_millis(250);
        chest.press(Left, 0, false);
        assert_eq!(chest.release(Left, 0, false), [(0, 0, ClickType::Pickup)]);
    }

    /// With something in hand, a double shift-click moves everything like
    /// what was clicked.
    #[test]
    fn a_double_shift_click_moves_every_like_stack() {
        let stone = ItemKind::Stone;
        let mut chest = Chest::new(&[(0, stone, 10), (3, ItemKind::Dirt, 2), (4, stone, 5)]);
        chest.carried = ItemStack::new(ItemKind::Dirt, 1);
        let quick = ClickType::QuickMove;
        assert_eq!(chest.press(Left, 0, true), []);
        assert_eq!(chest.release(Left, 0, true), [(0, 0, quick)]);
        chest.press(Left, 0, true);
        assert_eq!(chest.release(Left, 0, true), [(4, 0, quick)]);
        assert_eq!((chest.slots[3].count(), chest.slots[4].count()), (2, 0));
    }

    #[test]
    fn a_click_off_the_panel_throws() {
        let mut chest = Chest::new(&[]);
        assert_eq!(chest.press(Left, -999, true), [(-999, 0, ClickType::Throw)]);
        assert_eq!(chest.release(Left, -999, true), []);
        chest.carried = ItemStack::new(ItemKind::Stone, 9);
        assert_eq!(chest.press(Right, -999, false), []);
        assert_eq!(
            chest.release(Right, -999, false),
            [(-999, 1, ClickType::Pickup)]
        );
        assert_eq!(chest.carried.count(), 8);
        // On the panel's bare parts it is a click on no slot.
        assert_eq!(chest.press(Left, -1, false), []);
        assert_eq!(chest.release(Left, -1, false), [(-1, 0, ClickType::Pickup)]);
        chest.carried = ItemStack::Empty;
        assert_eq!(chest.press(Left, -1, false), []);
    }

    #[test]
    fn the_middle_button_copies_in_creative_only() {
        let mut chest = Chest::new(&[(0, ItemKind::Stone, 1)]);
        assert_eq!(chest.press(Middle, 0, false), []);
        chest.infinite = true;
        assert_eq!(chest.press(Middle, 0, false), [(0, 2, ClickType::Clone)]);
        assert_eq!(chest.release(Middle, 0, false), []);
        assert_eq!(chest.carried.count(), 64);
        chest.press(Middle, 1, false);
        chest.move_to(1);
        chest.move_to(2);
        let quick = ClickType::QuickCraft;
        assert_eq!(
            chest.release(Middle, 2, false),
            [
                (-999, 8, quick),
                (1, 9, quick),
                (2, 9, quick),
                (-999, 10, quick)
            ]
        );
        assert_eq!((chest.slots[1].count(), chest.slots[2].count()), (64, 64));
    }

    #[test]
    fn keys_swap_and_throw_what_is_under_the_cursor() {
        let mut chest = Chest::new(&[(0, ItemKind::Stone, 10), (1, ItemKind::Dirt, 4)]);
        assert_eq!(
            chest.key(Action::Hotbar3, 0, false),
            [(0, 2, ClickType::Swap)]
        );
        assert_eq!(chest.slots[36 + 2].count(), 10);
        assert_eq!(
            chest.key(Action::SwapOffhand, 1, false),
            [(1, 40, ClickType::Swap)]
        );
        assert_eq!(chest.key(Action::DropItem, 1, false), []);
        assert_eq!(
            chest.key(Action::DropItem, 38, false),
            [(38, 0, ClickType::Throw)]
        );
        assert_eq!(
            chest.key(Action::DropItem, 38, true),
            [(38, 1, ClickType::Throw)]
        );
        assert_eq!(chest.slots[38], ItemStack::Empty);
        chest.carried = ItemStack::new(ItemKind::Stone, 1);
        assert_eq!(chest.key(Action::Hotbar1, 0, false), []);
    }

    /// A press on a part of the screen isn't one on the slots, unless the
    /// part turns it down.
    #[test]
    fn a_screens_own_parts_take_their_presses() {
        let mut chest = Chest::new(&[(0, ItemKind::Stone, 9)]);
        let whole = [0.0, 0.0, 1000.0, 100.0];
        chest.layout.widgets = vec![(whole, Widget::Own), (whole, Widget::Menu(2))];
        let now = chest.now;
        let mut press = |button, refuses| {
            let mut record = Record {
                refuses,
                ..Record::default()
            };
            chest.act(&mut record, |mouse, menu, screen, record| {
                mouse.press(menu, screen, (button, (5.0, 5.0)), false, now, record);
            });
            (record.pressed, record.clicks)
        };
        assert_eq!(press(Left, false), (vec![Widget::Own], vec![]));
        assert_eq!(press(Right, false), (vec![Widget::Menu(2)], vec![]));
        assert_eq!(
            press(Right, true),
            (vec![Widget::Menu(2)], vec![(0, 1, ClickType::Pickup)])
        );
    }
}
