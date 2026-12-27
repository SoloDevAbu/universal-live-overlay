//! A bounded store of closed overlay windows that can be used again.

/// Keeps released native surfaces so the next overlay can reuse one instead
/// of creating a window.
///
/// macOS leaves about one overlay-sized buffer allocated for every overlay
/// window that showed a frame and was then destroyed (found in Phase 1M).
/// Reusing windows avoids that, and saves the cost of creating a window and
/// its swap chain on both systems. The pool is bounded so that a burst of
/// overlays does not keep their windows alive forever.
#[derive(Debug)]
pub struct SurfacePool<S> {
    idle: Vec<S>,
    capacity: usize,
}

impl<S> SurfacePool<S> {
    /// How many idle surfaces a backend keeps unless it has a reason to differ.
    pub const DEFAULT_CAPACITY: usize = 8;

    pub fn new(capacity: usize) -> Self {
        Self {
            idle: Vec::with_capacity(capacity),
            capacity,
        }
    }

    /// Stores a surface for reuse. The caller must have hidden it and
    /// disconnected it from its session. Returns the surface when the pool is
    /// full: the caller then destroys it.
    pub fn put(&mut self, surface: S) -> Option<S> {
        if self.idle.len() < self.capacity {
            self.idle.push(surface);
            None
        } else {
            Some(surface)
        }
    }

    /// The most recently stored surface, if any. Its resources are the most
    /// likely to still be warm.
    pub fn take(&mut self) -> Option<S> {
        self.idle.pop()
    }

    pub fn len(&self) -> usize {
        self.idle.len()
    }

    pub fn is_empty(&self) -> bool {
        self.idle.is_empty()
    }

    /// Empties the pool, for example after the graphics device was lost.
    pub fn drain(&mut self) -> impl Iterator<Item = S> + '_ {
        self.idle.drain(..)
    }
}

impl<S> Default for SurfacePool<S> {
    fn default() -> Self {
        Self::new(Self::DEFAULT_CAPACITY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surfaces_come_back_newest_first() {
        let mut pool = SurfacePool::new(2);
        assert!(pool.take().is_none());
        assert_eq!(pool.put("a"), None);
        assert_eq!(pool.put("b"), None);
        assert_eq!(pool.len(), 2);
        assert_eq!(pool.take(), Some("b"));
        assert_eq!(pool.take(), Some("a"));
        assert!(pool.is_empty());
    }

    #[test]
    fn a_full_pool_hands_the_surface_back() {
        let mut pool = SurfacePool::new(1);
        assert_eq!(pool.put("a"), None);
        assert_eq!(pool.put("b"), Some("b"));
        assert_eq!(pool.drain().collect::<Vec<_>>(), vec!["a"]);
        assert!(pool.is_empty());
    }

    #[test]
    fn a_pool_without_room_keeps_nothing() {
        let mut pool = SurfacePool::new(0);
        assert_eq!(pool.put(1), Some(1));
        assert!(pool.take().is_none());
    }
}
