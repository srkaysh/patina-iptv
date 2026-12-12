//! Standalone store for desktop secondary player windows (`Workspace<String>`).
//!
//! One [`PlayerWindowsStore`] handle is shared by the main window and every
//! secondary player window so audio ownership, surface allocation, and volume /
//! pause / delay sync observe the same reactive workspace.

use iptv_presentation::playback_windows::{Session, SessionId, Workspace};
use iptv_presentation::sound::Volume;
use nsh_core::prelude::*;

/// Named commands for mutating the shared player-windows workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WindowCommand {
    OpenIdle(String),
    Listen(SessionId),
    ListenToMain,
    SetPaused(SessionId, bool),
    SetVolume(SessionId, Volume),
    SetAudioDelay(SessionId, i32),
    SetCompact(SessionId, bool),
    Retarget(SessionId, String),
    Stop(SessionId),
    Close(SessionId),
}

/// Shared store for desktop secondary player windows.
#[derive(Clone, Copy)]
pub(crate) struct PlayerWindowsStore {
    workspace: Signal<Workspace<String>>,
    // An idle window opened and closed during PIN entry also supersedes
    // the provisional session awaiting authorization.
    rolled_back: Stored<Option<SessionId>>,
}

impl PlayerWindowsStore {
    pub(crate) fn new() -> Self {
        Self {
            workspace: signal(Workspace::default()),
            rolled_back: stored(None),
        }
    }

    pub(crate) fn subscribe(self) {
        self.workspace.with(|_| ());
    }

    pub(crate) fn any_open(self) -> bool {
        self.workspace.with(|w| !w.sessions().is_empty())
    }

    pub(crate) fn session_count(self) -> usize {
        self.workspace.with(|w| w.sessions().len())
    }

    pub(crate) fn sessions(self) -> Vec<Session<String>> {
        self.workspace.with(|w| w.sessions().to_vec())
    }

    pub(crate) fn sessions_untracked(self) -> Vec<Session<String>> {
        self.workspace.with_untracked(|w| w.sessions().to_vec())
    }

    pub(crate) fn on_surface(self, surface: usize) -> Option<Session<String>> {
        self.workspace.with(|w| w.on_surface(surface).cloned())
    }

    pub(crate) fn on_surface_untracked(self, surface: usize) -> Option<Session<String>> {
        self.workspace
            .with_untracked(|w| w.on_surface(surface).cloned())
    }

    pub(crate) fn audible(self) -> Option<SessionId> {
        self.workspace.with(Workspace::audible)
    }

    pub(crate) fn audible_untracked(self) -> Option<SessionId> {
        self.workspace.with_untracked(Workspace::audible)
    }

    pub(crate) fn is_audible(self, id: SessionId) -> bool {
        self.workspace.with(|w| {
            w.audible() == Some(id) && w.sessions().iter().any(|s| s.id == id && !s.volume.muted)
        })
    }

    pub(crate) fn is_surface_sounding(self, surface: usize) -> bool {
        self.workspace.with(|w| {
            w.on_surface(surface)
                .is_some_and(|s| w.audible() == Some(s.id) && !s.volume.muted)
        })
    }

    pub(crate) fn is_playing_channel(self, key: &str) -> bool {
        self.workspace
            .with(|w| w.sessions().iter().any(|s| s.playing && s.channel == key))
    }

    pub(crate) fn is_playing_channel_untracked(self, key: &str) -> bool {
        self.workspace
            .with_untracked(|w| w.sessions().iter().any(|s| s.playing && s.channel == key))
    }

    /// Reserves an auxiliary window session for `key` and runs `start(surface)`.
    /// If `start` returns `false`, the session is immediately rolled back inside the same batch.
    pub(crate) fn admit_auxiliary(self, key: String, start: impl FnOnce(usize) -> bool) {
        batch(|| {
            let mut session = None;
            self.workspace.update(|w| {
                if let Some(id) = w.open_auxiliary(key) {
                    session = w.sessions().iter().find(|s| s.id == id).cloned();
                }
            });
            if let Some(session) = session {
                self.rolled_back.with(|pending| *pending = None);
                if !start(session.surface) {
                    self.workspace.update(|w| w.close(session.id));
                    self.rolled_back.with(|pending| *pending = Some(session.id));
                }
            }
        });
    }

    pub(crate) fn awaiting_pin(self, id: SessionId) -> bool {
        self.rolled_back.with(|pending| *pending == Some(id))
    }

    pub(crate) fn take_rollback(self, id: SessionId) -> bool {
        self.rolled_back
            .with(|pending| pending.take_if(|last| *last == id).is_some())
    }

    pub(crate) fn command(self, cmd: WindowCommand) {
        match cmd {
            WindowCommand::OpenIdle(key) => {
                self.workspace.update(|w| {
                    if w.open_idle(key).is_some() {
                        self.rolled_back.with(|pending| *pending = None);
                    }
                });
            }
            WindowCommand::Listen(id) => self.workspace.update(|w| w.listen(id)),
            WindowCommand::ListenToMain => self.workspace.update(|w| w.listen_to_main()),
            WindowCommand::SetPaused(id, paused) => {
                self.workspace.update(|w| w.set_paused(id, paused))
            }
            WindowCommand::SetVolume(id, volume) => {
                self.workspace.update(|w| w.set_volume(id, volume))
            }
            WindowCommand::SetAudioDelay(id, delay) => {
                self.workspace.update(|w| w.set_audio_delay(id, delay))
            }
            WindowCommand::SetCompact(id, compact) => {
                self.workspace.update(|w| w.set_compact(id, compact))
            }
            WindowCommand::Retarget(id, key) => self.workspace.update(|w| w.retarget(id, key)),
            WindowCommand::Stop(id) => self.workspace.update(|w| w.stop(id)),
            WindowCommand::Close(id) => self.workspace.update(|w| w.close(id)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::create_root;

    #[test]
    fn provisional_window_pin_cannot_claim_a_reused_surface() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, store) = create_root(PlayerWindowsStore::new);
        let provisional = || {
            let mut id = None;
            store.admit_auxiliary("generated".into(), |surface| {
                id = Some(store.on_surface_untracked(surface).unwrap().id);
                false
            });
            assert!(!store.any_open());
            id.unwrap()
        };
        let first = provisional();
        assert!(store.awaiting_pin(first));
        store.command(WindowCommand::OpenIdle("another".into()));
        assert!(!store.awaiting_pin(first));
        let replacement = store.on_surface_untracked(1).unwrap();
        store.command(WindowCommand::Close(replacement.id));
        assert!(!store.take_rollback(first));
        let second = provisional();
        assert!(!store.take_rollback(first));
        assert!(store.take_rollback(second));
        assert!(!store.take_rollback(second));
        owner.dispose();
    }

    #[test]
    fn admit_rollback_and_audio_ownership_stay_consistent() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, store) = create_root(PlayerWindowsStore::new);

        assert!(!store.any_open());

        // Refused start rolls back the session.
        store.admit_auxiliary("ch-1".to_owned(), |_| false);
        assert!(!store.any_open());

        // Accepted start opens the session and tracks playing channel.
        store.admit_auxiliary("ch-1".to_owned(), |_| true);
        assert!(store.any_open());
        assert_eq!(store.session_count(), 1);
        assert!(store.is_playing_channel("ch-1"));

        let session = store.sessions_untracked().pop().unwrap();
        store.command(WindowCommand::Listen(session.id));
        assert_eq!(store.audible(), Some(session.id));
        assert!(store.is_audible(session.id));
        assert!(store.is_surface_sounding(session.surface));

        store.command(WindowCommand::ListenToMain);
        assert_eq!(store.audible(), None);
        assert!(!store.is_audible(session.id));

        store.command(WindowCommand::Close(session.id));
        assert!(!store.any_open());

        owner.dispose();
    }
}
