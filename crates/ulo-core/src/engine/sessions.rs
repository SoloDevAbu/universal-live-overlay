//! Sharing of capture sessions.
//!
//! Overlays that show the same source share one capture session. The manager
//! counts who uses each session and hands a session back to be stopped when
//! its last user leaves. It never talks to a backend itself: starting and
//! stopping are the caller's, which keeps this bookkeeping plain and testable.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::engine::backend::{SessionId, SessionKey, SessionTuning};
use crate::engine::overlay::OverlayId;
use crate::geometry::Size;

/// One running capture session and the overlays that use it.
#[derive(Debug)]
pub struct SharedSession<S> {
    pub key: SessionKey,
    pub session: S,
    /// The tuning the session was last given.
    pub tuning: SessionTuning,
    /// Size of the source in pixels, as last reported.
    pub source_size: Size,
    users: BTreeSet<OverlayId>,
}

impl<S> SharedSession<S> {
    /// The overlays connected to the session, in creation order.
    pub fn users(&self) -> impl Iterator<Item = OverlayId> + '_ {
        self.users.iter().copied()
    }

    pub fn user_count(&self) -> usize {
        self.users.len()
    }
}

/// Result of [`SessionManager::acquire`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Acquired {
    pub id: SessionId,
    /// Whether a new session was started for this call.
    pub started: bool,
}

#[derive(Debug)]
pub struct SessionManager<S> {
    sessions: BTreeMap<SessionId, SharedSession<S>>,
    by_key: HashMap<SessionKey, SessionId>,
    next_id: u64,
}

impl<S> Default for SessionManager<S> {
    fn default() -> Self {
        Self {
            sessions: BTreeMap::new(),
            by_key: HashMap::new(),
            next_id: 1,
        }
    }
}

impl<S> SessionManager<S> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes `user` a user of the session for `key`. `start` is only called
    /// when no session for that key is running; it gets the new session's id
    /// and returns the session with the size of its source. When it fails,
    /// nothing is recorded. An id is never used twice, so a late event for a
    /// session that is gone can be recognized.
    pub fn acquire<E>(
        &mut self,
        key: SessionKey,
        user: OverlayId,
        tuning: SessionTuning,
        start: impl FnOnce(SessionId) -> Result<(S, Size), E>,
    ) -> Result<Acquired, E> {
        if let Some(&id) = self.by_key.get(&key)
            && let Some(shared) = self.sessions.get_mut(&id)
        {
            shared.users.insert(user);
            return Ok(Acquired { id, started: false });
        }
        let id = SessionId(self.next_id);
        self.next_id += 1;
        let (session, source_size) = start(id)?;
        self.sessions.insert(
            id,
            SharedSession {
                key,
                session,
                tuning,
                source_size,
                users: BTreeSet::from([user]),
            },
        );
        self.by_key.insert(key, id);
        Ok(Acquired { id, started: true })
    }

    /// Removes `user` from the session. Returns the session when that was its
    /// last user: the caller must stop it.
    pub fn release(&mut self, id: SessionId, user: OverlayId) -> Option<SharedSession<S>> {
        let shared = self.sessions.get_mut(&id)?;
        shared.users.remove(&user);
        if shared.users.is_empty() {
            self.remove(id)
        } else {
            None
        }
    }

    /// Takes a session out whoever still uses it, for when it ended by itself.
    pub fn remove(&mut self, id: SessionId) -> Option<SharedSession<S>> {
        let shared = self.sessions.remove(&id)?;
        self.by_key.remove(&shared.key);
        Some(shared)
    }

    pub fn get(&self, id: SessionId) -> Option<&SharedSession<S>> {
        self.sessions.get(&id)
    }

    pub fn get_mut(&mut self, id: SessionId) -> Option<&mut SharedSession<S>> {
        self.sessions.get_mut(&id)
    }

    pub fn id_for(&self, key: &SessionKey) -> Option<SessionId> {
        self.by_key.get(key).copied()
    }

    pub fn ids(&self) -> Vec<SessionId> {
        self.sessions.keys().copied().collect()
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::source::CaptureTarget;
    use crate::refresh::RefreshRate;

    fn key(window: u64) -> SessionKey {
        SessionKey {
            target: CaptureTarget::window(window),
            show_cursor: true,
        }
    }

    fn tuning() -> SessionTuning {
        SessionTuning {
            demand: Some(RefreshRate::Fps30),
            adaptive: true,
            resolution_scale_percent: 100,
        }
    }

    fn start(name: &'static str) -> impl FnOnce(SessionId) -> Result<(&'static str, Size), ()> {
        move |_| Ok((name, Size::new(800, 600)))
    }

    #[test]
    fn overlays_on_one_source_share_a_session_until_the_last_leaves() {
        let mut manager = SessionManager::new();
        let first = manager
            .acquire(key(1), OverlayId(1), tuning(), start("a"))
            .expect("start");
        assert!(first.started);
        let second = manager
            .acquire(key(1), OverlayId(2), tuning(), |_| -> Result<_, ()> {
                panic!("a second session must not be started")
            })
            .expect("share");
        assert_eq!(
            second,
            Acquired {
                id: first.id,
                started: false
            }
        );
        assert_eq!(manager.len(), 1);
        assert_eq!(manager.get(first.id).expect("session").user_count(), 2);

        assert!(manager.release(first.id, OverlayId(1)).is_none());
        let stopped = manager.release(first.id, OverlayId(2)).expect("last user");
        assert_eq!(stopped.session, "a");
        assert!(manager.is_empty());
        assert_eq!(manager.id_for(&key(1)), None);
    }

    #[test]
    fn different_sources_or_cursor_choices_get_their_own_session() {
        let mut manager = SessionManager::new();
        let a = manager
            .acquire(key(1), OverlayId(1), tuning(), start("a"))
            .expect("a");
        let b = manager
            .acquire(key(2), OverlayId(2), tuning(), start("b"))
            .expect("b");
        let no_cursor = SessionKey {
            show_cursor: false,
            ..key(1)
        };
        let c = manager
            .acquire(no_cursor, OverlayId(3), tuning(), start("c"))
            .expect("c");
        assert!(a.started && b.started && c.started);
        assert_eq!(manager.len(), 3);
        assert_eq!(manager.ids(), vec![a.id, b.id, c.id]);
    }

    #[test]
    fn a_failed_start_leaves_nothing_behind_and_ids_are_not_reused() {
        let mut manager: SessionManager<&str> = SessionManager::new();
        let failed = manager.acquire(key(1), OverlayId(1), tuning(), |_| Err("refused"));
        assert_eq!(failed, Err("refused"));
        assert!(manager.is_empty());

        let first = manager
            .acquire(key(1), OverlayId(1), tuning(), start("a"))
            .expect("a");
        manager.release(first.id, OverlayId(1)).expect("stopped");
        let again = manager
            .acquire(key(1), OverlayId(1), tuning(), start("b"))
            .expect("b");
        assert!(again.started);
        assert_ne!(again.id, first.id);
    }

    #[test]
    fn a_session_that_ended_is_removed_with_its_users() {
        let mut manager = SessionManager::new();
        let a = manager
            .acquire(key(1), OverlayId(1), tuning(), start("a"))
            .expect("a");
        manager
            .acquire(key(1), OverlayId(2), tuning(), start("a"))
            .expect("share");
        let ended = manager.remove(a.id).expect("session");
        assert_eq!(
            ended.users().collect::<Vec<_>>(),
            vec![OverlayId(1), OverlayId(2)]
        );
        assert!(manager.remove(a.id).is_none());
        // Releasing a session that is gone is harmless.
        assert!(manager.release(a.id, OverlayId(1)).is_none());
    }

    #[test]
    fn releasing_someone_who_is_not_a_user_changes_nothing() {
        let mut manager = SessionManager::new();
        let a = manager
            .acquire(key(1), OverlayId(1), tuning(), start("a"))
            .expect("a");
        manager
            .acquire(key(1), OverlayId(2), tuning(), start("a"))
            .expect("share");
        assert!(manager.release(a.id, OverlayId(9)).is_none());
        assert_eq!(manager.get(a.id).expect("session").user_count(), 2);
    }
}
