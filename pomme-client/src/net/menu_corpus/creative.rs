//! A case with the creative inventory on screen, over the player's own menu.
//!
//! `stack FRAME` is something the catalog has, `catalog TAB N…` what a tab
//! lists of those and `thrown N` how many stacks the player threw lately.
//! `open TAB WIDTH HEIGHT` puts the screen up, in a window that big, which
//! `resize WIDTH HEIGHT` changes. The mouse and the keys are a screen's, but
//! for `key NAME CTRL TEXT` with the key itself and what it typed, and
//! `frame` for one that is drawn without the cursor having moved. `set N
//! FRAME` is a slot the server sets, `close` the end of the screen until the
//! next `open` and `hand FRAME` what is in hand at the end.
//!
//! The client tells of the slots with `creative SLOT FRAME`, -1 being the
//! world, and `swing` is a stack thrown out.

use std::time::{Duration, Instant};

use azalea_inventory::ItemStack;
use winit::keyboard::KeyCode;

use super::super::item_codec::WireItems;
use super::{Server, bind, mouse_button, number, numbers, stack};
use crate::app::input::{InputKey, KeyBindings};
use crate::player::DropThrottle;
use crate::player::creative_click::Told;
use crate::player::inventory::Inventory;
use crate::player::menu_click::{ContainerKind, MenuState, Rules};
use crate::ui::container_mouse::{ContainerMouse, MenuEvent};
use crate::ui::creative_inventory::{
    CreativeInput, CreativePlayer, CreativeState, CreativeTab, draw, panel,
};
use crate::ui::text_edit::{KeyMods, TextInputEvent};

/// Plays one case up to the first frame that tells something else, which is
/// the error; how much was told.
pub(super) fn play<'a>(
    server: &Server,
    selected: usize,
    lines: impl Iterator<Item = &'a str>,
) -> Result<u32, String> {
    let items = WireItems::for_protocol(server.protocol);
    let lines: Vec<(&str, &str)> = lines
        .map(|line| line.split_once(' ').unwrap_or((line, "")))
        .collect();
    let mut case = Case::new(server, selected, &lines, items);

    let (mut told, mut vanillas) = (0, Vec::new());
    let mut is_over = false;
    // What vanilla did stands after what it did it for.
    let ends = [("", "")];
    for (index, (word, rest)) in lines.iter().chain(&ends).enumerate() {
        let vanilla = match *word {
            "swing" => Told::Swing,
            "bundle" => {
                let [slot, entry] = numbers(rest);
                Told::Bundle(slot as u16, entry)
            }
            "creative" => {
                let (slot, frame) = rest.split_once(' ').expect("a slot");
                match number(slot) {
                    -1 => Told::Drop(stack(items, frame)),
                    slot => Told::Slot(slot as u16, stack(items, frame)),
                }
            }
            _ => {
                if std::mem::take(&mut is_over) {
                    let ours = std::mem::take(&mut case.told);
                    let vanillas = std::mem::take(&mut vanillas);
                    if ours != vanillas {
                        let before = &lines[..index];
                        return Err(format!(
                            "{before:?}\nours     {ours:?}\nvanilla's {vanillas:?}"
                        ));
                    }
                }
                is_over = case.act(word, rest, items);
                continue;
            }
        };
        told += 1;
        vanillas.push(vanilla);
    }
    Ok(told)
}

/// The player at the screen.
struct Case<'a> {
    server: &'a Server,
    selected: usize,
    state: CreativeState,
    mouse: ContainerMouse,
    inventory: Inventory,
    menu: MenuState,
    throttle: DropThrottle,
    bindings: KeyBindings,
    start: Instant,
    is_open: bool,
    window: (f32, f32),
    cursor: (f32, f32),
    /// What came in since a frame was drawn.
    events: Vec<MenuEvent>,
    typed: Vec<TextInputEvent>,
    told: Vec<Told>,
}

impl<'a> Case<'a> {
    fn new(server: &'a Server, selected: usize, lines: &[(&str, &str)], items: WireItems) -> Self {
        let of = |wanted: &'static str| {
            let lines = lines.iter().filter(move |(word, _)| *word == wanted);
            lines.map(|(_, rest)| *rest)
        };
        let stacks: Vec<ItemStack> = of("stack").map(|frame| stack(items, frame)).collect();
        let catalog: Vec<(CreativeTab, Vec<ItemStack>)> = of("catalog")
            .map(|line| {
                let (tab, listed) = line.split_once(' ').expect("a tab's stacks");
                let listed = listed
                    .split(' ')
                    .map(|at| stacks[number(at) as usize].clone());
                (tab_named(tab), listed.collect())
            })
            .collect();
        let mut case = Self {
            server,
            selected,
            state: CreativeState::with_catalog(Box::new(move |tab, search| {
                let list = catalog.iter().find(|(of, _)| *of == tab);
                list.map_or_else(Vec::new, |(_, listed)| found(listed, search))
            })),
            mouse: ContainerMouse::default(),
            inventory: Inventory::new(),
            menu: MenuState::new(ContainerKind::Player),
            throttle: DropThrottle::default(),
            bindings: KeyBindings::default(),
            start: Instant::now(),
            is_open: false,
            window: (0.0, 0.0),
            cursor: (0.0, 0.0),
            events: Vec::new(),
            typed: Vec::new(),
            told: Vec::new(),
        };
        let first = of("open").next().expect("a screen");
        case.state.tab = tab_named(first.split(' ').next().expect("a tab"));
        case
    }

    /// Does what a line says. Whether that has all been told of now, as it is
    /// with the frame that is drawn after it.
    fn act(&mut self, word: &str, rest: &str, items: WireItems) -> bool {
        let at = |x: i32, y: i32| (x as f32, y as f32);
        match word {
            "slot" | "set" => {
                let (slot, frame) = rest.split_once(' ').expect("a slot");
                self.inventory
                    .set_slot(number(slot) as usize, stack(items, frame));
                if self.is_open {
                    self.told.extend(self.state.tell_slots(&self.inventory));
                }
                return true;
            }
            "carried" => self.state.cursor_item = stack(items, rest),
            "bind" => bind(&mut self.bindings, rest),
            "thrown" => (0..number(rest)).for_each(|_| self.throttle.increment()),
            "open" => {
                let (tab, size) = rest.split_once(' ').expect("a tab");
                let [width, height] = numbers(size);
                assert_eq!(self.state.tab.id(), tab);
                self.window = (width as f32, height as f32);
                self.is_open = true;
                self.state.reopen();
                self.mouse = ContainerMouse::default();
                self.told.extend(self.state.tell_slots(&self.inventory));
                return true;
            }
            "resize" => {
                let [width, height] = numbers(rest);
                self.window = (width as f32, height as f32);
            }
            "close" => {
                let hovered = self.mouse.hovered();
                let left =
                    hovered.and_then(|slot| self.state.leave_bundle(slot, &mut self.inventory));
                self.told.extend(left.map(|slot| Told::Bundle(slot, -1)));
                self.state.close();
                self.is_open = false;
                return true;
            }
            "press" => {
                let (button, rest) = rest.split_once(' ').expect("a place");
                let [x, y, shift, time] = numbers(rest);
                self.events.push(MenuEvent::Press {
                    button: mouse_button(button),
                    at: at(x, y),
                    shift: shift == 1,
                    time: self.start + Duration::from_millis(time as u64),
                });
            }
            "release" => {
                let (button, rest) = rest.split_once(' ').expect("a place");
                let [x, y, shift] = numbers(rest);
                self.events.push(MenuEvent::Release {
                    button: mouse_button(button),
                    at: at(x, y),
                    shift: shift == 1,
                });
            }
            "scroll" => {
                let (x, y) = rest.split_once(' ').expect("two numbers");
                let turned = |by: &str| by.parse::<f32>().expect("a number");
                self.events.push(MenuEvent::Scroll {
                    x: turned(x),
                    y: turned(y),
                });
            }
            "key" => {
                let words: Vec<&str> = rest.split(' ').collect();
                let [name, ctrl, text] = words[..] else {
                    panic!("{rest}")
                };
                let (code, ctrl) = (key_named(name), ctrl == "1");
                let input = InputKey::Keyboard(code);
                self.events.push(MenuEvent::Key { input, ctrl });
                let mods = KeyMods {
                    shift: false,
                    ctrl,
                    alt: false,
                    super_key: false,
                };
                self.typed.push(TextInputEvent::Key { code, mods });
                let text = text.chars().filter(|c| *c != '-');
                self.typed.extend(text.map(TextInputEvent::Char));
            }
            "drag" => {
                let [x, y] = numbers(rest);
                self.cursor = at(x, y);
                self.frame(true);
                return true;
            }
            "frame" => {
                self.frame(false);
                return true;
            }
            "hand" => assert_eq!(self.state.cursor_item, stack(items, rest), "in hand"),
            "stack" | "catalog" | "" => {}
            _ => panic!("{word}"),
        }
        false
    }

    /// Does what came in, and draws the screen.
    fn frame(&mut self, is_moved: bool) {
        let server = self.server;
        let mut player = CreativePlayer {
            rules: Rules {
                protocol: server.protocol,
                infinite: true,
                selected: self.selected,
                can_drop: true,
                tags: &server.tags,
                recipes: &server.recipes,
                enchantments: &server.enchantments,
                patterns: &|item| server.patterns_for(item),
            },
            menu: &mut self.menu,
            inventory: &mut self.inventory,
            throttle: &mut self.throttle,
        };
        let text_width = |text: &str, _: f32| 6.0 * text.len() as f32;
        let came = CreativeInput {
            events: &std::mem::take(&mut self.events),
            typed: &std::mem::take(&mut self.typed),
            moved_to: is_moved.then_some(self.cursor),
            bindings: &self.bindings,
            text_width: &text_width,
        };
        let panel = panel(self.window.0, self.window.1, 1.0);
        let played = self.state.play(&mut self.mouse, &mut player, panel, &came);
        let drawn = draw(
            &mut Vec::new(),
            &mut self.state,
            panel,
            self.cursor,
            played.preview,
            player.inventory,
            false,
            &text_width,
        );
        let left = self.state.drawn(&mut self.mouse, &mut player, drawn);
        self.told.extend(played.told);
        self.told.extend(left.told);
    }
}

fn tab_named(name: &str) -> CreativeTab {
    CreativeTab::named(name).expect("a known tab")
}

/// What the recorder's search finds.
fn found(listed: &[ItemStack], search: &str) -> Vec<ItemStack> {
    let sum: usize = search.chars().map(|c| c as usize).sum();
    let is_found = |at: usize| search.is_empty() || !(at + sum).is_multiple_of(3);
    let listed = listed.iter().enumerate();
    let found = listed.filter(|(at, _)| is_found(*at));
    found.map(|(_, stack)| stack.clone()).collect()
}

fn key_named(name: &str) -> KeyCode {
    const DIGITS: [KeyCode; 10] = [
        KeyCode::Digit0,
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
    ];
    match name {
        "numpad0" => KeyCode::Numpad0,
        "numpad5" => KeyCode::Numpad5,
        "a" => KeyCode::KeyA,
        "f" => KeyCode::KeyF,
        "o" => KeyCode::KeyO,
        "p" => KeyCode::KeyP,
        "q" => KeyCode::KeyQ,
        "t" => KeyCode::KeyT,
        "backspace" => KeyCode::Backspace,
        "delete" => KeyCode::Delete,
        "left" => KeyCode::ArrowLeft,
        _ => {
            let digit = name.strip_prefix("digit").expect("a known key");
            DIGITS[number(digit) as usize]
        }
    }
}
