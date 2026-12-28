//! Plays a scenario tick by tick and records every packet it makes the
//! client send, in the form the vanilla recorder writes
//! (`tests/ingame/parity/README.md`), so the two can be compared.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};

use winit::keyboard::KeyCode;

use crate::app::core::AppCore;
use crate::app::input::Action;
use crate::app::phases::Gfx;
use crate::app::phases::in_game::GameState;
use crate::entity::components::LookDirection;
use crate::net::connection::ConnectionHandle;
use crate::ui::chat::ChatMethod;

/// Every game frame written since the recording began, in the session's own
/// protocol.
static FRAMES: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
/// 0 off, 1 on, 2 when its last frame has been written.
static RECORDING: AtomicU8 = AtomicU8::new(0);

/// Starts or stops recording, from the task that writes the frames.
pub fn mark(on: bool) {
    if on {
        FRAMES.lock().unwrap().clear();
    }
    RECORDING.store(if on { 1 } else { 2 }, Ordering::Release);
}

pub fn record(frame: &[u8]) {
    if RECORDING.load(Ordering::Acquire) == 1 {
        FRAMES.lock().unwrap().push(frame.to_vec());
    }
}

thread_local! {
    /// The scenario being played, run from inside the frame's tick loop.
    static CURRENT: std::cell::RefCell<Option<Trace>> = const { std::cell::RefCell::new(None) };
    /// The keys and buttons held down, as `key right` and `mouse right`.
    static HELD: std::cell::RefCell<std::collections::BTreeSet<String>> =
        const { std::cell::RefCell::new(std::collections::BTreeSet::new()) };
    /// Whether something was done that a screen hears of in the next frame.
    static WANTS_FRAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the client has to draw a frame before it ticks again: what is
/// typed goes to a screen there, and vanilla hands it over at once.
pub fn wants_frame() -> bool {
    WANTS_FRAME.take()
}

/// Plays `trace` from the next client tick on.
pub fn play(trace: Trace) {
    CURRENT.set(Some(trace));
}

/// The playing scenario's result once it's over.
pub fn finished() -> Option<Result<(), String>> {
    CURRENT.with_borrow_mut(|current| {
        let result = current.as_mut()?.result.take()?;
        *current = None;
        Some(result)
    })
}

/// The next thing the server said. While a scenario plays it is held back a
/// tick: vanilla's test client runs in step with its server and hears each
/// answer two ticks on, a free-running one after the next.
pub fn next_event(
    rx: &crossbeam_channel::Receiver<crate::net::NetworkEvent>,
) -> Option<crate::net::NetworkEvent> {
    if super::replay::on() {
        return super::replay::next_event(rx);
    }
    CURRENT.with_borrow_mut(|current| {
        let Some(trace) = current else {
            return rx.try_recv().ok();
        };
        while let Ok(event) = rx.try_recv() {
            trace.held.push_back((trace.ticks, event));
        }
        match trace.held.front() {
            Some((at, _)) if *at < trace.ticks || trace.stopped.is_some() => {
                trace.held.pop_front().map(|(_, event)| event)
            }
            _ => None,
        }
    })
}

/// Whether the client may tick now, or has to hear more from the server
/// first.
pub fn before_tick(
    core: &mut AppCore,
    gfx: &mut Gfx,
    connection: &ConnectionHandle,
    game: &mut GameState,
) -> bool {
    if super::replay::on() {
        return super::replay::before_tick(core, gfx, connection, game);
    }
    CURRENT.with_borrow_mut(|current| {
        if let Some(trace) = current
            && trace.result.is_none()
            && let Err(e) = trace.before_tick(core, gfx, connection, game)
        {
            trace.result = Some(Err(e));
        }
    });
    true
}

pub fn after_tick(connection: &ConnectionHandle, game: &GameState) {
    super::replay::after_tick(game);
    CURRENT.with_borrow_mut(|current| {
        if let Some(trace) = current {
            trace.after_tick(connection, game);
        }
    });
}

/// Whether a scenario is being played.
pub fn plays() -> bool {
    super::replay::on() || CURRENT.with_borrow(Option::is_some)
}

/// Records what the client sends and does from its next tick on, until
/// [`end`], for a file `out`.
pub(super) fn begin(connection: &ConnectionHandle, out: PathBuf) {
    RECORDING.store(0, Ordering::Release);
    connection.packet_tx.trace(true);
    CURRENT.set(Some(Trace {
        tick: Some(0),
        ..Trace::new(out)
    }));
}

/// Ends what [`begin`] began.
pub(super) fn end(
    core: &mut AppCore,
    connection: &ConnectionHandle,
    game: &mut GameState,
) -> Result<(), String> {
    release_all(core, game);
    connection.packet_tx.trace(false);
    let asked = std::time::Instant::now();
    while RECORDING.load(Ordering::Acquire) != 2 {
        if asked.elapsed().as_secs() > 10 {
            return Err("the last frames were never written".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let trace = CURRENT.take().ok_or("no scenario to end")?;
    trace.write()
}

enum Line {
    Command(String),
    Wait(u32),
    Begin,
    /// At a tick after `Begin`, or straight away before it.
    Act(Option<u32>, Vec<String>),
    End(u32),
}

/// How long a held command waits for all the server answers to it.
const HOLD: std::time::Duration = std::time::Duration::from_millis(130);

/// The time the last tick stood still for a held command, which no ticks
/// make up for.
pub fn take_stall() -> f32 {
    CURRENT.with_borrow_mut(|current| {
        current
            .as_mut()
            .map_or(0.0, |trace| std::mem::take(&mut trace.stall))
    })
}

pub struct Trace {
    lines: std::collections::VecDeque<Line>,
    out: PathBuf,
    wait: u32,
    tick: Option<u32>,
    states: Vec<String>,
    /// Client ticks since it was started, and what came from the server in
    /// which of them.
    ticks: u64,
    held: std::collections::VecDeque<(u64, crate::net::NetworkEvent)>,
    /// Whether a command stops the client until the server has answered it,
    /// as good as running in step with it, and for how long one just did.
    hold: bool,
    stall: f32,
    /// Whether every key does too, and the client then catches up with the
    /// server, for scenarios where the server's own clock matters (a horse
    /// that rears, a camel that sits down).
    step: bool,
    /// The tick about to run is one the server is to answer.
    asks: bool,
    /// What the player rode last, whose place is recorded too.
    vehicle: Option<i32>,
    /// Ticks since the recording stopped, for its last frames to be written.
    stopped: Option<u32>,
    result: Option<Result<(), String>>,
}

impl Trace {
    fn new(out: PathBuf) -> Self {
        Self {
            lines: Default::default(),
            out,
            wait: 0,
            tick: None,
            states: Vec::new(),
            ticks: 0,
            held: Default::default(),
            hold: false,
            stall: 0.0,
            step: false,
            asks: false,
            vehicle: None,
            stopped: None,
            result: None,
        }
    }

    pub fn load(path: &Path, out: PathBuf) -> Result<Self, String> {
        let source =
            std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut begun = false;
        let mut lines = std::collections::VecDeque::new();
        for line in source.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let number = |s: &str| s.parse::<u32>().map_err(|e| format!("{line}: {e}"));
            lines.push_back(if let Some(command) = line.strip_prefix("> ") {
                Line::Command(command.to_owned())
            } else if let Some(ticks) = line.strip_prefix("~ ") {
                Line::Wait(number(ticks)?)
            } else if line == "--" {
                begun = true;
                Line::Begin
            } else {
                let mut words: Vec<String> = line.split(' ').map(str::to_owned).collect();
                if !begun {
                    Line::Act(None, words)
                } else {
                    let at = number(&words.remove(0))?;
                    if words == ["end"] {
                        Line::End(at)
                    } else {
                        Line::Act(Some(at), words)
                    }
                }
            });
        }
        // Vanilla's recorder runs a command on the server's own thread, in
        // step with the client; one sent from here takes a tick or so to
        // get there, which this makes up for.
        let lead = std::env::var("POMME_PARITY_LEAD").unwrap_or_default();
        let hold = lead == "hold";
        if let Ok(lead) = lead.parse::<u32>() {
            for line in &mut lines {
                if let Line::Act(Some(at), words) = line
                    && words[0] == "cmd"
                {
                    *at = at.saturating_sub(lead);
                }
            }
            let begin = lines.iter().position(|line| matches!(line, Line::Begin));
            lines.make_contiguous()[begin.map_or(0, |at| at + 1)..].sort_by_key(
                |line| match line {
                    Line::Act(Some(at), _) | Line::End(at) => *at,
                    _ => 0,
                },
            );
        }
        Ok(Self {
            lines,
            hold,
            step: lead == "step",
            ..Self::new(out)
        })
    }

    /// Waits for what the server has to say to what it was just sent.
    fn hear_answers(&mut self, connection: &ConnectionHandle) {
        if self.hold || self.step {
            std::thread::sleep(HOLD);
            if self.hold {
                self.stall += HOLD.as_secs_f32();
            }
            while let Ok(event) = connection.event_rx.try_recv() {
                self.held.push_back((self.ticks, event));
            }
        }
    }

    /// Runs before each client tick, as vanilla polls its events before one.
    fn before_tick(
        &mut self,
        core: &mut AppCore,
        gfx: &mut Gfx,
        connection: &ConnectionHandle,
        game: &mut GameState,
    ) -> Result<(), String> {
        if let Some(ticks) = &mut self.stopped {
            *ticks += 1;
            if *ticks == 5 {
                self.write()?;
                self.result = Some(Ok(()));
            }
            return Ok(());
        }
        if self.wait > 0 {
            self.wait -= 1;
            return Ok(());
        }
        loop {
            match self.lines.front() {
                Some(Line::Act(Some(at), _) | Line::End(at)) if self.tick < Some(*at) => break,
                None => return Err("a scenario needs an end".into()),
                _ => {}
            }
            match self.lines.pop_front().expect("checked above") {
                Line::Command(command) => {
                    core.send_chat_message(connection, game, format!("/{command}"));
                    if self.step && !matches!(self.lines.front(), Some(Line::Command(_))) {
                        self.hear_answers(connection);
                    }
                }
                Line::Wait(ticks) => {
                    self.wait = ticks;
                    return Ok(());
                }
                Line::Begin => {
                    connection.packet_tx.trace(true);
                    self.tick = Some(0);
                }
                Line::Act(_, words) if words[0] == "cmd" => {
                    let command = words[1..].join(" ");
                    // From where the server's own commands run, as vanilla's
                    // recorder has it.
                    let from = if command.contains('~') {
                        "execute positioned 0.0 -60 0.0 rotated 0 0 run "
                    } else {
                        ""
                    };
                    core.send_chat_message(connection, game, format!("/{from}{command}"));
                    self.hear_answers(connection);
                }
                Line::Act(_, words) => {
                    act(core, gfx, connection, game, &words)?;
                    self.asks |= matches!(
                        words[0].as_str(),
                        "key" | "mouse" | "type" | "press" | "resize"
                    );
                }
                Line::End(_) => {
                    connection.packet_tx.trace(false);
                    release_all(core, game);
                    self.stopped = Some(0);
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Runs after each client tick has marked its end.
    fn after_tick(&mut self, connection: &ConnectionHandle, game: &GameState) {
        self.ticks += 1;
        if std::mem::take(&mut self.asks) && self.step {
            self.hear_answers(connection);
        }
        if let Some(tick) = &mut self.tick
            && self.stopped.is_none()
        {
            *tick += 1;
            self.vehicle = game.riding_vehicle_id.or(self.vehicle);
            let vehicle = self.vehicle.map(|id| game.vehicle_state(id));
            self.states
                .push(player_state(game) + &vehicle.unwrap_or_default());
        }
    }

    fn write(&self) -> Result<(), String> {
        use pomme_protocol::{Direction, PacketTable, Phase};
        let table = PacketTable::for_protocol(crate::version::session_protocol())
            .ok_or("no packet table for this protocol")?;
        let mut states = self.states.iter();
        let mut out = String::new();
        for frame in FRAMES.lock().unwrap().iter() {
            let id = frame.first().copied().unwrap_or_default();
            let name = table
                .name_of(Phase::Game, Direction::Serverbound, u32::from(id))
                .unwrap_or("unknown");
            out += &format!("P {name} ");
            for byte in &frame[1..] {
                out += &format!("{byte:02x}");
            }
            out.push('\n');
            if name == "client_tick_end" {
                out += states.next().map_or("S none", String::as_str);
                out.push('\n');
            }
        }
        if let Some(dir) = self.out.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&self.out, out).map_err(|e| format!("{}: {e}", self.out.display()))
    }
}

/// The player as a tick left it, as vanilla's recorder writes it.
pub(super) fn player_state(game: &GameState) -> String {
    let p = &game.player;
    let v = *p.velocity;
    // A boat has turned its rider by now, though the view is still about to.
    let y_rot = p.look_dir.y_rot_deg();
    let y_rot = (game.rider_turn.as_ref()).map_or(y_rot, |turn| turn.end);
    format!(
        "S {:?} {:?} {:?} v {:?} {:?} {:?} look {:?} {:?} ground {} sprint {} crouch {} swim {} glide {} fly {}",
        p.position.x,
        p.position.y,
        p.position.z,
        v.x,
        v.y,
        v.z,
        y_rot,
        p.look_dir.x_rot_deg(),
        p.on_ground,
        p.sprinting,
        p.movement_crouching,
        p.swimming,
        p.fall_flying,
        p.flying,
    )
}

const KEYS: [(&str, Action); 9] = [
    ("forward", Action::Forward),
    ("back", Action::Backward),
    ("left", Action::StrafeLeft),
    ("right", Action::StrafeRight),
    ("jump", Action::Jump),
    ("sneak", Action::Sneak),
    ("sprint", Action::Sprint),
    ("drop", Action::DropItem),
    ("swap", Action::SwapOffhand),
];

/// Those a screen gets.
const SCREEN_KEYS: [(&str, KeyCode); 7] = [
    ("enter", KeyCode::Enter),
    ("tab", KeyCode::Tab),
    ("backspace", KeyCode::Backspace),
    ("up", KeyCode::ArrowUp),
    ("down", KeyCode::ArrowDown),
    ("left", KeyCode::ArrowLeft),
    ("right", KeyCode::ArrowRight),
];

fn key(core: &mut AppCore, name: &str, down: bool) -> Result<(), String> {
    let action = match name.strip_prefix("slot") {
        Some(slot) => Action::from_id(&format!("key.hotbar.{slot}")),
        None => KEYS.iter().find(|(id, _)| *id == name).map(|(_, a)| *a),
    }
    .ok_or_else(|| format!("no key {name}"))?;
    let code = action.default_key().ok_or("unbound key")?;
    core.input.harness_key(code, down);
    Ok(())
}

/// Whether a key or button changes: vanilla's test input holds each once,
/// however often a script says so.
fn changes(kind: &str, name: &str, down: bool) -> bool {
    let what = format!("{kind} {name}");
    HELD.with_borrow_mut(|held| {
        if down {
            held.insert(what)
        } else {
            held.remove(&what)
        }
    })
}

/// Lets go of every key and closes the screen, as vanilla's recorder does
/// after a scenario.
fn release_all(core: &mut AppCore, game: &mut GameState) {
    HELD.with_borrow_mut(|held| held.clear());
    if game.chat.is_open() {
        game.chat
            .close(crate::ui::chat::ChatExitReason::Interrupted);
    }
    if game.menu_is_up() {
        game.leave_menu();
    }
    game.paused = false;
    for (name, _) in KEYS {
        let _ = key(core, name, false);
    }
    for button in [
        winit::event::MouseButton::Left,
        winit::event::MouseButton::Right,
        winit::event::MouseButton::Middle,
    ] {
        core.input
            .on_mouse_button(button, winit::event::ElementState::Released);
    }
}

pub(super) fn act(
    core: &mut AppCore,
    gfx: &mut Gfx,
    connection: &ConnectionHandle,
    game: &mut GameState,
    words: &[String],
) -> Result<(), String> {
    use winit::event::{ElementState, MouseButton};
    let words: Vec<_> = words.iter().map(String::as_str).collect();
    if let [kind @ ("key" | "mouse"), name, state] = words[..]
        && !changes(kind, name, state == "down")
    {
        return Ok(());
    }
    WANTS_FRAME.set(match words[..] {
        ["type" | "press" | "resize", ..] | ["key", "chat" | "command" | "inventory", _] => true,
        ["key" | "mouse", ..] => game.menu_is_up(),
        _ => false,
    });
    match words[..] {
        // The key opens and closes the screen between frames, not in a tick.
        ["key", "inventory", state] => {
            if state == "down" {
                if game.paused || game.between_levels() {
                } else if game.menu_is_up() {
                    game.leave_menu();
                } else if game.rides_inventory_holder() {
                    game.ask_for_ride_inventory(&connection.packet_tx);
                } else {
                    game.open_inventory();
                    game.key_opened_screen = true;
                }
            }
            Ok(())
        }
        ["key", name @ ("chat" | "command"), state] => {
            if state == "down"
                && !game.between_levels()
                && !game.chat.is_open()
                && !game.menu_is_up()
                && !game.paused
            {
                game.key_opened_screen = true;
                game.open_chat(match name {
                    "chat" => ChatMethod::Message,
                    _ => ChatMethod::Command,
                });
                core.input.text_capture = true;
            }
            Ok(())
        }
        ["key", name, state] => key(core, name, state == "down"),
        // A `_` is a space.
        ["type", text] => {
            let text = text.replace('_', " ");
            core.input.harness_type(None, Some(&text));
            Ok(())
        }
        ["press", "escape"] => {
            if game.chat.is_open() {
                if !game.escape_chat() {
                    return Ok(());
                }
            } else if game.menu_is_up() {
                game.leave_menu();
            } else {
                // With no screen up it is the pause menu's.
                game.paused = !game.paused;
                game.pause_screen = crate::ui::pause::PauseScreen::Main;
            }
            core.apply_cursor_grab(&gfx.window, Some(game));
            Ok(())
        }
        ["press", name] => {
            let code = SCREEN_KEYS.iter().find(|(id, _)| *id == name);
            let (_, code) = code.ok_or_else(|| format!("no key {name}"))?;
            core.input.harness_type(Some(*code), None);
            Ok(())
        }
        ["resize", width, height] => {
            let parse = |s: &str| s.parse::<u32>().map_err(|e| e.to_string());
            let size = winit::dpi::PhysicalSize::new(parse(width)?, parse(height)?);
            let _ = gfx.window.request_inner_size(size);
            gfx.renderer.resize(size);
            Ok(())
        }
        ["mouse", button, state] => {
            core.input.on_mouse_button(
                match button {
                    "left" => MouseButton::Left,
                    "middle" => MouseButton::Middle,
                    _ => MouseButton::Right,
                },
                if state == "down" {
                    ElementState::Pressed
                } else {
                    ElementState::Released
                },
            );
            Ok(())
        }
        ["look", y, x] => {
            let parse = |s: &str| s.parse::<f32>().map_err(|e| e.to_string());
            let look = LookDirection::new(parse(y)?, parse(x)?);
            // It says where to look outright, a boat's turn included.
            game.rider_turn = None;
            game.player.look_dir = look;
            gfx.renderer.reset_camera(game.player.eye_pos(), look);
            Ok(())
        }
        // Moves the mouse that many degrees between frames.
        ["turn", y, x] => {
            // With `Entity.turn`'s rounding.
            let parse = |s: &str| {
                s.parse::<f64>()
                    .map(|degrees| (degrees / f64::from(0.15_f32)) as f32 * 0.15)
                    .map_err(|e| e.to_string())
            };
            crate::app::core::finish_rider_turn(game, &mut gfx.renderer);
            let look = gfx.renderer.camera_look_dir();
            let facing = game.turn_rider(look.y_rot_deg() + parse(y)?);
            let look = LookDirection::new(facing, look.x_rot_deg() + parse(x)?);
            game.player.look_dir = look;
            gfx.renderer.reset_camera(game.player.eye_pos(), look);
            Ok(())
        }
        _ => Err(format!("unknown action {}", words.join(" "))),
    }
}
