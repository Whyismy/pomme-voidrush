use std::sync::OnceLock;
#[cfg(not(test))]
use std::sync::atomic::{AtomicI32, Ordering};

static SELECTED_PROTOCOL: OnceLock<i32> = OnceLock::new();
/// 0 until a connection negotiates a wire version.
#[cfg(not(test))]
static SESSION_PROTOCOL: AtomicI32 = AtomicI32::new(0);
#[cfg(test)]
thread_local! {
    /// Each test's own, as several versions' run side by side.
    static SESSION_PROTOCOL: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

/// Record the launched version's protocol id; called once from `main`.
pub fn set_selected_protocol(protocol: i32) {
    let _ = SELECTED_PROTOCOL.set(protocol);
}

/// The protocol id of the version the client was launched as; the native
/// one outside `main` (tests, headless tools).
pub fn selected_protocol() -> i32 {
    *SELECTED_PROTOCOL
        .get()
        .unwrap_or(&pomme_protocol::version::NATIVE.protocol)
}

/// Record the wire version negotiated for the current connection (see
/// `net::connection::negotiate_wire_version`); set on every join, before any
/// world state loads.
pub fn set_session_protocol(protocol: i32) {
    #[cfg(not(test))]
    SESSION_PROTOCOL.store(protocol, Ordering::Release);
    #[cfg(test)]
    SESSION_PROTOCOL.set(protocol);
}

/// Forget the negotiated wire version; called when a connection ends so no
/// stale protocol leaks into the next session.
pub fn clear_session_protocol() {
    set_session_protocol(0);
}

/// The protocol id spoken on the wire right now: the negotiated one, or the
/// launched version's outside a connection.
pub fn session_protocol() -> i32 {
    #[cfg(not(test))]
    let protocol = SESSION_PROTOCOL.load(Ordering::Acquire);
    #[cfg(test)]
    let protocol = SESSION_PROTOCOL.get();
    match protocol {
        0 => selected_protocol(),
        p => p,
    }
}
