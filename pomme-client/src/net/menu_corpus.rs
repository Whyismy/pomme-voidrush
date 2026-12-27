//! Clicks on random menus, as the real client of each version made them, held
//! against the client's own menus: what a click changes, what goes out for it
//! and what it does besides.
//!
//! A recording starts with the registries, tags and recipes its server sent
//! (`configuration|play NAME FRAME`). `menu NAME key=value…` begins a menu,
//! which the packets of `slot N FRAME`, `carried FRAME` and `offers FRAME`
//! fill. Then `hover SLOT ENTRY` picks a bundle's entry, `type "NAME"` types
//! in an anvil and `button N` presses one of the menu's.
//!
//! What the client did is among that: `click DROPS FRAME` is a click, by the
//! packet it sent, and how many stacks it dropped; `rename "NAME"` and
//! `bundle SLOT ENTRY` are the other packets there are.
//!
//! With `screen WIDTH HEIGHT` the clicks are those its screen made of the
//! mouse and the keys: `place N X Y` is where a slot is on its panel and
//! `bind ACTION BUTTON` a mouse button bound to a key's action. `press BUTTON
//! X Y SHIFT MS`, `release BUTTON X Y SHIFT`, `drag X Y`, `scroll X Y` and
//! `key ACTION CTRL` came in, a frame being drawn after each `drag`. The menu
//! `creative` has the creative inventory on screen ([`creative`]).
//!
//! `POMME_MENU_CLICKS=<file>`, made by a client of `POMME_PROTOCOL`, is a
//! whole recording (`tools/vanilla-oracle`) to play in place of the samples.

mod creative;

use std::collections::HashMap;
use std::io::Read;
use std::time::{Duration, Instant};

use azalea_inventory::components::ProvidesBannerPatterns;
use azalea_inventory::operations::ClickType;
use azalea_inventory::{ItemStack, ItemStackData};
use azalea_protocol::packets::config::ClientboundConfigPacket;
use azalea_registry::builtin::EntityKind;
use azalea_registry::{DataRegistry, HolderSet};
use pomme_protocol::codec::Reader;
use pomme_protocol::container::{ContainerPacket, read};
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use super::NetworkEvent;
use super::connection::registry_tags;
use super::item_codec::{ContainerClick, WireItems};
use super::translate::Translation;
use super::wire_corpus::Session;
use crate::app::input::{Action, HOTBAR_SLOTS, InputKey, KeyBindings};
use crate::player::enchantments::EnchantmentRules;
use crate::player::menu_click::{ContainerKind, Menu, MenuClick, MenuState, Rules};
use crate::recipe::{ItemTags, RecipeData};
use crate::ui::bundle::{self, NO_SELECTION};
use crate::ui::container_mouse::{
    Actions, ContainerMouse, Screen, SlotLayout, Widget, stop_hovering,
};
use crate::ui::furnace::FurnaceVariant;

const SAMPLES: [(i32, &[u8]); 3] = [
    (774, include_bytes!("menu-clicks/1.21.11.txt.gz")),
    (776, include_bytes!("menu-clicks/26.2.txt.gz")),
    (777, include_bytes!("menu-clicks/26.3.txt.gz")),
];

#[test]
fn every_click_does_what_vanillas_does() {
    if let Ok(path) = std::env::var("POMME_MENU_CLICKS") {
        let protocol = std::env::var("POMME_PROTOCOL").expect("POMME_PROTOCOL");
        let recording = std::fs::read_to_string(path).expect("the recording reads");
        play(protocol.parse().expect("a protocol"), &recording);
        return;
    }
    for (protocol, sample) in SAMPLES {
        let mut recording = String::new();
        flate2::read::GzDecoder::new(sample)
            .read_to_string(&mut recording)
            .expect("the sample unpacks");
        play(protocol, &recording);
    }
}

fn play(protocol: i32, recording: &str) {
    crate::version::set_session_protocol(protocol);
    let recording = recording.replace('\r', "");
    let mut menus = recording.split("\nmenu ");
    let server = Server::new(protocol, menus.next().expect("a head"));
    let (mut clicks, mut wrong) = (0, Vec::new());
    for menu in menus {
        match server.play(menu) {
            Ok(played) => clicks += played,
            Err(difference) => wrong.push(difference),
        }
    }
    crate::version::clear_session_protocol();
    let shown = wrong[..wrong.len().min(5)].join("\n");
    assert!(
        wrong.is_empty(),
        "{protocol}: {} menus differ\n{shown}",
        wrong.len()
    );
    assert!(clicks > 500, "{protocol}: only {clicks} clicks");
    println!("{protocol}: {clicks} clicks");
}

/// What the server told the client before the first menu.
struct Server {
    protocol: i32,
    session: Session,
    tags: ItemTags,
    recipes: RecipeData,
    enchantments: EnchantmentRules,
    /// Which banner patterns each tag has.
    patterns: HashMap<String, Vec<usize>>,
}

impl Server {
    fn new(protocol: i32, head: &str) -> Self {
        let translation = Translation::for_protocol(protocol);
        let translation = translation.as_ref();
        let mut server = Self {
            protocol,
            session: Session::new(protocol),
            tags: ItemTags::default(),
            recipes: RecipeData::default(),
            enchantments: EnchantmentRules::default(),
            patterns: HashMap::new(),
        };
        for line in head.lines() {
            let mut words = line.splitn(3, ' ');
            let mut word = || words.next().expect("three words");
            let (phase, name, frame) = (word(), word(), bytes(word()));
            let session = &mut server.session;
            match (phase, name) {
                ("configuration", "update_tags") => server.read_tags(translation, frame),
                ("configuration", _) => session.config(translation, &frame).expect(name),
                _ => session.game(translation, &frame).expect(name),
            }
        }
        server.enchantments.set_registry(&server.session.registries);
        for event in server.session.events_rx.try_iter() {
            if let NetworkEvent::RecipeData(recipes) = event {
                server.recipes = recipes;
            }
        }
        server
    }

    fn read_tags(&mut self, translation: Option<&Translation>, frame: Vec<u8>) {
        let frames = match translation {
            Some(t) => t.translate_config_frame(frame.into_boxed_slice()),
            None => vec![frame.into()],
        };
        for frame in frames {
            let packet = super::registry_wire::read_config(&frame).expect("tags read");
            let ClientboundConfigPacket::UpdateTags(packet) = packet else {
                panic!("not tags");
            };
            let of = |registry: &str| registry_tags(&packet.tags, &registry.into());
            self.tags = super::recipe_wire::item_tags(&packet.tags, translation);
            self.patterns = of("minecraft:banner_pattern").unwrap_or_default();
            self.enchantments
                .set_tags(of("minecraft:enchantment").unwrap_or_default());
        }
    }

    /// `LoomMenu.getSelectablePatterns`.
    fn patterns_for(&self, item: Option<&ItemStackData>) -> Vec<i32> {
        let tagged = |tag: &str| {
            let patterns = self.patterns.get(tag).into_iter().flatten();
            patterns.map(|id| *id as i32).collect()
        };
        let Some(item) = item else {
            return tagged("minecraft:no_item_required");
        };
        let provided = item.get_component::<ProvidesBannerPatterns>();
        match provided.map(|provided| provided.key.clone()) {
            Some(HolderSet::Named { key, .. }) => tagged(&key.to_string()),
            Some(HolderSet::Direct { contents }) => contents
                .iter()
                .map(|pattern| pattern.protocol_id() as i32)
                .collect(),
            None => Vec::new(),
        }
    }

    /// Plays one menu's clicks up to the first that goes another way, which
    /// is the error; how many there were.
    fn play(&self, menu: &str) -> Result<u32, String> {
        let items = WireItems::for_protocol(self.protocol);
        let mut lines = menu.lines();
        let head = lines.next().expect("a menu's head");
        let mut words = head.split(' ');
        let name = words.next().expect("a menu's name");
        let values: HashMap<&str, i32> = words
            .map(|word| {
                let (key, value) = word.split_once('=').expect("key=value");
                (key, number(value))
            })
            .collect();
        let value = |key: &str| values.get(key).copied().unwrap_or(0);
        if name == "creative" {
            return creative::play(self, value("selected") as usize, lines);
        }

        let kind = kind(name, value("columns") as u8);
        let mut state = MenuState::new(kind);
        if kind == ContainerKind::Crafter {
            for slot in 0..9 {
                state.data[slot] = (value("disabled") >> slot & 1) as i16;
            }
        }
        state.picked_offer = value("hint") as usize;
        let mut slots = Vec::new();
        let mut carried = ItemStack::Empty;
        let mut hands = None;
        let mut events = Vec::new();
        for line in lines {
            let (word, rest) = line.split_once(' ').expect("a word and more");
            match word {
                "slot" => {
                    let (slot, frame) = rest.split_once(' ').expect("a slot");
                    slots.push((number(slot) as usize, stack(items, frame)));
                }
                "carried" => carried = stack(items, rest),
                "offers" => {
                    let packet = container_packet(items, "merchant_offers", rest);
                    let event = super::container_wire::event(packet, items);
                    let Some(NetworkEvent::MerchantOffers { offers, .. }) = event else {
                        panic!("not offers");
                    };
                    state.offers = offers;
                }
                "screen" | "place" | "bind" => {
                    let hands = hands.get_or_insert_with(|| Hands::new(self.protocol));
                    hands.set(word, rest);
                }
                _ => events.push((word, rest)),
            }
        }

        let patterns = |item: Option<&ItemStackData>| self.patterns_for(item);
        let rules = Rules {
            protocol: self.protocol,
            infinite: value("creative") == 1,
            selected: value("selected") as usize,
            can_drop: true,
            tags: &self.tags,
            recipes: &self.recipes,
            enchantments: &self.enchantments,
            patterns: &patterns,
        };
        let level = value("level");
        let mut menu = Menu::new(
            kind,
            rules,
            &mut state,
            &[],
            Vec::new(),
            ItemStack::Empty,
            level,
        );
        for slot in 0..kind.slot_count() {
            let stack = slots.iter().find(|(at, _)| *at == slot);
            menu.set(
                slot,
                stack.map(|(_, stack)| stack.clone()).unwrap_or_default(),
            );
        }
        menu.carried = carried;

        let mut wire = Wire {
            server: self,
            items,
            menu: i32::from(kind != ContainerKind::Player),
            told: Vec::new(),
        };
        wire.tell_renames(&mut menu);
        let mut clicks = 0;
        let mut vanillas = Vec::new();
        // What vanilla did stands after what it did it for.
        let ends = [("", "")];
        for (index, (word, rest)) in events.iter().chain(&ends).enumerate() {
            let told = match *word {
                "rename" => Told::Rename(quoted(rest)),
                "bundle" => {
                    let [slot, entry] = numbers(rest);
                    Told::Bundle(slot, entry)
                }
                "click" => {
                    let (drops, frame) = rest.split_once(' ').expect("a frame");
                    let click = Click::read(&bytes(frame));
                    if hands.is_none() {
                        wire.click(&mut menu, click.click);
                        // The recorder let go of every pick here.
                        for slot in 0..kind.slot_count() {
                            menu.toggle_entry(slot, NO_SELECTION);
                        }
                        bundle::toggle(&mut menu.carried, NO_SELECTION);
                    }
                    clicks += 1;
                    Told::Click(click, number(drops) as u32)
                }
                _ => {
                    let ours = in_order(std::mem::take(&mut wire.told));
                    let vanillas = in_order(std::mem::take(&mut vanillas));
                    if ours != vanillas {
                        let before = &events[..index];
                        return Err(format!(
                            "menu {head}\n{before:?}\nours     {ours:?}\nvanilla's {vanillas:?}"
                        ));
                    }
                    match (*word, &mut hands) {
                        ("", _) => {}
                        ("type", _) => {
                            menu.rename(&quoted(rest));
                            wire.tell_renames(&mut menu);
                        }
                        ("button", _) => {
                            menu.pick(number(rest) as usize, usize::MAX);
                        }
                        ("hover", _) => {
                            let [slot, entry] = numbers(rest);
                            menu.toggle_entry(slot as usize, entry);
                        }
                        (_, Some(hands)) => hands.act(&mut menu, word, rest, &mut wire),
                        _ => panic!("{word}"),
                    }
                    continue;
                }
            };
            vanillas.push(told);
        }
        Ok(clicks)
    }
}

/// Something the client told the server.
#[derive(Debug, PartialEq)]
enum Told {
    Rename(String),
    /// The slot of a bundle, and which entry of it is selected.
    Bundle(i32, i32),
    /// With how many stacks it dropped.
    Click(Click, u32),
}

/// With the slots of each drag in order: vanilla's screen keeps them in a
/// `HashSet`, so they come in any.
fn in_order(mut told: Vec<Told>) -> Vec<Told> {
    let dragged = |told: &Told| match told {
        Told::Click(Click { click, .. }, _) if click.input == ClickType::QuickCraft => {
            (click.button & 3 == 1).then_some(click.slot)
        }
        _ => None,
    };
    for drag in told.chunk_by_mut(|a, b| dragged(a).is_some() && dragged(b).is_some()) {
        drag.sort_by_key(dragged);
    }
    told
}

/// Keeps what the client tells the server.
struct Wire<'a> {
    server: &'a Server,
    items: WireItems,
    /// The menu's number.
    menu: i32,
    told: Vec<Told>,
}

impl Wire<'_> {
    fn tell_renames(&mut self, menu: &mut Menu<'_>) {
        let renames = menu.outcome.renames.drain(..);
        self.told.extend(renames.map(Told::Rename));
    }
}

impl Actions for Wire<'_> {
    fn click(&mut self, menu: &mut Menu<'_>, click: MenuClick) {
        let changed = menu.click(click);
        self.tell_renames(menu);
        let click = ContainerClick {
            container_id: self.menu,
            state_id: 7,
            slot: click.slot,
            button: click.button,
            input: click.input,
            changed: &changed,
            carried: &menu.carried,
        };
        let registries = &self.server.session.registries;
        let frame = self.items.container_click_frame(&click, registries);
        let outcome = std::mem::take(&mut menu.outcome);
        self.told
            .push(Told::Click(Click::read(&frame), outcome.drops.len() as u32));
    }

    fn press(&mut self, _: &mut Menu<'_>, widget: Widget) -> bool {
        panic!("{widget:?} on a bare screen")
    }

    fn selected(&mut self, slot: u16, entry: i32) {
        self.told.push(Told::Bundle(i32::from(slot), entry));
    }
}

/// The mouse and the keys, over a screen of nothing but slots.
struct Hands {
    protocol: i32,
    mouse: ContainerMouse,
    layout: SlotLayout,
    bindings: KeyBindings,
    start: Instant,
}

impl Hands {
    fn new(protocol: i32) -> Self {
        Self {
            protocol,
            mouse: ContainerMouse::default(),
            layout: SlotLayout::default(),
            bindings: KeyBindings::default(),
            start: Instant::now(),
        }
    }

    fn set(&mut self, word: &str, rest: &str) {
        match word {
            "screen" => {
                let [width, height] = numbers(rest);
                self.layout.panel = [0.0, 0.0, width as f32, height as f32];
            }
            "place" => {
                let [slot, x, y] = numbers(rest);
                self.layout.add_slot(slot as u16, x as f32, y as f32, 1.0);
            }
            _ => bind(&mut self.bindings, rest),
        }
    }

    fn act(&mut self, menu: &mut Menu<'_>, word: &str, rest: &str, wire: &mut Wire<'_>) {
        let screen = Screen {
            layout: &self.layout,
            bindings: &self.bindings,
            protocol: self.protocol,
        };
        let at = |x: i32, y: i32| (x as f32, y as f32);
        match word {
            "press" => {
                let (button, rest) = rest.split_once(' ').expect("a place");
                let [x, y, shift, time] = numbers(rest);
                let on = (mouse_button(button), at(x, y));
                let time = self.start + Duration::from_millis(time as u64);
                self.mouse.press(menu, screen, on, shift == 1, time, wire);
            }
            "release" => {
                let (button, rest) = rest.split_once(' ').expect("a place");
                let [x, y, shift] = numbers(rest);
                let on = (mouse_button(button), at(x, y));
                self.mouse.release(menu, screen, on, shift == 1, wire);
            }
            "drag" => {
                let [x, y] = numbers(rest);
                self.mouse.moved(menu, &self.layout, at(x, y));
                let hovered = self.layout.slot_at(at(x, y));
                if let Some(slot) = self.mouse.drawn(None, hovered) {
                    stop_hovering(menu, slot, wire);
                }
            }
            "scroll" => {
                let (x, y) = rest.split_once(' ').expect("two numbers");
                let turned = |by: &str| by.parse::<f32>().expect("a number");
                self.mouse.scrolled(menu, (turned(x), turned(y)), wire);
            }
            "key" => {
                let (name, ctrl) = rest.split_once(' ').expect("a control key");
                let input = key(action(name));
                self.mouse
                    .key(menu, &self.bindings, input, ctrl == "1", wire);
            }
            _ => panic!("{word}"),
        }
    }
}

/// Puts an action on a mouse button, or on its key.
fn bind(bindings: &mut KeyBindings, line: &str) {
    let (name, button) = line.split_once(' ').expect("a button");
    let action = action(name);
    let input = match button {
        "key" => key(action),
        _ => InputKey::Mouse(mouse_button(button)),
    };
    bindings.set(action, vec![input]);
}

fn action(name: &str) -> Action {
    match name {
        "pick" => Action::PickBlock,
        "drop" => Action::DropItem,
        "offhand" => Action::SwapOffhand,
        _ => {
            let number = name.strip_prefix("hotbar").expect("a known action");
            HOTBAR_SLOTS[self::number(number) as usize - 1]
        }
    }
}

/// The key of an action that isn't bound to a mouse button.
fn key(action: Action) -> InputKey {
    // It is on a mouse button from the start.
    let picks = || KeyCode::KeyP;
    InputKey::Keyboard(action.default_key().unwrap_or_else(picks))
}

fn mouse_button(name: &str) -> MouseButton {
    match name {
        "left" => MouseButton::Left,
        "right" => MouseButton::Right,
        "middle" => MouseButton::Middle,
        "back" => MouseButton::Back,
        "forward" => MouseButton::Forward,
        _ => panic!("{name}"),
    }
}

fn number(text: &str) -> i32 {
    text.parse().expect("a number")
}

fn numbers<const N: usize>(text: &str) -> [i32; N] {
    let numbers: Vec<i32> = text.split(' ').map(number).collect();
    numbers.try_into().expect("as many numbers")
}

fn quoted(text: &str) -> String {
    text[1..text.len() - 1].to_owned()
}

fn kind(name: &str, columns: u8) -> ContainerKind {
    let mount = |mount| ContainerKind::Mount { columns, mount };
    match name {
        "inventory" => ContainerKind::Player,
        "crafting" => ContainerKind::CraftingTable,
        "horse" => mount(EntityKind::Horse),
        "donkey" | "donkey_chest" => mount(EntityKind::Donkey),
        "llama_chest" => mount(EntityKind::Llama),
        "nautilus" => mount(EntityKind::Nautilus),
        "generic_3x3" => ContainerKind::Dispenser,
        "crafter_3x3" => ContainerKind::Crafter,
        "anvil" => ContainerKind::Anvil,
        "beacon" => ContainerKind::Beacon,
        "blast_furnace" => ContainerKind::Furnace(FurnaceVariant::BlastFurnace),
        "smoker" => ContainerKind::Furnace(FurnaceVariant::Smoker),
        "furnace" => ContainerKind::Furnace(FurnaceVariant::Furnace),
        "brewing_stand" => ContainerKind::BrewingStand,
        "enchantment" => ContainerKind::Enchantment,
        "grindstone" => ContainerKind::Grindstone,
        "hopper" => ContainerKind::Hopper,
        "loom" => ContainerKind::Loom,
        "merchant" => ContainerKind::Merchant,
        "shulker_box" => ContainerKind::ShulkerBox,
        "smithing" => ContainerKind::Smithing,
        "cartography_table" => ContainerKind::Cartography,
        "stonecutter" => ContainerKind::Stonecutter,
        _ => {
            let rows = name.strip_prefix("generic_9x").expect("a known menu");
            ContainerKind::Chest {
                rows: rows.parse().expect("a number of rows"),
            }
        }
    }
}

fn bytes(hex: &str) -> Vec<u8> {
    let digit = |at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex");
    (0..hex.len()).step_by(2).map(digit).collect()
}

fn container_packet(items: WireItems, name: &str, frame: &str) -> ContainerPacket {
    let frame = bytes(frame);
    let mut r = Reader::new(&frame);
    r.varint().expect("an id");
    let packet = read(items.codec(), name, &mut r).expect("a container's packet");
    let packet = packet.expect("the packet reads");
    r.ensure_eof().expect("the whole packet");
    packet
}

fn stack(items: WireItems, frame: &str) -> ItemStack {
    let ContainerPacket::Slot { item, .. } = container_packet(items, "container_set_slot", frame)
    else {
        panic!("not a slot");
    };
    item.map_or(ItemStack::Empty, |item| items.stack(item))
}

/// A `container_click`. The components of its stacks are put in order:
/// vanilla's come in that of an `IdentityHashMap`, another each time it runs.
#[derive(Debug, PartialEq)]
struct Click {
    container_id: i32,
    state_id: u32,
    click: MenuClick,
    changed: Vec<(i16, Option<HashedStack>)>,
    carried: Option<HashedStack>,
}

#[derive(Debug, PartialEq)]
struct HashedStack {
    item: u32,
    count: u32,
    added: Vec<(u32, i32)>,
    removed: Vec<u32>,
}

impl HashedStack {
    fn read(r: &mut Reader<'_>) -> Option<Self> {
        let is_present = r.u8().unwrap() != 0;
        is_present.then(|| {
            let (item, count) = (r.varint().unwrap(), r.varint().unwrap());
            let added = 0..r.varint().unwrap();
            let mut added: Vec<_> = added
                .map(|_| (r.varint().unwrap(), r.i32().unwrap()))
                .collect();
            added.sort_unstable();
            let removed = 0..r.varint().unwrap();
            let mut removed: Vec<_> = removed.map(|_| r.varint().unwrap()).collect();
            removed.sort_unstable();
            Self {
                item,
                count,
                added,
                removed,
            }
        })
    }
}

impl Click {
    fn read(frame: &[u8]) -> Self {
        const INPUTS: [ClickType; 7] = [
            ClickType::Pickup,
            ClickType::QuickMove,
            ClickType::Swap,
            ClickType::Clone,
            ClickType::Throw,
            ClickType::QuickCraft,
            ClickType::PickupAll,
        ];
        let mut r = Reader::new(frame);
        r.varint().unwrap();
        let (container_id, state_id) = (r.var_i32().unwrap(), r.varint().unwrap());
        let (slot, button) = (r.i16().unwrap(), r.u8().unwrap());
        let input = INPUTS[r.varint().unwrap() as usize];
        let changed = 0..r.varint().unwrap();
        let read = Self {
            container_id,
            state_id,
            click: MenuClick {
                slot,
                button,
                input,
            },
            changed: changed
                .map(|_| (r.i16().unwrap(), HashedStack::read(&mut r)))
                .collect(),
            carried: HashedStack::read(&mut r),
        };
        r.ensure_eof().unwrap();
        read
    }
}
