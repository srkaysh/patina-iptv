//! Standalone store for desktop secondary player windows (`Workspace<String>`).
//!
//! One [`PlayerWindowsStore`] handle is shared by the main window and every
//! secondary player window so audio ownership, surface allocation, and volume /
//! pause / delay sync observe the same reactive workspace.
//!
//! It also holds the one owner of which players have their sound on (#1199):
//! [`Heard`], across the main player, every multiview tile and every window.
//! Views, the interruption handling and each surface's mute only ask it.

use iptv_presentation::heard::{Heard, Player};
use iptv_presentation::playback_windows::{Session, SessionId, Workspace};
use iptv_presentation::sound::Volume;
use nsh_core::prelude::*;

/// Named commands for mutating the shared player-windows workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WindowCommand {
    OpenIdle(String),
    /// Listen to this on `Player`: it is heard alone.
    ListenOnly(Player),
    /// `Player`'s sound on or off, the others' unchanged.
    SetSound(Player, bool),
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
    /// Which players have their sound on: the one owner of the rule.
    heard: Signal<Heard<Player>>,
    // An idle window opened and closed during PIN entry also supersedes
    // the provisional session awaiting authorization.
    rolled_back: Stored<Option<SessionId>>,
}

impl PlayerWindowsStore {
    pub(crate) fn new() -> Self {
        Self {
            workspace: signal(Workspace::default()),
            heard: signal(Heard::new(Player::Main)),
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

    /// The one owner's state (reactive): which players have their sound on.
    pub(crate) fn heard(self) -> Heard<Player> {
        self.heard.get()
    }

    /// Takes over the owner's state a step changed (a multiview step).
    pub(crate) fn set_heard(self, heard: Heard<Player>) {
        if self.heard.with_untracked(|h| *h != heard) {
            self.heard.set(heard);
        }
    }

    /// Whether `player` can have a sound: a window that plays nothing has
    /// none.
    fn can_sound(self, player: Player) -> bool {
        match player {
            Player::Window(id) => self.workspace.with_untracked(|w| w.plays(id)),
            _ => true,
        }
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
            WindowCommand::ListenOnly(player) => {
                if self.can_sound(player) {
                    self.heard.update(|h| {
                        h.listen_only(player);
                    });
                }
            }
            WindowCommand::SetSound(player, on) => self.set_sound(player, on),
            WindowCommand::SetPaused(id, paused) => {
                self.workspace.update(|w| w.set_paused(id, paused))
            }
            WindowCommand::SetVolume(id, volume) => {
                // Its level is the window's; its Mute is its sound on or
                // off, the owner's: unmuting takes the sound (the others
                // unchanged) and muting gives it up.
                self.set_sound(Player::Window(id), !volume.muted);
                self.workspace.update(|w| w.set_volume(id, volume))
            }
            WindowCommand::SetAudioDelay(id, delay) => {
                self.workspace.update(|w| w.set_audio_delay(id, delay))
            }
            WindowCommand::SetCompact(id, compact) => {
                self.workspace.update(|w| w.set_compact(id, compact))
            }
            WindowCommand::Retarget(id, key) => self.workspace.update(|w| w.retarget(id, key)),
            // A window closed or stopped gives up its sound (`window_gone`
            // first, with the caller's own knowledge of who else is there).
            WindowCommand::Stop(id) => {
                self.window_gone(id, Player::Main, &|_| false);
                self.workspace.update(|w| w.stop(id));
            }
            WindowCommand::Close(id) => {
                self.window_gone(id, Player::Main, &|_| false);
                self.workspace.update(|w| w.close(id));
            }
        }
    }

    /// `player`'s sound on or off, the others' unchanged; a window that
    /// plays nothing has none to turn on.
    fn set_sound(self, player: Player, on: bool) {
        if self.heard.with_untracked(|h| h.is_on(player)) != on && (!on || self.can_sound(player)) {
            self.heard.update(|h| h.set_on(player, on));
        }
    }

    /// The window `id` closed or stopped: its sound goes, and the last one
    /// on goes back to the player heard before it that is still there.
    pub(crate) fn window_gone(
        self,
        id: SessionId,
        fallback: Player,
        present: &dyn Fn(Player) -> bool,
    ) {
        let workspace = self.workspace;
        self.heard.update(|h| {
            h.gone(Player::Window(id), fallback, |p| match p {
                Player::Window(w) => workspace.with_untracked(|ws| ws.plays(w)),
                other => present(other),
            })
        });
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
        let window = Player::Window(session.id);
        assert!(
            !store.heard().is_on(window),
            "a new window starts with its sound off"
        );
        store.command(WindowCommand::ListenOnly(window));
        assert!(store.heard().alone(window));
        assert!(
            !store.heard().is_on(Player::Main),
            "Listen to this: the main player's off"
        );

        store.command(WindowCommand::ListenOnly(Player::Main));
        assert!(!store.heard().is_on(window));
        assert!(store.heard().alone(Player::Main));

        store.command(WindowCommand::Close(session.id));
        assert!(!store.any_open());

        owner.dispose();
    }
}
