use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use ripcord_core::UtteranceId;

/// Hands out unique [`UtteranceId`]s. Clones share one counter, so a voice pipeline and a text
/// front end can draw from the same sequence and never collide.
#[derive(Debug, Clone)]
pub struct UtteranceIds(Arc<AtomicU64>);

impl UtteranceIds {
    /// Ids start at 1.
    pub fn new() -> Self {
        Self::starting_at(1)
    }

    pub fn starting_at(first: u64) -> Self {
        Self(Arc::new(AtomicU64::new(first)))
    }

    pub fn next(&self) -> UtteranceId {
        UtteranceId(self.0.fetch_add(1, Ordering::Relaxed))
    }
}

impl Default for UtteranceIds {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_share_a_sequence() {
        let a = UtteranceIds::new();
        let b = a.clone();
        assert_eq!(a.next(), UtteranceId(1));
        assert_eq!(b.next(), UtteranceId(2));
        assert_eq!(a.next(), UtteranceId(3));
    }
}
