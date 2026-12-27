//! The creative inventory: its tabs and what is on them, and what the mouse
//! and the keys do there (vanilla's `CreativeModeInventoryScreen`). What a
//! click comes to is [`crate::player::creative_click`]'s.

use std::collections::HashMap;
use std::sync::OnceLock;

use azalea_inventory::{ItemStack, ItemStackData};
use azalea_registry::Registry;
use azalea_registry::builtin::ItemKind;
use pomme_protocol::{ClientRegistry, RegistryRemaps};
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use super::bundle::{self, NO_SELECTION, Sound};
use super::common::{self, FONT_SIZE, SLOT_STRIDE, WHITE, rgb};
use super::container::{self, ContainerInput, ContainerResult, Panel, SlotCtx, push_cursor_stack};
use super::container_mouse::{
    Actions, ContainerMouse, DragPreview, MenuEvent, Screen, SlotLayout, Widget, holds,
    stop_hovering,
};
use super::creative_tab_data::{
    BUILDING_BLOCKS_ITEMS, COLORED_BLOCKS_ITEMS, COMBAT_ITEMS, FOOD_AND_DRINKS_ITEMS,
    FUNCTIONAL_BLOCKS_ITEMS, INGREDIENTS_ITEMS, NATURAL_BLOCKS_ITEMS, OP_BLOCKS_ITEMS,
    REDSTONE_BLOCKS_ITEMS, SPAWN_EGGS_ITEMS, TOOLS_AND_UTILITIES_ITEMS,
};
use super::text_edit::{SystemClipboard, TextFieldState, TextInputEvent};
use crate::app::input::{Action, InputKey, KeyBindings};
use crate::player::DropThrottle;
use crate::player::creative_click::{TRASH, Told, ToldSlots};
use crate::player::inventory::{
    ARMOR_START, CRAFT_INPUT_START, HOTBAR_START, Inventory, MAIN_START, OFFHAND, PLAYER_SLOTS,
    item_resource_name,
};
use crate::player::menu_click::{CATALOG_SLOTS, ContainerKind, Menu, MenuClick, MenuState, Rules};
use crate::renderer::PlayerPreview;
use crate::renderer::pipelines::entity_renderer::armor_render_infos;
use crate::renderer::pipelines::menu_overlay::{
    CREATIVE_TAB_SPRITES, MenuElement, SpriteId, TooltipLine,
};

const TEX_W: f32 = 195.0;
const TEX_H: f32 = 136.0;
const GRID_COLS: usize = 9;
const GRID_ROWS: usize = 5;
const GRID_ORIGIN_X: f32 = 9.0;
const GRID_ORIGIN_Y: f32 = 18.0;
/// The scrollbar, as far as it takes the mouse.
const SCROLLBAR: [f32; 4] = [175.0, 18.0, 14.0, 112.0];
const SCROLLBAR_HANDLE_W: f32 = 12.0;
const SCROLLBAR_HANDLE_H: f32 = 15.0;
const SCROLLBAR_HANDLE_PAD: f32 = 2.0;
const SEARCH_BOX: [f32; 4] = [82.0, 6.0, 80.0, 9.0];
const TAB_W: f32 = 26.0;
const TAB_H: f32 = 32.0;
const TAB_STRIDE: f32 = 27.0;
const TAB_TOP_HIT_Y: f32 = -32.0;
const TAB_BOTTOM_HIT_Y: f32 = 136.0;
const TAB_TOP_RENDER_Y: f32 = -28.0;
const TAB_BOTTOM_RENDER_Y: f32 = 132.0;
const TAB_ICON_SIZE: f32 = 16.0;
const TITLE_X: f32 = 8.0;
const TITLE_Y: f32 = 6.0;

const HOTBAR_Y: f32 = 112.0;
const INV_MAIN_Y: f32 = 54.0;
const INV_ARMOR_X: f32 = 54.0;
const INV_ARMOR_Y: f32 = 6.0;
const INV_ARMOR_COL_STRIDE: f32 = 54.0;
const INV_ARMOR_ROW_STRIDE: f32 = 27.0;
const INV_OFFHAND_X: f32 = 35.0;
const INV_OFFHAND_Y: f32 = 20.0;
const INV_TRASH_X: f32 = 173.0;
const INV_TRASH_Y: f32 = 112.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CreativeTab {
    BuildingBlocks,
    ColoredBlocks,
    NaturalBlocks,
    FunctionalBlocks,
    RedstoneBlocks,
    #[allow(dead_code)]
    Hotbar,
    Search,
    ToolsAndUtilities,
    Combat,
    FoodAndDrinks,
    Ingredients,
    SpawnEggs,
    #[allow(dead_code)]
    OpBlocks,
    SurvivalInventory,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    Top,
    Bottom,
}

enum ItemSource {
    Static(&'static [ItemKind]),
    Search,
    Empty,
}

struct TabMeta {
    row: Row,
    col: u8,
    icon: &'static str,
    title: &'static str,
    items: ItemSource,
}

impl CreativeTab {
    fn meta(self) -> TabMeta {
        match self {
            CreativeTab::BuildingBlocks => TabMeta {
                row: Row::Top,
                col: 1,
                icon: "bricks",
                title: "Building Blocks",
                items: ItemSource::Static(BUILDING_BLOCKS_ITEMS),
            },
            CreativeTab::ColoredBlocks => TabMeta {
                row: Row::Top,
                col: 2,
                icon: "cyan_wool",
                title: "Colored Blocks",
                items: ItemSource::Static(COLORED_BLOCKS_ITEMS),
            },
            CreativeTab::NaturalBlocks => TabMeta {
                row: Row::Top,
                col: 3,
                icon: "grass_block",
                title: "Natural Blocks",
                items: ItemSource::Static(NATURAL_BLOCKS_ITEMS),
            },
            CreativeTab::FunctionalBlocks => TabMeta {
                row: Row::Top,
                col: 4,
                icon: "oak_sign",
                title: "Functional Blocks",
                items: ItemSource::Static(FUNCTIONAL_BLOCKS_ITEMS),
            },
            CreativeTab::RedstoneBlocks => TabMeta {
                row: Row::Top,
                col: 5,
                icon: "redstone",
                title: "Redstone Blocks",
                items: ItemSource::Static(REDSTONE_BLOCKS_ITEMS),
            },
            CreativeTab::Hotbar => TabMeta {
                row: Row::Top,
                col: 6,
                icon: "bookshelf",
                title: "Saved Hotbars",
                items: ItemSource::Empty,
            },
            CreativeTab::Search => TabMeta {
                row: Row::Top,
                col: 7,
                icon: "compass",
                title: "Search",
                items: ItemSource::Search,
            },
            CreativeTab::ToolsAndUtilities => TabMeta {
                row: Row::Bottom,
                col: 1,
                icon: "diamond_pickaxe",
                title: "Tools & Utilities",
                items: ItemSource::Static(TOOLS_AND_UTILITIES_ITEMS),
            },
            CreativeTab::Combat => TabMeta {
                row: Row::Bottom,
                col: 2,
                icon: "netherite_sword",
                title: "Combat",
                items: ItemSource::Static(COMBAT_ITEMS),
            },
            CreativeTab::FoodAndDrinks => TabMeta {
                row: Row::Bottom,
                col: 3,
                icon: "golden_apple",
                title: "Food & Drinks",
                items: ItemSource::Static(FOOD_AND_DRINKS_ITEMS),
            },
            CreativeTab::Ingredients => TabMeta {
                row: Row::Bottom,
                col: 4,
                icon: "iron_ingot",
                title: "Ingredients",
                items: ItemSource::Static(INGREDIENTS_ITEMS),
            },
            CreativeTab::SpawnEggs => TabMeta {
                row: Row::Bottom,
                col: 5,
                icon: "creeper_spawn_egg",
                title: "Spawn Eggs",
                items: ItemSource::Static(SPAWN_EGGS_ITEMS),
            },
            CreativeTab::OpBlocks => TabMeta {
                row: Row::Bottom,
                col: 6,
                icon: "command_block",
                title: "Operator Utilities",
                items: ItemSource::Static(OP_BLOCKS_ITEMS),
            },
            CreativeTab::SurvivalInventory => TabMeta {
                row: Row::Bottom,
                col: 7,
                icon: "chest",
                title: "Survival Inventory",
                items: ItemSource::Empty,
            },
        }
    }

    #[cfg(test)]
    pub fn named(id: &str) -> Option<Self> {
        TABS.into_iter().find(|tab| tab.id() == id)
    }

    /// The vanilla `creative_mode_tab` registry id.
    #[cfg(any(test, feature = "test-harness"))]
    pub fn id(self) -> &'static str {
        match self {
            CreativeTab::BuildingBlocks => "building_blocks",
            CreativeTab::ColoredBlocks => "colored_blocks",
            CreativeTab::NaturalBlocks => "natural_blocks",
            CreativeTab::FunctionalBlocks => "functional_blocks",
            CreativeTab::RedstoneBlocks => "redstone_blocks",
            CreativeTab::Hotbar => "hotbar",
            CreativeTab::Search => "search",
            CreativeTab::ToolsAndUtilities => "tools_and_utilities",
            CreativeTab::Combat => "combat",
            CreativeTab::FoodAndDrinks => "food_and_drinks",
            CreativeTab::Ingredients => "ingredients",
            CreativeTab::SpawnEggs => "spawn_eggs",
            CreativeTab::OpBlocks => "op_blocks",
            CreativeTab::SurvivalInventory => "inventory",
        }
    }

    fn scrollable(self) -> bool {
        matches!(
            self.meta().items,
            ItemSource::Static(_) | ItemSource::Search
        )
    }

    fn is_inventory_tab(self) -> bool {
        matches!(self, CreativeTab::SurvivalInventory)
    }

    fn shows_title(self) -> bool {
        !self.is_inventory_tab()
    }

    fn background_sprite(self) -> SpriteId {
        match self {
            CreativeTab::Search => SpriteId::CreativeSearchBackground,
            CreativeTab::SurvivalInventory => SpriteId::CreativeInventoryBackground,
            _ => SpriteId::CreativeItemsBackground,
        }
    }

    pub fn captures_typing(self) -> bool {
        matches!(self, CreativeTab::Search)
    }
}

// `Hotbar` is kept as a variant for when saved hotbars ship.
const TABS: [CreativeTab; 12] = [
    CreativeTab::BuildingBlocks,
    CreativeTab::ColoredBlocks,
    CreativeTab::NaturalBlocks,
    CreativeTab::FunctionalBlocks,
    CreativeTab::RedstoneBlocks,
    CreativeTab::Search,
    CreativeTab::ToolsAndUtilities,
    CreativeTab::Combat,
    CreativeTab::FoodAndDrinks,
    CreativeTab::Ingredients,
    CreativeTab::SpawnEggs,
    CreativeTab::SurvivalInventory,
];

impl CreativeTab {
    /// Where the tab takes the mouse on the panel. Its edges are a part of
    /// it on all sides (`checkTabClicked`).
    fn rect(self) -> [f32; 4] {
        const EDGE: f32 = 0.001;
        let meta = self.meta();
        let y = match meta.row {
            Row::Top => TAB_TOP_HIT_Y,
            Row::Bottom => TAB_BOTTOM_HIT_Y,
        };
        [tab_x(meta.col), y, TAB_W + EDGE, TAB_H + EDGE]
    }

    /// The menu behind the tab's slots.
    fn menu(self) -> ContainerKind {
        if self.is_inventory_tab() {
            ContainerKind::Player
        } else {
            ContainerKind::Catalog
        }
    }

    /// The slots on the tab, by their numbers in its menu, and where their
    /// stacks are drawn on the panel.
    fn slots(self) -> Vec<(u16, f32, f32)> {
        let row = |first: usize, y: f32| {
            (0..GRID_COLS).map(move |col| {
                let x = GRID_ORIGIN_X + col as f32 * SLOT_STRIDE;
                ((first + col) as u16, x, y)
            })
        };
        let rows = |first: usize, rows: usize, y: f32| {
            (0..rows).flat_map(move |at| row(first + at * GRID_COLS, y + at as f32 * SLOT_STRIDE))
        };
        if !self.is_inventory_tab() {
            return rows(0, GRID_ROWS, GRID_ORIGIN_Y)
                .chain(row(CATALOG_SLOTS, HOTBAR_Y))
                .collect();
        }
        let armor = (0..4u16).map(|at| {
            (
                ARMOR_START as u16 + at,
                INV_ARMOR_X + f32::from(at / 2) * INV_ARMOR_COL_STRIDE,
                INV_ARMOR_Y + f32::from(at % 2) * INV_ARMOR_ROW_STRIDE,
            )
        });
        armor
            .chain(rows(MAIN_START, 3, INV_MAIN_Y))
            .chain(row(HOTBAR_START, HOTBAR_Y))
            .chain([
                (OFFHAND as u16, INV_OFFHAND_X, INV_OFFHAND_Y),
                (TRASH, INV_TRASH_X, INV_TRASH_Y),
            ])
            .collect()
    }

    /// Where everything on the tab is, for the mouse.
    fn layout(self, panel: &Panel) -> SlotLayout {
        // `hasClickedOutside` means to leave the selected tab out, but looks
        // for it from the window's corner instead of the panel's.
        let missed = self.rect().map(|length| length * panel.scale);
        let mut layout = SlotLayout {
            panel: panel.rect(),
            beside: vec![missed],
            ..SlotLayout::default()
        };
        for (slot, x, y) in self.slots() {
            let [x, y, ..] = panel.pixels([x, y, 0.0, 0.0]);
            layout.add_slot(slot, x, y, panel.scale);
        }
        layout
    }

    /// What the server knows a slot of the tab as. The inventory's are
    /// stand-ins that all have the number 0 (`SlotWrapper`).
    fn told_as(self, slot: u16) -> u16 {
        if self.is_inventory_tab() { 0 } else { slot }
    }

    /// The slot of the player's menu behind one of the tab's, if it is one of
    /// the player's.
    fn own_slot(self, slot: u16) -> Option<usize> {
        let slot = usize::from(slot);
        if self.is_inventory_tab() {
            (slot < PLAYER_SLOTS).then_some(slot)
        } else {
            Some(HOTBAR_START + slot.checked_sub(CATALOG_SLOTS)?)
        }
    }
}

/// How wide a text is at a font size.
pub type TextWidth<'a> = &'a dyn Fn(&str, f32) -> f32;

/// The player at the creative inventory.
pub struct CreativePlayer<'a> {
    pub rules: Rules<'a>,
    /// What the player's own menu keeps besides its stacks.
    pub menu: &'a mut MenuState,
    pub inventory: &'a mut Inventory,
    pub throttle: &'a mut DropThrottle,
}

/// What came in for the screen since it was last drawn.
pub struct CreativeInput<'a> {
    pub events: &'a [MenuEvent],
    pub typed: &'a [TextInputEvent],
    /// Where the cursor moved to.
    pub moved_to: Option<(f32, f32)>,
    pub bindings: &'a KeyBindings,
    pub text_width: TextWidth<'a>,
}

/// What came of something done on the screen.
#[derive(Debug, Default)]
pub struct CreativeOutcome {
    /// What the server is to be told, in order.
    pub told: Vec<Told>,
    pub sounds: Vec<Sound>,
    /// What a drag shows from now on.
    pub preview: Option<DragPreview>,
}

/// What a tab lists, the search's by what is in its box.
type Catalog = Box<dyn Fn(CreativeTab, &str) -> Vec<ItemStack>>;

/// What takes a press on the screen, besides its slots.
#[derive(PartialEq)]
enum Part {
    Tab,
    Scrollbar,
    SearchBox,
}

pub struct CreativeState {
    catalog: Catalog,
    pub tab: CreativeTab,
    /// How far down the catalog is scrolled, from 0 to 1.
    scroll: f32,
    pub search: TextFieldState,
    /// The stack in hand. It is the player's own menu that has it, so it is
    /// still there when the screen is put up again.
    pub cursor_item: ItemStack,
    /// What the tab lists.
    items: Vec<ItemStack>,
    /// Where the screen was drawn last, while it is up.
    panel: Option<Panel>,
    /// The scrollbar is held (`scrolling`).
    is_scrolling: bool,
    /// The button is down since a press in the search box.
    is_selecting: bool,
    /// What the server knows of the player's slots.
    told: ToldSlots,
    /// The screen was put up, and the server has yet to be told of the slots.
    pub is_new: bool,
}

impl CreativeState {
    pub fn new() -> Self {
        Self::with_catalog(Box::new(listed))
    }

    pub fn with_catalog(catalog: Catalog) -> Self {
        Self {
            catalog,
            tab: CreativeTab::BuildingBlocks,
            scroll: 0.0,
            // Vanilla search box: 50 chars.
            search: TextFieldState::new(50),
            cursor_item: ItemStack::Empty,
            items: Vec::new(),
            panel: None,
            is_scrolling: false,
            is_selecting: false,
            told: ToldSlots::default(),
            is_new: false,
        }
    }

    /// `selectTab`: the search starts empty, but for a second click on its
    /// tab.
    fn select_tab(&mut self, tab: CreativeTab) {
        if tab != CreativeTab::Search || tab != self.tab {
            self.search.clear();
        }
        self.tab = tab;
        self.search.set_focused(tab == CreativeTab::Search);
        self.list_items();
    }

    /// Lists what there is on the tab, from the top.
    fn list_items(&mut self) {
        self.items = (self.catalog)(self.tab, self.search.value());
        self.scroll = 0.0;
    }

    /// The screen is put up, on the tab it was left on (`init`).
    pub fn reopen(&mut self) {
        let tab = std::mem::replace(&mut self.tab, CreativeTab::BuildingBlocks);
        self.select_tab(tab);
        self.close();
        self.is_new = true;
    }

    /// The screen is taken down.
    pub fn close(&mut self) {
        self.panel = None;
        self.is_scrolling = false;
        self.is_selecting = false;
        self.is_new = false;
    }

    /// The player is another, with nothing in hand, and the server was told
    /// nothing of its slots.
    pub fn forget_player(&mut self) {
        self.cursor_item = ItemStack::Empty;
        self.told = ToldSlots::default();
    }

    /// Tells of what changed in the player's slots since, as `init` does and
    /// every slot the server sets while the screen is up.
    pub fn tell_slots(&mut self, inventory: &Inventory) -> Vec<Told> {
        self.is_new = false;
        self.told.changes(inventory.slots())
    }

    fn hidden_rows(&self) -> usize {
        hidden_rows(self.items.len())
    }

    /// `ItemPickerMenu.canScroll`.
    fn can_scroll(&self) -> bool {
        self.tab.scrollable() && self.items.len() > CATALOG_SLOTS
    }

    /// What the catalog shows of its items (`ItemPickerMenu.scrollTo`).
    fn page(&self) -> Vec<ItemStack> {
        let first = first_row(self.scroll, self.hidden_rows()) * GRID_COLS;
        (first..first + CATALOG_SLOTS)
            .map(|at| self.items.get(at).cloned().unwrap_or_default())
            .collect()
    }

    /// The bundle in `slot` has nothing picked any more, as the screen is
    /// closed with the cursor on it (`onStopHovering`). What the server knows
    /// the slot as, if there is one.
    pub fn leave_bundle(&self, slot: u16, inventory: &mut Inventory) -> Option<u16> {
        let own = self.tab.own_slot(slot);
        let mut stack = match own {
            Some(own) => inventory.slot(own).clone(),
            None => self.page().into_iter().nth(usize::from(slot))?,
        };
        if !stack.as_present().is_some_and(bundle::is_bundle) {
            return None;
        }
        bundle::toggle(&mut stack, NO_SELECTION);
        if let Some(own) = own {
            inventory.set_slot(own, stack);
        }
        Some(self.tab.told_as(slot))
    }

    /// Does `act` to the menu behind the tab. Whether something in the
    /// catalog was clicked by it.
    fn act(
        &mut self,
        player: &mut CreativePlayer<'_>,
        outcome: &mut CreativeOutcome,
        act: impl FnOnce(&mut Menu<'_>, &mut Hand<'_>),
    ) -> bool {
        let kind = self.tab.menu();
        let mut catalog = MenuState::new(kind);
        let slots = player.inventory.slots().to_vec();
        let page = self.page();
        let (state, shown) = match kind {
            ContainerKind::Catalog => (&mut catalog, &page),
            _ => (&mut *player.menu, &slots),
        };
        let rules = Rules {
            can_drop: player.throttle.can_drop(),
            ..player.rules
        };
        let inventory = player.inventory.by_index();
        let carried = std::mem::take(&mut self.cursor_item);
        let mut menu = Menu::new(kind, rules, state, shown, inventory, carried, 0);
        let mut hand = Hand {
            tab: self.tab,
            crafting: &slots[..CRAFT_INPUT_START + 4],
            last: &mut self.told,
            told: Vec::new(),
            clicked_catalog: false,
        };
        act(&mut menu, &mut hand);

        let clicked_catalog = hand.clicked_catalog;
        for told in hand.told {
            if rules.infinite && matches!(told, Told::Drop(_)) {
                player.throttle.increment();
            }
            outcome.told.push(told);
        }
        let left = menu.finish();
        outcome.sounds.extend(left.outcome.sounds);
        self.cursor_item = left.carried;
        match kind {
            ContainerKind::Catalog => player.inventory.set_by_index(left.inventory),
            _ => player.inventory.set_contents(left.slots),
        }
        clicked_catalog
    }

    /// Does what came in, as the screen was last drawn. It is drawn on
    /// `panel` next.
    pub fn play(
        &mut self,
        mouse: &mut ContainerMouse,
        player: &mut CreativePlayer<'_>,
        panel: Panel,
        came: &CreativeInput<'_>,
    ) -> CreativeOutcome {
        let mut outcome = CreativeOutcome::default();
        // What came in before the screen was drawn once wasn't for it.
        let (Some(mut layout), Some(last)) = (mouse.take_layout(), self.panel) else {
            return outcome;
        };
        let bindings = came.bindings;
        let mut typed = came.typed;
        for event in came.events {
            let screen = Screen {
                layout: &layout,
                bindings,
                protocol: player.rules.protocol,
            };
            let mut clicked_catalog = false;
            let mut selected = None;
            match *event {
                MenuEvent::Press {
                    button,
                    at,
                    shift,
                    time,
                } => {
                    let is_left = button == MouseButton::Left;
                    let part = self.part_at(&last, at);
                    // The search box is a widget, which has any button's press
                    // even though it goes by the left's alone.
                    if let Some(part) = part.filter(|part| is_left || *part == Part::SearchBox) {
                        let is_double = mouse.press_elsewhere(button, time);
                        match part {
                            // It opens as the button is let go.
                            Part::Tab => {}
                            Part::Scrollbar => self.is_scrolling = self.can_scroll(),
                            Part::SearchBox if is_left => {
                                self.is_selecting = true;
                                self.click_search(&last, at.0, (shift, is_double), came.text_width);
                            }
                            Part::SearchBox => {}
                        }
                    } else {
                        clicked_catalog = self.act(player, &mut outcome, |menu, hand| {
                            mouse.press(menu, screen, (button, at), shift, time, hand);
                        });
                    }
                }
                MenuEvent::Release { button, at, shift } => {
                    if button == MouseButton::Left {
                        self.is_scrolling = false;
                        selected = tab_at(&last, at);
                    }
                    if selected.is_some() {
                        mouse.let_go();
                    } else {
                        self.is_selecting &= button != MouseButton::Left;
                        clicked_catalog = self.act(player, &mut outcome, |menu, hand| {
                            mouse.release(menu, screen, (button, at), shift, hand);
                        });
                    }
                }
                MenuEvent::Scroll { x, y } => {
                    let mut taken = false;
                    self.act(player, &mut outcome, |menu, hand| {
                        taken = mouse.scrolled(menu, (x, y), hand);
                    });
                    if !taken && self.can_scroll() {
                        self.scroll =
                            subtract_input_from_scroll(self.scroll, y, self.hidden_rows());
                    }
                }
                MenuEvent::Key { input, ctrl } => {
                    let (before, its);
                    [before, its, typed] = typed_by(typed, input);
                    self.type_in(&last, before, came.text_width);
                    if self.tab != CreativeTab::Search {
                        if bindings.matches(Action::OpenChat, &input) {
                            selected = Some(CreativeTab::Search);
                        } else {
                            clicked_catalog = self.act(player, &mut outcome, |menu, hand| {
                                mouse.key(menu, bindings, input, ctrl, hand);
                            });
                        }
                    } else {
                        // The search has every key but a digit that swaps
                        // what is under the cursor.
                        let mut swaps = false;
                        if is_digit(input) && !self.is_blank(mouse.hovered()) {
                            clicked_catalog = self.act(player, &mut outcome, |menu, hand| {
                                swaps = mouse.swap_key(menu, bindings, input, hand);
                            });
                        }
                        if !swaps {
                            self.type_in(&last, its, came.text_width);
                        }
                    }
                }
            }
            if clicked_catalog {
                let (inner_w, width) = search_text(&last, came.text_width);
                self.search.select_all(inner_w, &width);
            }
            if let Some(tab) = selected {
                self.lose_slots(tab, mouse, player, &mut outcome);
                self.select_tab(tab);
                layout = tab.layout(&last);
            }
        }
        self.type_in(&last, typed, came.text_width);

        if let (Some(at), Some(held)) = (came.moved_to, mouse.held()) {
            if self.is_scrolling {
                self.scroll = scroll_at(&last, at);
            } else if mouse.is_dragging() {
                self.act(player, &mut outcome, |menu, _| {
                    mouse.moved(menu, &layout, at)
                });
            } else if self.is_selecting
                && held == MouseButton::Left
                && self.cursor_item.is_empty()
                && layout.slot_at(at).is_none()
            {
                let (inner_w, width) = search_text(&last, came.text_width);
                let to = self.search_place(&last, at.0, came.text_width);
                self.search.on_drag(to, inner_w, &width);
            }
        }
        if last != panel {
            self.resize(mouse, player, &mut outcome);
        }
        if mouse.is_dragging() {
            let mut preview = None;
            self.act(player, &mut outcome, |menu, _| {
                preview = mouse.preview(menu)
            });
            outcome.preview = preview;
        }
        outcome
    }

    /// The slots make way for `tab`'s. Only the inventory's tab has others,
    /// and then the cursor is on none of them yet; a drag goes on without the
    /// slots it was over either way.
    fn lose_slots(
        &mut self,
        tab: CreativeTab,
        mouse: &mut ContainerMouse,
        player: &mut CreativePlayer<'_>,
        outcome: &mut CreativeOutcome,
    ) {
        mouse.restart_drag();
        let are_others = self.tab.is_inventory_tab() || tab.is_inventory_tab();
        // The catalog's own are empty by the time that is noticed.
        if are_others
            && let Some(slot) = mouse.lose_slots()
            && self.tab.own_slot(slot).is_some()
        {
            self.act(player, outcome, |menu, hand| {
                stop_hovering(menu, slot, hand)
            });
        }
    }

    /// `resize`: the screen is put up anew, on the row and with the search it
    /// had.
    fn resize(
        &mut self,
        mouse: &mut ContainerMouse,
        player: &mut CreativePlayer<'_>,
        outcome: &mut CreativeOutcome,
    ) {
        outcome.told.extend(self.tell_slots(player.inventory));
        self.lose_slots(self.tab, mouse, player, outcome);
        self.is_selecting = false;
        let rows = self.hidden_rows();
        if rows > 0 {
            self.scroll = first_row(self.scroll, rows) as f32 / rows as f32;
        }
    }

    /// The screen was drawn as `drawn` says. A bundle the cursor is off now
    /// has nothing picked any more.
    pub fn drawn(
        &mut self,
        mouse: &mut ContainerMouse,
        player: &mut CreativePlayer<'_>,
        drawn: ContainerResult,
    ) -> CreativeOutcome {
        let mut outcome = CreativeOutcome::default();
        if let Some(slot) = mouse.drawn(drawn.layout, drawn.hovered) {
            self.act(player, &mut outcome, |menu, hand| {
                stop_hovering(menu, slot, hand)
            });
        }
        outcome
    }

    fn part_at(&self, panel: &Panel, at: (f32, f32)) -> Option<Part> {
        let is_on = |rect| holds(&panel.pixels(rect), at);
        if tab_at(panel, at).is_some() {
            Some(Part::Tab)
        } else if self.tab.scrollable() && is_on(SCROLLBAR) {
            Some(Part::Scrollbar)
        } else if self.tab == CreativeTab::Search && is_on(SEARCH_BOX) {
            Some(Part::SearchBox)
        } else {
            None
        }
    }

    /// Where in the search's text the cursor is.
    fn search_place(&self, panel: &Panel, x: f32, width: TextWidth<'_>) -> usize {
        let (inner_w, width) = search_text(panel, width);
        let [left, ..] = panel.pixels(SEARCH_BOX);
        self.search.pos_from_click(x - left, inner_w, &width)
    }

    /// A click in the search box, with shift or the second in a row.
    fn click_search(
        &mut self,
        panel: &Panel,
        x: f32,
        (shift, is_double): (bool, bool),
        width: TextWidth<'_>,
    ) {
        let place = self.search_place(panel, x, width);
        let (inner_w, width) = search_text(panel, width);
        if is_double {
            self.search.select_word_at(place, inner_w, &width);
        } else {
            self.search.on_click(place, shift, inner_w, &width);
        }
    }

    /// `slot` is a cell of the catalog with nothing in it.
    fn is_blank(&self, slot: Option<u16>) -> bool {
        slot.is_some_and(|slot| {
            let shown = self.page().into_iter().nth(usize::from(slot));
            shown.is_some_and(|stack| stack.is_empty())
        })
    }

    /// The search box has the keys, on its tab.
    fn type_in(&mut self, panel: &Panel, typed: &[TextInputEvent], width: TextWidth<'_>) {
        if self.tab != CreativeTab::Search || typed.is_empty() {
            return;
        }
        let (inner_w, width) = search_text(panel, width);
        let before = self.search.value().to_owned();
        for event in typed {
            self.search
                .handle(event, &mut SystemClipboard, inner_w, &width);
        }
        if self.search.value() != before {
            self.list_items();
        }
    }
}

impl Default for CreativeState {
    fn default() -> Self {
        Self::new()
    }
}

/// Clicks on the menu behind a tab, and what the server is told of it.
struct Hand<'a> {
    tab: CreativeTab,
    /// What the player's menu has in its first slots, which aren't in the
    /// inventory.
    crafting: &'a [ItemStack],
    last: &'a mut ToldSlots,
    told: Vec<Told>,
    clicked_catalog: bool,
}

impl Actions for Hand<'_> {
    fn click(&mut self, menu: &mut Menu<'_>, click: MenuClick) {
        let is_shown = usize::try_from(click.slot).is_ok_and(|slot| slot < CATALOG_SLOTS);
        self.clicked_catalog |= menu.kind == ContainerKind::Catalog && is_shown;
        let told = menu.creative_click(click, self.crafting, self.last);
        self.told.extend(told);
    }

    fn press(&mut self, _: &mut Menu<'_>, _: Widget) -> bool {
        false
    }

    fn selected(&mut self, slot: u16, entry: i32) {
        self.told.push(Told::Bundle(self.tab.told_as(slot), entry));
    }
}

/// `InputConstants.Key.getNumericKeyValue`.
fn is_digit(input: InputKey) -> bool {
    use KeyCode::*;
    matches!(
        input,
        InputKey::Keyboard(
            Digit0
                | Digit1
                | Digit2
                | Digit3
                | Digit4
                | Digit5
                | Digit6
                | Digit7
                | Digit8
                | Digit9
                | Numpad0
                | Numpad1
                | Numpad2
                | Numpad3
                | Numpad4
                | Numpad5
                | Numpad6
                | Numpad7
                | Numpad8
                | Numpad9
        )
    )
}

/// Splits `typed` into what came before the press of `input`, what that
/// brought, and the rest.
fn typed_by(typed: &[TextInputEvent], input: InputKey) -> [&[TextInputEvent]; 3] {
    let chars = |typed: &[TextInputEvent]| {
        let is_char = |event: &&TextInputEvent| matches!(event, TextInputEvent::Char(_));
        typed.iter().take_while(is_char).count()
    };
    let (before, rest) = typed.split_at(chars(typed));
    let its = match rest {
        [TextInputEvent::Key { code, .. }, after @ ..] if InputKey::Keyboard(*code) == input => {
            1 + chars(after)
        }
        _ => 0,
    };
    let (its, rest) = rest.split_at(its);
    [before, its, rest]
}

/// The panel in the middle of the screen.
pub fn panel(screen_w: f32, screen_h: f32, gs: f32) -> Panel {
    Panel::centered((screen_w, screen_h), gs, (TEX_W, TEX_H))
}

pub fn player_preview(
    state: &CreativeState,
    panel: &Panel,
    cursor: (f32, f32),
    inventory: &Inventory,
) -> Option<PlayerPreview> {
    state.tab.is_inventory_tab().then(|| PlayerPreview {
        // Vanilla CreativeModeInventoryScreen inventory-tab bounds:
        // left+73, top+6 through left+105, top+49, with entity size 20.
        rect: panel.pixels([73.0, 6.0, 32.0, 43.0]),
        gui_scale: panel.scale,
        model_scale: 20.0,
        cursor,
        armor: armor_render_infos(inventory.armor_slots()),
    })
}

/// Vanilla `ItemPickerMenu.subtractInputFromScroll`: one unit of wheel input
/// moves one row.
fn subtract_input_from_scroll(scroll: f32, input: f32, rows: usize) -> f32 {
    (scroll - input / rows as f32).clamp(0.0, 1.0)
}

/// Vanilla `ItemPickerMenu.calculateRowCount`: the rows past the visible five.
fn hidden_rows(items: usize) -> usize {
    items.div_ceil(GRID_COLS).saturating_sub(GRID_ROWS)
}

/// Vanilla `getRowIndexForScroll`: the first row shown.
fn first_row(scroll: f32, rows: usize) -> usize {
    (scroll * rows as f32).round() as usize
}

/// Where the catalog is scrolled to with the scrollbar held at `at`
/// (`mouseDragged`).
fn scroll_at(panel: &Panel, at: (f32, f32)) -> f32 {
    let y = (at.1 - panel.oy) / panel.scale - SCROLLBAR[1];
    let span = SCROLLBAR[3] - SCROLLBAR_HANDLE_H;
    ((y - SCROLLBAR_HANDLE_H / 2.0) / span).clamp(0.0, 1.0)
}

/// The first catalog row the screen shows.
#[cfg(feature = "test-harness")]
pub fn scroll_row(state: &CreativeState) -> usize {
    first_row(state.scroll, state.hidden_rows())
}

/// A slot the harness can hover: one of the player's (36-44 on an item tab)
/// or a catalog cell, counted from the top-left at the current scroll.
#[cfg(any(test, feature = "test-harness"))]
pub enum HoverTarget {
    Slot(u16),
    Catalog(usize),
}

/// The middle of `target` on the screen, as [`draw`] lays it out.
#[cfg(any(test, feature = "test-harness"))]
pub fn slot_center(
    state: &CreativeState,
    target: HoverTarget,
    offset: [f32; 2],
    panel: &Panel,
) -> Result<(f32, f32), String> {
    let is_target = |slot: u16| {
        let own = state.tab.own_slot(slot);
        match target {
            HoverTarget::Slot(wanted) => own == Some(usize::from(wanted)),
            HoverTarget::Catalog(cell) => {
                own.is_none() && !state.tab.is_inventory_tab() && usize::from(slot) == cell
            }
        }
    };
    let mut slots = state.tab.slots().into_iter();
    let Some((_, x, y)) = slots.find(|(slot, ..)| is_target(*slot)) else {
        return Err(match target {
            HoverTarget::Slot(slot) => format!("slot {slot} isn't on this tab"),
            HoverTarget::Catalog(cell) => format!("catalog cell {cell} isn't on screen"),
        });
    };
    let middle = 0.5 * SLOT_STRIDE;
    let [x, y, ..] = panel.pixels([x + middle + offset[0], y + middle + offset[1], 0.0, 0.0]);
    Ok((x, y))
}

/// Draws the screen over the player's `inventory`, and says where everything
/// on it is.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    elements: &mut Vec<MenuElement>,
    state: &mut CreativeState,
    panel: Panel,
    cursor: (f32, f32),
    preview: Option<DragPreview>,
    inventory: &Inventory,
    advanced_tooltips: bool,
    text_width: TextWidth<'_>,
) -> ContainerResult {
    let tab = state.tab;
    state.panel = Some(panel);
    container::push_transparent_background(elements, panel.screen.0, panel.screen.1);
    draw_tabs(elements, tab, &panel, false);
    panel.image(elements, tab.background_sprite(), 0.0, 0.0, TEX_W, TEX_H);
    draw_tabs(elements, tab, &panel, true);
    if tab.shows_title() {
        panel.label(elements, TITLE_X, TITLE_Y, tab.meta().title);
    }
    if tab == CreativeTab::Search {
        draw_search_box(elements, &state.search, &panel, text_width);
    }
    if tab.scrollable() {
        draw_scrollbar(elements, &panel, state.scroll, !state.can_scroll());
    }

    let page = state.page();
    let stack_in = |slot: u16| match tab.own_slot(slot) {
        Some(own) => inventory.slot(own),
        None => page.get(usize::from(slot)).unwrap_or(&ItemStack::Empty),
    };
    let input = ContainerInput {
        preview,
        ..ContainerInput::default()
    };
    let mut slots = SlotCtx::new(elements, &panel, cursor, &input);
    for (slot, x, y) in tab.slots() {
        slots.slot(x, y, stack_in(slot), None, slot);
    }
    let (mut result, shown) = slots.finish_with(&state.cursor_item, |slot, stack| {
        // A category doesn't say of what it lists where that is.
        let tab_names = tab == CreativeTab::Search || tab.own_slot(slot).is_some();
        build_item_tooltip_lines(stack, advanced_tooltips, tab_names)
    });
    result.layout = Some(tab.layout(&panel));
    push_cursor_stack(elements, cursor, panel.scale, &shown);

    if let Some(slot) = result.hovered {
        if slot == TRASH && tab.is_inventory_tab() {
            let name = crate::lang::translate("inventory.binSlot").unwrap_or("Destroy Item");
            push_tooltip(elements, &panel, cursor, name);
        } else if let Some(data) = stack_in(slot).as_present() {
            bundle::push_hovered(elements, data, cursor, panel.screen, panel.gs);
        }
    }
    for tab in TABS {
        let [x, y, ..] = tab.rect();
        if holds(&panel.pixels([x + 2.0, y + 2.0, 23.0, 29.0]), cursor) {
            push_tooltip(elements, &panel, cursor, tab.meta().title);
        }
    }
    result
}

fn push_tooltip(elements: &mut Vec<MenuElement>, panel: &Panel, cursor: (f32, f32), text: &str) {
    let (screen_w, screen_h) = panel.screen;
    common::push_tooltip(elements, cursor, screen_w, screen_h, panel.gs, text);
}

fn tab_sprite(row: Row, col: u8, selected: bool) -> SpriteId {
    let r = if matches!(row, Row::Top) { 0 } else { 1 };
    let s = if selected { 1 } else { 0 };
    let c = (col.clamp(1, 7) - 1) as usize;
    CREATIVE_TAB_SPRITES[r][s][c]
}

/// Where a tab in column `col` starts on the panel.
fn tab_x(col: u8) -> f32 {
    if col >= 6 {
        TEX_W - TAB_STRIDE * (8.0 - f32::from(col)) + 1.0
    } else {
        (f32::from(col) - 1.0) * TAB_STRIDE
    }
}

fn tab_at(panel: &Panel, at: (f32, f32)) -> Option<CreativeTab> {
    let mut tabs = TABS.into_iter();
    tabs.find(|tab| holds(&panel.pixels(tab.rect()), at))
}

/// Draws the selected tab, or all the others.
fn draw_tabs(
    elements: &mut Vec<MenuElement>,
    selected: CreativeTab,
    panel: &Panel,
    selected_pass: bool,
) {
    for tab in TABS {
        let is_selected = tab == selected;
        if is_selected != selected_pass {
            continue;
        }
        let meta = tab.meta();
        let x = tab_x(meta.col);
        let (y, icon_y) = match meta.row {
            Row::Top => (TAB_TOP_RENDER_Y, 9.0),
            Row::Bottom => (TAB_BOTTOM_RENDER_Y, 7.0),
        };
        let sprite = tab_sprite(meta.row, meta.col, is_selected);
        panel.image(elements, sprite, x, y, TAB_W, TAB_H);
        let icon_x = x + (TAB_W - TAB_ICON_SIZE) / 2.0;
        let [x, y, w, h] = panel.pixels([icon_x, y + icon_y, TAB_ICON_SIZE, TAB_ICON_SIZE]);
        elements.push(MenuElement::ItemIcon {
            x,
            y,
            w,
            h,
            item_name: meta.icon.into(),
            item_stack: None,
            use_player_team: true,
            item_tints: Vec::new(),
            tint: WHITE,
        });
    }
}

const TOOLTIP_TAB_COLOR: [f32; 4] = rgb(0x5555FF);

fn tabs_containing(kind: ItemKind) -> &'static [&'static str] {
    static INDEX: OnceLock<HashMap<ItemKind, Vec<&'static str>>> = OnceLock::new();
    static EMPTY: &[&str] = &[];
    INDEX
        .get_or_init(|| {
            let mut map: HashMap<ItemKind, Vec<&'static str>> = HashMap::new();
            for tab in TABS.iter() {
                let meta = tab.meta();
                if let ItemSource::Static(list) = meta.items {
                    for &k in list {
                        map.entry(k).or_default().push(meta.title);
                    }
                }
            }
            map
        })
        .get(&kind)
        .map(Vec::as_slice)
        .unwrap_or(EMPTY)
}

/// Vanilla `CreativeModeInventoryScreen.getTooltipFromContainerItem`: the
/// stack's own tooltip (as every screen draws it), with the names of the tabs
/// holding that exact stack under its name, except in a category tab's grid.
fn build_item_tooltip_lines(
    stack: &ItemStack,
    advanced: bool,
    tab_names: bool,
) -> Vec<TooltipLine> {
    let mut lines = container::stack_tooltip(stack, advanced);
    // The tabs list plain stacks, so a stack with its own components (a
    // server's named, lored item) is in none of them.
    let is_plain = |data: &&ItemStackData| data.component_patch.iter().next().is_none();
    let Some(data) = stack.as_present().filter(is_plain) else {
        return lines;
    };
    if lines.is_empty() || !tab_names {
        return lines;
    }
    for (i, &title) in tabs_containing(data.kind).iter().enumerate() {
        lines.insert(
            1 + i,
            TooltipLine::new(title.to_string(), TOOLTIP_TAB_COLOR),
        );
    }
    lines
}

/// How much of the search box its text takes, and how wide a text is there.
fn search_text<'w>(panel: &Panel, width: TextWidth<'w>) -> (f32, impl Fn(&str) -> f32 + 'w) {
    let size = FONT_SIZE * panel.scale;
    let inner_w = SEARCH_BOX[2] * panel.scale;
    (inner_w, move |text: &str| width(text, size))
}

fn draw_search_box(
    elements: &mut Vec<MenuElement>,
    field: &TextFieldState,
    panel: &Panel,
    text_width: TextWidth<'_>,
) {
    let [x, y, _, h] = panel.pixels(SEARCH_BOX);
    let scale = panel.scale;
    let fs = FONT_SIZE * scale;
    let (inner_w, width) = search_text(panel, text_width);
    let info = field.render_info(inner_w, true, &width);
    let shown = &field.value()[info.display_start..info.display_end];
    common::push_field_text(
        elements,
        &info,
        shown,
        None,
        x + scale,
        y + (h - fs) / 2.0,
        fs,
        scale,
        scale,
        WHITE,
        None,
        &width,
    );
}

fn draw_scrollbar(elements: &mut Vec<MenuElement>, panel: &Panel, scroll: f32, disabled: bool) {
    let [x, y, _, h] = SCROLLBAR;
    let span = h - SCROLLBAR_HANDLE_H - SCROLLBAR_HANDLE_PAD;
    let sprite = if disabled {
        SpriteId::CreativeScrollerDisabled
    } else {
        SpriteId::CreativeScroller
    };
    panel.image(
        elements,
        sprite,
        x,
        y + scroll * span,
        SCROLLBAR_HANDLE_W,
        SCROLLBAR_HANDLE_H,
    );
}

/// What `tab` lists, as far as the server's version has it.
fn listed(tab: CreativeTab, search: &str) -> Vec<ItemStack> {
    let remaps = RegistryRemaps::from_native(crate::version::session_protocol());
    let known = |kind: &ItemKind| {
        remaps.is_some_and(|r| r.remap(ClientRegistry::Item, kind.to_u32()).is_some())
    };
    let items: Vec<ItemKind> = match tab.meta().items {
        ItemSource::Static(list) => list.iter().copied().filter(known).collect(),
        ItemSource::Search => {
            let raw = search.to_lowercase();
            let needle = raw.strip_prefix('#').unwrap_or(&raw);
            let is_found = |kind: &ItemKind| {
                needle.is_empty() || item_resource_name(*kind).to_lowercase().contains(needle)
            };
            let items = search_items_cached().iter().copied();
            items.filter(known).filter(is_found).collect()
        }
        ItemSource::Empty => Vec::new(),
    };
    items
        .into_iter()
        .map(|kind| ItemStack::new(kind, 1))
        .collect()
}

fn search_items_cached() -> &'static [ItemKind] {
    static CACHE: OnceLock<Vec<ItemKind>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for tab in TABS.iter() {
            if let ItemSource::Static(list) = tab.meta().items {
                for &kind in list {
                    if seen.insert(kind) {
                        out.push(kind);
                    }
                }
            }
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::player::enchantments::EnchantmentRules;
    use crate::player::menu_click::V26_3;
    use crate::recipe::{ItemTags, RecipeData};
    use crate::ui::text_edit::KeyMods;

    #[test]
    fn wheel_moves_a_row_per_line_and_clamps() {
        let rows = 4;
        let one_down = subtract_input_from_scroll(0.0, -1.0, rows);
        assert_eq!(first_row(one_down, rows), 1);
        // A fractional (trackpad) input moves part of a row.
        let half = subtract_input_from_scroll(one_down, -0.5, rows);
        assert_eq!(half, 0.375);
        assert_eq!(subtract_input_from_scroll(0.0, 3.0, rows), 0.0);
        assert_eq!(subtract_input_from_scroll(1.0, -10.0, rows), 1.0);
    }

    #[test]
    fn hidden_rows_count_past_the_visible_five() {
        assert_eq!(hidden_rows(45), 0);
        assert_eq!(hidden_rows(46), 1);
        assert_eq!(hidden_rows(90), 5);
    }

    #[test]
    fn survival_inventory_tab_requests_vanilla_player_preview() {
        let mut state = CreativeState::new();
        let mut inventory = Inventory::new();
        inventory.set_slot(5, ItemStack::new(ItemKind::DiamondHelmet, 1));
        let panel = panel(390.0, 272.0, 2.0);
        let preview =
            |state: &CreativeState| player_preview(state, &panel, (200.0, 100.0), &inventory);
        assert!(preview(&state).is_none());

        state.tab = CreativeTab::SurvivalInventory;
        let preview = preview(&state).expect("survival inventory tab must render the player");
        assert_eq!(preview.rect, [146.0, 12.0, 64.0, 86.0]);
        assert_eq!(preview.gui_scale, 2.0);
        assert_eq!(preview.model_scale, 20.0);
        assert_eq!(preview.cursor, (200.0, 100.0));
        assert!(preview.armor[0].is_some());
    }

    /// The screen, up for a player with something in the hotbar.
    struct Screened {
        state: CreativeState,
        mouse: ContainerMouse,
        inventory: Inventory,
        throttle: DropThrottle,
        menu: MenuState,
        panel: Panel,
        cursor: (f32, f32),
    }

    impl Screened {
        fn new(tab: CreativeTab) -> Self {
            let mut state = CreativeState::new();
            state.tab = tab;
            state.reopen();
            let mut inventory = Inventory::new();
            inventory.set_slot(36, ItemStack::new(ItemKind::Stone, 5));
            let mut screened = Self {
                state,
                mouse: ContainerMouse::default(),
                inventory,
                throttle: DropThrottle::default(),
                menu: MenuState::new(ContainerKind::Player),
                panel: panel(800.0, 600.0, 2.0),
                cursor: (0.0, 0.0),
            };
            screened.frame(&[], &[]);
            screened
        }

        /// A frame with what came in since the one before.
        fn frame(&mut self, events: &[MenuEvent], typed: &[TextInputEvent]) -> Vec<Told> {
            let (tags, recipes) = (ItemTags::default(), RecipeData::default());
            let enchantments = EnchantmentRules::default();
            let mut player = CreativePlayer {
                rules: Rules {
                    protocol: V26_3,
                    infinite: true,
                    selected: 0,
                    can_drop: true,
                    tags: &tags,
                    recipes: &recipes,
                    enchantments: &enchantments,
                    patterns: &|_| Vec::new(),
                },
                menu: &mut self.menu,
                inventory: &mut self.inventory,
                throttle: &mut self.throttle,
            };
            let text_width = |text: &str, _: f32| text.len() as f32;
            let came = CreativeInput {
                events,
                typed,
                moved_to: Some(self.cursor),
                bindings: &KeyBindings::default(),
                text_width: &text_width,
            };
            let (state, mouse) = (&mut self.state, &mut self.mouse);
            let played = state.play(mouse, &mut player, self.panel, &came);
            let drawn = draw(
                &mut Vec::new(),
                state,
                self.panel,
                self.cursor,
                played.preview,
                player.inventory,
                false,
                &text_width,
            );
            let mut told = played.told;
            told.extend(state.drawn(mouse, &mut player, drawn).told);
            told
        }

        fn hover(&mut self, target: HoverTarget) {
            self.cursor = slot_center(&self.state, target, [0.0; 2], &self.panel).unwrap();
            self.frame(&[], &[]);
        }

        fn click(&mut self, at: (f32, f32)) -> Vec<Told> {
            let button = MouseButton::Left;
            self.frame(&[pressed(button, at), released(button, at)], &[])
        }

        /// Presses `key`, which types `text`.
        fn press(&mut self, code: KeyCode, ctrl: bool, text: &str) -> Vec<Told> {
            let input = InputKey::Keyboard(code);
            let mods = KeyMods {
                shift: false,
                ctrl,
                alt: false,
                super_key: false,
            };
            let mut typed = vec![TextInputEvent::Key { code, mods }];
            typed.extend(text.chars().map(TextInputEvent::Char));
            self.frame(&[MenuEvent::Key { input, ctrl }], &typed)
        }

        fn click_tab(&mut self, tab: CreativeTab) -> Vec<Told> {
            let [x, y, ..] = self.panel.pixels(tab.rect());
            self.click((x + 10.0, y + 10.0))
        }
    }

    fn pressed(button: MouseButton, at: (f32, f32)) -> MenuEvent {
        MenuEvent::Press {
            button,
            at,
            shift: false,
            time: Instant::now(),
        }
    }

    fn released(button: MouseButton, at: (f32, f32)) -> MenuEvent {
        MenuEvent::Release {
            button,
            at,
            shift: false,
        }
    }

    fn stone(count: i32) -> ItemStack {
        ItemStack::new(ItemKind::Stone, count)
    }

    const NOTHING: [Told; 0] = [];

    #[test]
    fn the_drop_key_throws_one_or_the_stack() {
        let mut screen = Screened::new(CreativeTab::BuildingBlocks);
        screen.hover(HoverTarget::Slot(36));
        let thrown = |count| [Told::Swing, Told::Drop(stone(count))];
        let slot = |count| Told::Slot(36, stone(count));
        let mut told = thrown(1).to_vec();
        told.push(slot(4));
        assert_eq!(screen.press(KeyCode::KeyQ, false, "q"), told);
        let mut told = thrown(4).to_vec();
        told.push(Told::Slot(36, ItemStack::Empty));
        assert_eq!(screen.press(KeyCode::KeyQ, true, ""), told);
    }

    /// The chat key goes to the search and isn't typed there; a digit over a
    /// stack swaps it, and anywhere else it is typed.
    #[test]
    fn the_search_has_the_keys() {
        let mut screen = Screened::new(CreativeTab::Combat);
        screen.state.tell_slots(&screen.inventory);
        assert_eq!(screen.press(KeyCode::KeyT, false, "t"), NOTHING);
        assert!(screen.state.tab == CreativeTab::Search);
        assert_eq!(screen.state.search.value(), "");
        assert_eq!(screen.press(KeyCode::KeyT, false, "t"), NOTHING);
        assert_eq!(screen.press(KeyCode::Digit1, false, "1"), NOTHING);
        assert_eq!(screen.state.search.value(), "t1");
        screen.hover(HoverTarget::Slot(36));
        let told = screen.press(KeyCode::Digit2, false, "2");
        assert_eq!(
            told,
            [Told::Slot(36, ItemStack::Empty), Told::Slot(37, stone(5)),]
        );
        assert_eq!(screen.state.search.value(), "t1");
    }

    /// A right press on the search box is the box's, so that the click before
    /// it still has the button's release.
    #[test]
    fn the_search_box_has_every_button() {
        let mut screen = Screened::new(CreativeTab::Search);
        screen.state.tell_slots(&screen.inventory);
        screen.hover(HoverTarget::Catalog(0));
        screen.frame(&[pressed(MouseButton::Left, screen.cursor)], &[]);
        assert!(screen.state.cursor_item.is_present());
        let [x, y, ..] = screen.panel.pixels(SEARCH_BOX);
        screen.hover(HoverTarget::Slot(37));
        let right = MouseButton::Right;
        let click = [pressed(right, (x, y)), released(right, screen.cursor)];
        assert_eq!(screen.frame(&click, &[]), NOTHING);
        let click = [
            pressed(right, screen.cursor),
            released(right, screen.cursor),
        ];
        assert_eq!(screen.frame(&click, &[]).len(), 1);
    }

    /// A tab opens as the button is let go, and only another one or the
    /// screen opening clears the search.
    #[test]
    fn a_tab_opens_on_the_release() {
        let mut screen = Screened::new(CreativeTab::Search);
        screen.press(KeyCode::KeyA, false, "a");
        screen.click_tab(CreativeTab::Search);
        assert_eq!(screen.state.search.value(), "a");
        screen.click_tab(CreativeTab::Combat);
        assert!(screen.state.tab == CreativeTab::Combat);
        assert_eq!(screen.state.search.value(), "");
    }

    /// The server is told of the slots as the screen is put up, and of each
    /// that it sets itself then.
    #[test]
    fn the_server_hears_of_the_slots() {
        let mut screen = Screened::new(CreativeTab::Combat);
        assert!(screen.state.is_new);
        let told = screen.state.tell_slots(&screen.inventory);
        assert_eq!(told, [Told::Slot(36, stone(5))]);
        assert_eq!(screen.state.tell_slots(&screen.inventory), NOTHING);
        screen.inventory.set_slot(9, stone(1));
        let told = screen.state.tell_slots(&screen.inventory);
        assert_eq!(told, [Told::Slot(9, stone(1))]);
        screen.state.forget_player();
        assert_eq!(screen.state.tell_slots(&screen.inventory).len(), 2);
    }

    /// Another size leaves the row and the search as they are.
    #[test]
    fn a_resize_keeps_the_place() {
        let mut screen = Screened::new(CreativeTab::Search);
        screen.press(KeyCode::KeyO, false, "o");
        for _ in 0..3 {
            screen.frame(&[MenuEvent::Scroll { x: 0.0, y: -1.0 }], &[]);
        }
        let row = |state: &CreativeState| first_row(state.scroll, state.hidden_rows());
        assert_eq!(row(&screen.state), 3);
        screen.panel = panel(900.0, 700.0, 2.0);
        screen.frame(&[], &[]);
        assert_eq!(row(&screen.state), 3);
        assert_eq!(screen.state.search.value(), "o");
    }

    /// The scrollbar's handle follows the cursor from the press on it, and no
    /// slot has the drag.
    #[test]
    fn the_scrollbar_is_dragged() {
        let mut screen = Screened::new(CreativeTab::BuildingBlocks);
        let [x, y, w, h] = screen.panel.pixels(SCROLLBAR);
        let at = (x + w / 2.0, y + 1.0);
        screen.frame(&[pressed(MouseButton::Left, at)], &[]);
        screen.cursor = (x + w / 2.0, y + h + 50.0);
        assert_eq!(screen.frame(&[], &[]), NOTHING);
        assert_eq!(screen.state.scroll, 1.0);
        screen.cursor = (0.0, y);
        screen.frame(&[], &[]);
        assert_eq!(screen.state.scroll, 0.0);
    }
}
