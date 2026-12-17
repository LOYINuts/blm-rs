//! Late-bound wake callback slot shared between background workers and the UI event loop.

use std::sync::{Arc, Mutex};

/// Callback used to wake the UI/event loop from background threads or tasks.
pub type WakeCallback = Arc<dyn Fn() + Send + Sync>;

/// Shared, late-bound wake callback slot.
pub type WakeSlot = Arc<Mutex<Option<WakeCallback>>>;

#[must_use]
pub fn new_wake_slot() -> WakeSlot {
    Arc::new(Mutex::new(None))
}

pub fn set_wake_callback(slot: &WakeSlot, cb: WakeCallback) {
    let mut guard = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = Some(cb);
}

pub fn notify_wake(slot: &WakeSlot) {
    let cb = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(cb) = cb {
        cb();
    }
}
