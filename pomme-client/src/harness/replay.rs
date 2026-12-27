//! Plays back a session that vanilla's recorder wrote down
//! (`tests/ingame/parity/replay.py`). Every packet reaches the client in the
//! very tick vanilla had it, so whatever comes out differently is this
//! client's own doing and not the server's timing.

use std::cell::RefCell;
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use azalea_registry::builtin::EntityKind;
use glam::DVec3;

use super::trace;
use crate::app::core::AppCore;
use crate::app::phases::Gfx;
use crate::app::phases::in_game::GameState;
use crate::entity::model_entity;
use crate::net::NetworkEvent;
use crate::net::connection::ConnectionHandle;

/// The replay server's pings from this id on stand for the script's lines,
/// each sent among the packets where the recorder wrote it.
const FIRST_LINE: u32 = 0x5000_0000;

/// How long the next line may take.
const PATIENCE: Duration = Duration::from_secs(60);

thread_local! {
    static REPLAY: RefCell<Option<Replay>> = RefCell::new(Replay::from_env());
}

struct Replay {
    script: Vec<String>,
    /// Where each scenario's trace goes.
    out: PathBuf,
    /// The line everything before which has been handled.
    line: Option<String>,
    /// Whether the loading screen, which ticks in its own time, is over.
    in_game: bool,
    /// Whether the level has come in that the server sent the player to.
    level_ready: bool,
    /// When the client began to wait for the next line.
    waiting: Option<Instant>,
    /// Where everyone was at the end of every tick.
    world: std::io::BufWriter<std::fs::File>,
}

impl Replay {
    /// The one in the folder `$POMME_REPLAY`, if any.
    fn from_env() -> Option<Self> {
        let folder = PathBuf::from(std::env::var_os("POMME_REPLAY")?);
        let script = std::fs::read_to_string(folder.join("script.txt"))
            .unwrap_or_else(|e| fail(&format!("{}: {e}", folder.display())));
        let world = std::fs::File::create(folder.join("world.log"))
            .unwrap_or_else(|e| fail(&format!("{}: {e}", folder.display())));
        Some(Self {
            script: script.lines().map(str::to_owned).collect(),
            world: std::io::BufWriter::new(world),
            out: folder,
            line: None,
            in_game: false,
            level_ready: false,
            waiting: None,
        })
    }
}

fn fail(reason: &str) -> ! {
    println!("[replay] FAILED: {reason}");
    std::process::exit(1)
}

/// Whether a session is being played back.
pub fn on() -> bool {
    REPLAY.with_borrow(Option::is_some)
}

/// Whether the level the server sent the player to has yet to come in: that
/// takes its time, so the session says when vanilla had it.
pub fn waits_for_level() -> bool {
    REPLAY.with_borrow_mut(|replay| {
        replay
            .as_mut()
            .is_some_and(|replay| replay.in_game && !std::mem::take(&mut replay.level_ready))
    })
}

/// The next thing the server said before the script's next line.
pub fn next_event(rx: &crossbeam_channel::Receiver<NetworkEvent>) -> Option<NetworkEvent> {
    REPLAY.with_borrow_mut(|replay| {
        let replay = replay.as_mut()?;
        while replay.line.is_none() {
            match rx.try_recv().ok()? {
                NetworkEvent::Ping { id } if id >= FIRST_LINE => {
                    let line = &replay.script[(id - FIRST_LINE) as usize];
                    if replay.in_game || line != "T" {
                        replay.line = Some(line.clone());
                    }
                }
                event => return Some(event),
            }
        }
        None
    })
}

/// Does what the script's next line says, if the client has come to it;
/// whether that is to tick.
pub fn before_tick(
    core: &mut AppCore,
    gfx: &mut Gfx,
    connection: &ConnectionHandle,
    game: &mut GameState,
) -> bool {
    let next = REPLAY.with_borrow_mut(|replay| {
        let replay = replay.as_mut()?;
        replay.in_game = true;
        let line = replay.line.take();
        if line.is_some() {
            replay.waiting = None;
        } else if replay.waiting.get_or_insert_with(Instant::now).elapsed() > PATIENCE {
            fail("the server has nothing more to say");
        }
        Some((line, replay.out.clone()))
    });
    let Some((line, out)) = next else {
        return true;
    };
    let Some(line) = line else {
        std::thread::sleep(Duration::from_millis(1));
        return false;
    };
    let (kind, text) = line.split_once(' ').unwrap_or((&line, ""));
    let done = match kind {
        "T" => return true,
        "A" => {
            let words: Vec<String> = text.split(' ').map(str::to_owned).collect();
            trace::act(core, gfx, connection, game, &words)
        }
        "B" => {
            trace::begin(connection, out.join(format!("{text}.txt")));
            Ok(())
        }
        "E" => trace::end(core, connection, game),
        // The level has come in, as the next tick finds out.
        "J" => {
            if let Some(load) = &mut game.level_load {
                load.finish(Instant::now());
            }
            REPLAY.with_borrow_mut(|replay| {
                if let Some(replay) = replay {
                    replay.level_ready = true;
                }
            });
            Ok(())
        }
        // A frame, in which the mouse turns whoever sits in a boat, if by
        // nothing.
        "F" => {
            if let Some(turn) = &game.rider_turn {
                gfx.renderer.turn_camera_to(turn.end);
            }
            let facing = gfx.renderer.camera_look_dir().y_rot_deg();
            gfx.renderer.turn_camera_to(game.turn_rider(facing));
            Ok(())
        }
        "Z" => {
            REPLAY.set(None);
            println!("[replay] over");
            std::process::exit(0)
        }
        _ => Ok(()),
    };
    if let Err(e) = done {
        fail(&format!("{line}: {e}"));
    }
    false
}

/// Writes down the player and everything that lives or carries, as the
/// recorder does after each tick.
pub fn after_tick(game: &GameState) {
    REPLAY.with_borrow_mut(|replay| {
        let Some(replay) = replay else {
            return;
        };
        let mut world = format!("T\n{}\n", trace::player_state(game));
        let mut place = |id: i32, kind: EntityKind, at: DVec3, v: DVec3, y: f32, x: f32, on| {
            let kind = kind.to_string();
            let kind = kind.trim_start_matches("minecraft:");
            world += &format!(
                "e {id} {kind} {:?} {:?} {:?} v {:?} {:?} {:?} look {y:?} {x:?} ground {on}\n",
                at.x, at.y, at.z, v.x, v.y, v.z,
            );
        };
        for (&id, e) in &game.entity_store.living {
            let (y, x) = (e.look_dir.y_rot_deg(), e.look_dir.x_rot_deg());
            place(
                id,
                e.entity_type,
                *e.position,
                e.velocity,
                y,
                x,
                e.on_ground,
            );
        }
        for (&id, e) in &game.model_entities.entities {
            if model_entity::is_vehicle(e.kind) {
                let on_ground = e.drive.on_ground;
                place(
                    id,
                    e.kind,
                    *e.position,
                    e.velocity,
                    e.y_rot,
                    e.x_rot,
                    on_ground,
                );
            }
        }
        if let Err(e) = replay.world.write_all(world.as_bytes()) {
            fail(&format!("world.log: {e}"));
        }
    });
}
