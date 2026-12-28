//! Port of vanilla `client/multiplayer/LevelLoadTracker.java` (26.2), client
//! side only: the state machine that decides when a freshly joined (or
//! respawned) player has loaded enough of the level to be let into it.
//!
//! Vanilla drives it from `ClientPacketListener.tick`, which sends
//! `ServerboundPlayerLoadedPacket` the first tick `isLevelReady` holds and
//! keeps `LocalPlayer.tick` (physics and every movement packet) from running
//! until then. The server-progress half of the vanilla class (the loading
//! screen's progress bar, `LevelLoadListener`) is not ported.

use std::time::{Duration, Instant};

/// Vanilla `CLIENT_WAIT_TIMEOUT_MS`: let the player in regardless after this
/// long, counted from the login/respawn that started the load.
const CLIENT_WAIT_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a compiled section stays too faint to let the player in: it counts
/// as visible from 0.3 on (`LevelRenderer.isSectionCompiledAndVisible`), and
/// fades in over `chunkSectionFadeInTime`, 0.75 s unless set otherwise. Before
/// 26.3 a section this near the camera had no fade.
pub fn section_fade(protocol: i32) -> Duration {
    if protocol >= 777 {
        Duration::from_millis(225)
    } else {
        Duration::ZERO
    }
}

/// What `WaitingForPlayerChunk.isReady` reads each tick.
pub struct ReadyInputs {
    pub player_outside_build_height: bool,
    pub camera_outside_build_height: bool,
    pub spectator: bool,
    pub alive: bool,
    /// Vanilla `playerSectionReady`: the render section at the camera block
    /// (up to 26.1, the player's) has a compiled, uploaded mesh, faded in as
    /// far as [`section_fade`] asks.
    pub player_section_ready: bool,
}

/// Whose block `isReady` looks at on a wire version, as (the player's, the
/// camera's): the camera came in 26.2, and 26.3 dropped the player.
pub fn ready_blocks(protocol: i32) -> (bool, bool) {
    (protocol < 777, protocol >= 776)
}

enum ClientState {
    /// Waiting for the server to say it has started sending the level.
    WaitingForServer {
        timeout_after: Instant,
    },
    WaitingForPlayerChunk {
        timeout_after: Instant,
        /// Vanilla's `playerSectionReady`.
        section_drawn: bool,
    },
    ClientLevelReady {
        ready_at: Instant,
    },
}

pub struct LevelLoadTracker {
    state: ClientState,
    close_delay: Duration,
    started: Instant,
    /// Whole ticks waited, for the log.
    ticks: u32,
}

impl LevelLoadTracker {
    /// Vanilla `new LevelLoadTracker(closeDelayMs)` + `startClientLoad`, which
    /// always run together on login and respawn.
    pub fn start_client_load(close_delay: Duration, now: Instant) -> Self {
        Self {
            state: ClientState::WaitingForServer {
                timeout_after: now + CLIENT_WAIT_TIMEOUT,
            },
            close_delay,
            started: now,
            ticks: 0,
        }
    }

    /// Vanilla `loadingPacketsReceived`, from the `LEVEL_CHUNKS_LOAD_START`
    /// game event. Only the first state reacts.
    pub fn loading_packets_received(&mut self) {
        if let ClientState::WaitingForServer { timeout_after } = self.state {
            self.state = ClientState::WaitingForPlayerChunk {
                timeout_after,
                section_drawn: false,
            };
        }
    }

    /// Vanilla `getPlayerCompiledSectionCallback`, which `LevelRenderer.render`
    /// runs once a frame has drawn the camera's section.
    pub fn section_drawn(&mut self) {
        if let ClientState::WaitingForPlayerChunk { section_drawn, .. } = &mut self.state {
            *section_drawn = true;
        }
    }

    /// Whether [`Self::section_drawn`] has run since the server began.
    pub fn is_section_drawn(&self) -> bool {
        matches!(
            self.state,
            ClientState::WaitingForPlayerChunk {
                section_drawn: true,
                ..
            }
        )
    }

    pub fn started(&self) -> Instant {
        self.started
    }

    /// Vanilla `tickClientLoad`. Only `WaitingForPlayerChunk` advances, so the
    /// 30s timeout doesn't apply until the server has started the level.
    pub fn tick_client_load(&mut self, now: Instant, inputs: &ReadyInputs) {
        if let ClientState::WaitingForPlayerChunk { timeout_after, .. } = self.state
            && Self::is_ready(now, timeout_after, inputs)
        {
            self.state = ClientState::ClientLevelReady { ready_at: now };
        }
    }

    /// The level is ready, whatever has come in of it: a session played back
    /// says so.
    #[cfg(feature = "test-harness")]
    pub fn finish(&mut self, now: Instant) {
        self.state = ClientState::ClientLevelReady { ready_at: now };
    }

    fn is_ready(now: Instant, timeout_after: Instant, inputs: &ReadyInputs) -> bool {
        if now > timeout_after {
            tracing::warn!(
                "Timed out while waiting for the client to load chunks, letting the player into the world anyway"
            );
            return true;
        }
        if inputs.player_outside_build_height
            || inputs.camera_outside_build_height
            || inputs.spectator
            || !inputs.alive
        {
            return true;
        }
        inputs.player_section_ready
    }

    /// Vanilla `isLevelReady`: ready, and the close delay has elapsed.
    pub fn is_level_ready(&self, now: Instant) -> bool {
        match self.state {
            ClientState::ClientLevelReady { ready_at } => now >= ready_at + self.close_delay,
            _ => false,
        }
    }

    /// The level isn't ready in this tick.
    pub fn wait(&mut self) {
        self.ticks += 1;
    }

    /// The ticks and the time it took to be ready.
    pub fn waited(&self, now: Instant) -> (u32, Duration) {
        (self.ticks, now - self.started)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(player_section_ready: bool) -> ReadyInputs {
        ReadyInputs {
            player_outside_build_height: false,
            camera_outside_build_height: false,
            spectator: false,
            alive: true,
            player_section_ready,
        }
    }

    #[test]
    fn each_version_looks_at_its_own_block() {
        assert_eq!(ready_blocks(774), (true, false));
        assert_eq!(ready_blocks(775), (true, false));
        assert_eq!(ready_blocks(776), (true, true));
        assert_eq!(ready_blocks(777), (false, true));
    }

    #[test]
    fn only_26_3_fades_in_the_players_section() {
        assert_eq!(section_fade(774), Duration::ZERO);
        assert_eq!(section_fade(776), Duration::ZERO);
        assert_eq!(section_fade(777), Duration::from_millis(225));
    }

    #[test]
    fn waits_for_the_server_then_the_player_chunk() {
        let now = Instant::now();
        let mut tracker = LevelLoadTracker::start_client_load(Duration::ZERO, now);

        // No `LEVEL_CHUNKS_LOAD_START` yet: a ready chunk doesn't count.
        tracker.tick_client_load(now, &inputs(true));
        assert!(!tracker.is_level_ready(now));

        tracker.loading_packets_received();
        tracker.tick_client_load(now, &inputs(false));
        assert!(!tracker.is_level_ready(now));

        tracker.tick_client_load(now, &inputs(true));
        assert!(tracker.is_level_ready(now));
    }

    #[test]
    fn ready_when_the_player_cannot_wait_for_a_chunk() {
        let now = Instant::now();
        for patch in [
            |i: &mut ReadyInputs| i.player_outside_build_height = true,
            |i: &mut ReadyInputs| i.camera_outside_build_height = true,
            |i: &mut ReadyInputs| i.spectator = true,
            |i: &mut ReadyInputs| i.alive = false,
        ] {
            let mut tracker = LevelLoadTracker::start_client_load(Duration::ZERO, now);
            tracker.loading_packets_received();
            let mut i = inputs(false);
            patch(&mut i);
            tracker.tick_client_load(now, &i);
            assert!(tracker.is_level_ready(now));
        }
    }

    #[test]
    fn times_out_only_after_the_server_started_the_level() {
        let start = Instant::now();
        let late = start + CLIENT_WAIT_TIMEOUT + Duration::from_millis(1);

        let mut waiting_for_server = LevelLoadTracker::start_client_load(Duration::ZERO, start);
        waiting_for_server.tick_client_load(late, &inputs(false));
        assert!(!waiting_for_server.is_level_ready(late));

        let mut tracker = LevelLoadTracker::start_client_load(Duration::ZERO, start);
        tracker.loading_packets_received();
        tracker.tick_client_load(late, &inputs(false));
        assert!(tracker.is_level_ready(late));
    }

    #[test]
    fn a_section_drawn_counts_once_the_server_began() {
        let now = Instant::now();
        let mut tracker = LevelLoadTracker::start_client_load(Duration::ZERO, now);
        tracker.section_drawn();
        assert!(!tracker.is_section_drawn());
        tracker.loading_packets_received();
        assert!(!tracker.is_section_drawn());
        tracker.section_drawn();
        assert!(tracker.is_section_drawn());
    }

    #[test]
    fn close_delay_holds_the_ready_state_back() {
        // Vanilla `LEVEL_LOAD_CLOSE_DELAY_MS`.
        let close_delay = Duration::from_millis(500);
        let now = Instant::now();
        let mut tracker = LevelLoadTracker::start_client_load(close_delay, now);
        tracker.loading_packets_received();
        tracker.tick_client_load(now, &inputs(true));

        assert!(!tracker.is_level_ready(now));
        assert!(tracker.is_level_ready(now + close_delay));
    }
}
