//! The open menu between its screen, the player's stacks and the server.
//! What a click does is done here at once, and the server is told what came
//! of it (`MultiPlayerGameMode.handleContainerInput`).

use std::sync::Arc;

use azalea_core::registry_holder::RegistryHolder;
use azalea_inventory::{ItemStack, ItemStackData};
use azalea_protocol::packets::game::ServerboundGamePacket;
use azalea_protocol::packets::game::s_bundle_item_selected::ServerboundBundleItemSelected;
use azalea_protocol::packets::game::s_container_button_click::ServerboundContainerButtonClick;
use azalea_protocol::packets::game::s_container_close::ServerboundContainerClose;
use azalea_protocol::packets::game::s_container_slot_state_changed::ServerboundContainerSlotStateChanged;
use azalea_protocol::packets::game::s_rename_item::ServerboundRenameItem;
use azalea_protocol::packets::game::s_select_trade::ServerboundSelectTrade;
use azalea_protocol::packets::game::s_set_creative_mode_slot::ServerboundSetCreativeModeSlot;
use winit::event::MouseButton;

use super::core::AppCore;
use super::input::InputState;
use super::phases::in_game::GameState;
use crate::audio::AudioEngine;
use crate::entity::components::Position;
use crate::net::connection::ConnectionHandle;
use crate::net::item_codec::{ContainerClick, WireItems};
use crate::net::sender::PacketSender;
use crate::player::creative_click::Told;
use crate::player::enchantments::EnchantmentRules;
use crate::player::interaction::{InteractionHand, send_use_swing};
use crate::player::menu_click::{ContainerKind, Menu, MenuClick, Place, Rules};
use crate::player::{LocalPlayer, is_creative, is_spectator};
use crate::recipe::RecipeBookState;
use crate::ui::bundle::{self, NO_SELECTION};
use crate::ui::container::{ContainerResult, Panel};
use crate::ui::container_mouse::{
    Actions, ContainerMouse, DragPreview, MenuEvent, Screen, Widget, stop_hovering,
};
use crate::ui::creative_inventory::{
    CreativeInput, CreativeOutcome, CreativePlayer, CreativeState, TextWidth,
};
use crate::ui::text_edit::TextInputEvent;
use crate::version::session_protocol;

/// A menu other than the player's own that is open on both sides
/// (`Player.containerMenu`), whether or not its screen still is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OtherMenu {
    pub id: i32,
    pub kind: ContainerKind,
}

/// A menu the player closed, which the server has yet to be told of.
#[derive(Clone, Copy, Debug)]
pub struct LeftMenu {
    id: i32,
    /// The slot of the bundle that was under the cursor.
    bundle: Option<u16>,
}

/// What acting on a menu takes besides the game.
#[derive(Clone, Copy)]
pub(crate) struct MenuCtx<'a> {
    /// The hotbar slot in hand.
    selected: u8,
    sender: &'a PacketSender,
    audio: &'a AudioEngine,
}

impl AppCore {
    pub(crate) fn menu_ctx<'a>(&'a self, connection: &'a ConnectionHandle) -> MenuCtx<'a> {
        MenuCtx {
            selected: self.input.selected_slot(),
            sender: &connection.packet_tx,
            audio: &self.audio,
        }
    }
}

/// What came in for the menu on screen since it was drawn.
pub(crate) struct MenuInput<'a> {
    pub events: Vec<MenuEvent>,
    /// What was typed, for an anvil's name field.
    pub typed: &'a [TextInputEvent],
    /// The recipe book's search has the keys.
    pub is_searching: bool,
    /// Whether the recipe book had the press of this button.
    pub book_takes: &'a dyn Fn(MouseButton) -> bool,
    pub text_width: &'a dyn Fn(&str) -> f32,
}

/// What came of the input to the menu on screen.
#[derive(Default)]
pub(crate) struct Played {
    /// The slots that were clicked.
    pub clicked: Vec<i16>,
    /// What a drag shows from now on.
    pub preview: Option<DragPreview>,
    /// How far the wheel turned besides over a bundle.
    pub wheel: f32,
}

/// What decides a click of `player`'s besides the menu, with the hotbar slot
/// `selected` in hand.
fn rules<'a>(
    player: &LocalPlayer,
    selected: u8,
    recipe_book: &'a RecipeBookState,
    enchantments: &'a EnchantmentRules,
) -> Rules<'a> {
    Rules {
        protocol: session_protocol(),
        infinite: is_creative(player.game_mode),
        selected: usize::from(selected),
        can_drop: player.drop_spam.can_drop(),
        tags: recipe_book.item_tags(),
        recipes: &recipe_book.data,
        enchantments,
        patterns: &loom_patterns,
    }
}

/// The patterns a loom offers for a pattern item.
fn loom_patterns(item: Option<&ItemStackData>) -> Vec<i32> {
    let patterns = crate::banner::selectable_patterns(item).into_iter();
    patterns.map(|(id, _)| id as i32).collect()
}

impl GameState {
    /// The screen of a menu is up, the creative inventory's too.
    pub fn menu_is_up(&self) -> bool {
        self.creative_inventory_open || self.open_menu_id().is_some()
    }

    /// The player leaves the screen of a menu
    /// (`AbstractContainerScreen.onClose`).
    pub fn leave_menu(&mut self) {
        let hovered = self.menu_mouse.hovered();
        let bundle = hovered.and_then(|slot| self.leave_bundle(slot));
        self.close_container();
        if let Some(left) = &mut self.left_menu {
            left.bundle = bundle;
        }
    }

    /// The bundle in `slot` of the menu on screen has nothing picked any more.
    /// What the server knows the slot as, if there is one.
    fn leave_bundle(&mut self, slot: u16) -> Option<u16> {
        if self.creative_inventory_open {
            let inventory = &mut self.player.inventory;
            return self.creative_state.leave_bundle(slot, inventory);
        }
        if !self.is_bundle_slot(slot) {
            return None;
        }
        let mut stack = self.menu_slots()[usize::from(slot)].clone();
        bundle::toggle(&mut stack, NO_SELECTION);
        self.set_menu_slot(usize::from(slot), stack);
        Some(slot)
    }

    /// There is a bundle in `slot` of the container on screen, or of the
    /// survival inventory.
    fn is_bundle_slot(&self, slot: u16) -> bool {
        let stack = self.menu_slots().get(usize::from(slot));
        let stack = stack.and_then(ItemStack::as_present);
        stack.is_some_and(bundle::is_bundle)
    }

    /// The menu was drawn with the cursor off `slot`, where it was before
    /// (`AbstractContainerScreen.onStopHovering`).
    pub(crate) fn leave_slot(&mut self, ctx: MenuCtx<'_>, slot: u16) {
        if self.is_bundle_slot(slot) {
            self.act_on_menu(ctx, |menu, wire| stop_hovering(menu, slot, wire));
        }
    }

    /// Closes the menu on screen, of which the server is told in this frame
    /// (`LocalPlayer.closeContainer`).
    pub fn close_container(&mut self) {
        if !self.menu_is_up() {
            return;
        }
        self.left_menu = Some(LeftMenu {
            id: self.other_menu.take().map_or(0, |menu| menu.id),
            bundle: None,
        });
        self.close_menu();
        self.close_creative_inventory();
    }

    /// Tells the server of the menu the player left, so it returns or drops
    /// what was in hand and in a crafting grid.
    pub fn tell_left_menu(&mut self, connection: &ConnectionHandle) {
        let Some(left) = self.left_menu.take() else {
            return;
        };
        send_close(&connection.packet_tx, left.id);
        // `onStopHovering`, once the menu is closed.
        if let Some(slot) = left.bundle {
            send_bundle_selection(&connection.packet_tx, slot, NO_SELECTION);
        }
    }

    /// Tells the server of what changed in the player's slots since, if the
    /// creative inventory is up. It does so for each slot the server sets,
    /// too (`handleContainerSetSlot`).
    pub fn tell_creative_slots(&mut self, connection: &ConnectionHandle) {
        if self.creative_inventory_open {
            let told = self.creative_state.tell_slots(&self.player.inventory);
            self.tell_creative(&connection.packet_tx, told);
        }
    }

    /// Tells the server of what was done in the creative inventory.
    fn tell_creative(&mut self, sender: &PacketSender, told: Vec<Told>) {
        let is_creative = is_creative(self.player.game_mode);
        for told in told {
            match told {
                Told::Swing => self
                    .interaction
                    .swing_use(sender, InteractionHand::MainHand),
                Told::Bundle(slot, entry) => send_bundle_selection(sender, slot, entry),
                Told::Slot(slot, stack) if is_creative => {
                    send_creative_slot(sender, slot, stack);
                }
                // What goes in slot -1 goes into the world.
                Told::Drop(stack) if is_creative => send_creative_slot(sender, u16::MAX, stack),
                Told::Slot(..) | Told::Drop(_) => {}
            }
        }
    }

    /// Puts `stack` in one of the player's slots the way the creative
    /// inventory does. Whether the player may.
    #[cfg(feature = "test-harness")]
    pub(crate) fn set_creative_slot(
        &mut self,
        connection: &ConnectionHandle,
        slot: u16,
        stack: ItemStack,
    ) -> bool {
        let may = is_creative(self.player.game_mode);
        if may {
            self.tell_creative(&connection.packet_tx, vec![Told::Slot(slot, stack.clone())]);
            self.player.inventory.set_slot(usize::from(slot), stack);
        }
        may
    }

    /// Does what came in for the creative inventory, as it was last drawn; it
    /// is on `panel` from now on. What a drag shows in it.
    pub(crate) fn play_creative_input(
        &mut self,
        ctx: MenuCtx<'_>,
        input: &InputState,
        panel: Panel,
        (events, typed): (&[MenuEvent], &[TextInputEvent]),
        text_width: TextWidth<'_>,
    ) -> Option<DragPreview> {
        let came = CreativeInput {
            events,
            typed,
            moved_to: input.cursor_moved_this_frame().then(|| input.cursor_pos()),
            bindings: &input.key_bindings,
            text_width,
        };
        self.act_on_creative(ctx, |state, mouse, player| {
            state.play(mouse, player, panel, &came)
        })
    }

    /// The creative inventory was drawn as `drawn` says.
    pub(crate) fn creative_drawn(&mut self, ctx: MenuCtx<'_>, drawn: ContainerResult) {
        self.act_on_creative(ctx, |state, mouse, player| {
            state.drawn(mouse, player, drawn)
        });
    }

    fn act_on_creative(
        &mut self,
        ctx: MenuCtx<'_>,
        act: impl FnOnce(
            &mut CreativeState,
            &mut ContainerMouse,
            &mut CreativePlayer<'_>,
        ) -> CreativeOutcome,
    ) -> Option<DragPreview> {
        let rules = rules(
            &self.player,
            ctx.selected,
            &self.recipe_book,
            &self.enchantments,
        );
        let mut player = CreativePlayer {
            rules,
            menu: &mut self.inventory_menu,
            inventory: &mut self.player.inventory,
            throttle: &mut self.player.drop_spam,
        };
        let outcome = act(&mut self.creative_state, &mut self.menu_mouse, &mut player);
        self.tell_creative(ctx.sender, outcome.told);
        for sound in outcome.sounds {
            sound.play(ctx.audio, self.player.position);
        }
        outcome.preview
    }

    /// `handleRespawn` for a menu that is still open.
    pub fn close_other_menu(&mut self, connection: &ConnectionHandle) {
        if let Some(menu) = self.other_menu.take() {
            send_close(&connection.packet_tx, menu.id);
        }
    }

    /// Does `act` to the menu on screen, for the player and for the server.
    /// The slots that were clicked.
    pub(crate) fn act_on_menu(
        &mut self,
        ctx: MenuCtx<'_>,
        act: impl FnOnce(&mut Menu<'_>, &mut MenuWire<'_>),
    ) -> Vec<i16> {
        let (id, state_id) = match &self.open_container {
            Some(open) => (open.id, open.state_id),
            None => (0, self.inventory_state_id),
        };
        let mut wire = MenuWire {
            ctx,
            registries: self.registries.clone(),
            id,
            state_id,
            is_open: self.other_menu.map_or(0, |menu| menu.id) == id,
            is_spectator: is_spectator(self.player.game_mode),
            at: self.player.position,
            clicked: Vec::new(),
            swung: false,
        };
        let rules = rules(
            &self.player,
            ctx.selected,
            &self.recipe_book,
            &self.enchantments,
        );
        let inventory = self.player.inventory.by_index();
        let carried = std::mem::take(&mut self.cursor_item);
        let level = self.player.experience_level;
        let (kind, state, slots) = match &mut self.open_container {
            Some(open) => (
                open.screen.click_kind(),
                &mut open.state,
                open.slots.as_slice(),
            ),
            None => (
                ContainerKind::Player,
                &mut self.inventory_menu,
                self.player.inventory.slots(),
            ),
        };
        let mut menu = Menu::new(kind, rules, state, slots, inventory, carried, level);
        act(&mut menu, &mut wire);
        wire.tell(&mut menu);

        let left = menu.finish();
        match &mut self.open_container {
            Some(open) => {
                open.slots = left.slots;
                self.player.inventory.set_by_index(left.inventory);
            }
            None => self.player.inventory.set_contents(left.slots),
        }
        self.cursor_item = left.carried;
        self.player.experience_level = (level - left.outcome.levels_spent).max(0);
        let merchant_xp = left.outcome.merchant_xp;
        self.merchant.xp = self.merchant.xp.saturating_add_signed(merchant_xp);
        if wire.swung {
            self.interaction.start_swing(InteractionHand::MainHand);
        }
        wire.clicked
    }

    /// One click on the menu on screen.
    #[cfg(feature = "test-harness")]
    pub(crate) fn click_menu(&mut self, ctx: MenuCtx<'_>, click: MenuClick) {
        self.act_on_menu(ctx, |menu, wire| {
            crate::ui::container_mouse::click_slot(menu, click, wire)
        });
    }

    /// Does what came in for the menu on screen, as it was last drawn.
    pub(crate) fn play_menu_input(
        &mut self,
        ctx: MenuCtx<'_>,
        input: &InputState,
        came: MenuInput<'_>,
    ) -> Played {
        let mut mouse = std::mem::take(&mut self.menu_mouse);
        // What came in before the screen was drawn once wasn't for it.
        let layout = mouse.take_layout();
        let mut anvil = None;
        let mut is_idle = came.events.is_empty() && !mouse.is_dragging();
        if let Some(open) = &mut self.open_container
            && open.anvil.is_some()
        {
            anvil = open.anvil.take();
            is_idle &= came.typed.is_empty() && !open.state.shows_name();
        }
        let mut played = Played::default();
        if !is_idle {
            played.clicked = self.act_on_menu(ctx, |menu, wire| {
                if let Some(anvil) = &mut anvil {
                    anvil.show_name(menu, came.text_width);
                    for event in came.typed {
                        // `slotChanged` leaves the field to be typed in only
                        // with something to name.
                        if menu.item(0).is_empty() {
                            break;
                        }
                        anvil.type_in(event, came.text_width);
                        menu.rename(anvil.field.value());
                        wire.tell(menu);
                    }
                }
                let Some(layout) = &layout else { return };
                let screen = Screen {
                    layout,
                    bindings: &input.key_bindings,
                    protocol: session_protocol(),
                };
                for event in &came.events {
                    match *event {
                        MenuEvent::Press { button, time, .. } if (came.book_takes)(button) => {
                            mouse.press_elsewhere(button, time);
                        }
                        MenuEvent::Press {
                            button,
                            at,
                            shift,
                            time,
                        } => mouse.press(menu, screen, (button, at), shift, time, wire),
                        MenuEvent::Release { button, at, shift } => {
                            mouse.release(menu, screen, (button, at), shift, wire);
                        }
                        MenuEvent::Scroll { x, y } => {
                            if !mouse.scrolled(menu, (x, y), wire) {
                                played.wheel += y;
                            }
                        }
                        MenuEvent::Key { input, ctrl } => {
                            let is_naming =
                                menu.kind == ContainerKind::Anvil && menu.item(0).is_present();
                            if !came.is_searching && !is_naming {
                                mouse.key(menu, screen.bindings, input, ctrl, wire);
                            }
                        }
                    }
                }
                if input.cursor_moved_this_frame() {
                    mouse.moved(menu, layout, input.cursor_pos());
                }
                played.preview = mouse.preview(menu);
                if let Some(anvil) = &mut anvil {
                    anvil.show_name(menu, came.text_width);
                }
            });
        }
        if let Some(open) = &mut self.open_container {
            open.anvil = anvil;
        }
        self.menu_mouse = mouse;
        played
    }

    /// Takes the server's word for what is in slots of the menu `id`, not the
    /// player's own (`AbstractContainerMenu.initializeContents`, `setItem`).
    pub(crate) fn fill_menu(
        &mut self,
        ctx: MenuCtx<'_>,
        (id, state_id): (i32, u32),
        stacks: impl IntoIterator<Item = (usize, ItemStack)>,
    ) {
        let Some(menu) = self.other_menu.filter(|menu| menu.id == id) else {
            return;
        };
        if self.open_menu_id() != Some(id) {
            // Its screen is gone, but the player's stacks are still told of
            // as this menu's slots.
            for (slot, stack) in stacks {
                if let Place::Inventory(index) = menu.kind.place(slot) {
                    self.player.inventory.set_index(index, stack);
                }
            }
            self.sync_container_from_inventory();
            return;
        }
        self.set_container_state_id(state_id);
        if menu.kind.makes_results() {
            self.act_on_menu(ctx, |menu, _| {
                for (slot, stack) in stacks {
                    menu.set(slot, stack);
                }
            });
        } else {
            for (slot, stack) in stacks {
                self.set_menu_slot(slot, menu.kind.settle(slot, stack));
            }
        }
    }
}

/// Tells the server what is done to a menu, and plays what it sounds like.
pub(crate) struct MenuWire<'a> {
    ctx: MenuCtx<'a>,
    registries: Arc<RegistryHolder>,
    id: i32,
    state_id: u32,
    /// The menu on screen is the one open for the server too.
    is_open: bool,
    is_spectator: bool,
    /// Where the player is.
    at: Position,
    clicked: Vec<i16>,
    swung: bool,
}

impl MenuWire<'_> {
    /// Tells the server what came of the last thing done besides the click
    /// that goes out after it.
    fn tell(&mut self, menu: &mut Menu<'_>) {
        let (sender, outcome) = (self.ctx.sender, &mut menu.outcome);
        for name in outcome.renames.drain(..) {
            sender.send(ServerboundGamePacket::RenameItem(ServerboundRenameItem {
                name,
            }));
        }
        for _ in outcome.drops.drain(..) {
            send_use_swing(sender, InteractionHand::MainHand);
            self.swung = true;
        }
        for sound in outcome.sounds.drain(..) {
            sound.play(self.ctx.audio, self.at);
        }
    }
}

impl Actions for MenuWire<'_> {
    /// `AbstractContainerScreen.slotClicked`.
    fn click(&mut self, menu: &mut Menu<'_>, click: MenuClick) {
        let sender = self.ctx.sender;
        if !self.is_spectator
            && let Some((slot_id, new_state)) = menu.toggle_slot(click)
        {
            sender.send(ServerboundGamePacket::ContainerSlotStateChanged(
                ServerboundContainerSlotStateChanged {
                    slot_id,
                    container_id: self.id,
                    new_state,
                },
            ));
            let pitch = if new_state { 1.0 } else { 0.75 };
            self.ctx.audio.play_ui_sound("ui.button.click", 0.4, pitch);
        }
        self.clicked.push(click.slot);
        if !self.is_open {
            return;
        }

        let changed = menu.click(click);
        self.tell(menu);
        let click = ContainerClick {
            container_id: self.id,
            state_id: self.state_id,
            slot: click.slot,
            button: click.button,
            input: click.input,
            changed: &changed,
            carried: &menu.carried,
        };
        let frame = WireItems::of_session().container_click_frame(&click, &self.registries);
        sender.send_raw(frame);
    }

    fn press(&mut self, menu: &mut Menu<'_>, widget: Widget) -> bool {
        match widget {
            Widget::Own => {}
            Widget::Menu(button_id) => {
                let at = button_id as usize;
                if !menu.pick(at, at + 1) {
                    return false;
                }
                let sound = match menu.kind {
                    ContainerKind::Loom => Some("ui.loom.select_pattern"),
                    ContainerKind::Stonecutter => Some("ui.stonecutter.select_recipe"),
                    _ => None,
                };
                if let Some(sound) = sound {
                    self.ctx.audio.play_ui_sound(sound, 1.0, 1.0);
                }
                send_menu_button(self.ctx.sender, self.id, button_id);
            }
            Widget::Trade(at) => {
                self.ctx.audio.play_ui_click();
                menu.pick_offer(at);
                self.ctx
                    .sender
                    .send(ServerboundGamePacket::SelectTrade(ServerboundSelectTrade {
                        item: at as u32,
                    }));
            }
        }
        true
    }

    fn selected(&mut self, slot: u16, entry: i32) {
        send_bundle_selection(self.ctx.sender, slot, entry);
    }
}

/// `MultiPlayerGameMode.handleInventoryButtonClick`.
pub(crate) fn send_menu_button(sender: &PacketSender, container_id: i32, button_id: u32) {
    sender.send(ServerboundGamePacket::ContainerButtonClick(
        ServerboundContainerButtonClick {
            container_id,
            button_id,
        },
    ));
}

fn send_close(sender: &PacketSender, container_id: i32) {
    sender.send(ServerboundGamePacket::ContainerClose(
        ServerboundContainerClose { container_id },
    ));
}

/// `handleCreativeModeItemAdd`.
fn send_creative_slot(sender: &PacketSender, slot_num: u16, item_stack: ItemStack) {
    sender.send(ServerboundGamePacket::SetCreativeModeSlot(
        ServerboundSetCreativeModeSlot {
            slot_num,
            item_stack,
        },
    ));
}

fn send_bundle_selection(sender: &PacketSender, slot: u16, selected: i32) {
    sender.send(ServerboundGamePacket::BundleItemSelected(
        ServerboundBundleItemSelected {
            slot_id: i32::from(slot),
            selected_item_index: selected as u32,
        },
    ));
}
