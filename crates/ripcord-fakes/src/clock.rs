use ripcord_core::Clock;
use std::cell::Cell;
use std::rc::Rc;

/// A manual clock. Clones share the same time, so the desktop, the planner and the driver all
/// see one timeline.
#[derive(Debug, Clone, Default)]
pub struct FakeClock(Rc<Cell<u64>>);

impl FakeClock {
    /// A clock that starts at zero.
    pub fn new() -> Self {
        Self::default()
    }

    /// Move time forward.
    pub fn advance(&self, ms: u64) {
        self.0.set(self.0.get().saturating_add(ms));
    }

    /// Milliseconds since the clock was created.
    pub fn now_ms(&self) -> u64 {
        self.0.get()
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.0.get()
    }
}
