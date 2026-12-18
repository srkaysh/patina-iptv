//! Experimental desktop workspace for the multi-window UX demo.
//! Playback sessions outlive browsing and carry stable identities.
//!
//! Which window's sound is on is not decided here (#1199): that is the one
//! owner's, [`crate::heard`], which keeps a window by its session's
//! identity, so resizing, full screen or the compact presentation never
//! move it, nor does the keyboard focus. A window opens with its sound off.
//! The caller tells the owner when a window closes or stops
//! ([`Workspace::close`], [`Workspace::stop`]).
//!
//! A window outlives what it plays: each one has its own guide, so Stop
//! leaves it open with nothing playing ([`Workspace::stop`]) until the
//! viewer picks another channel there ([`Workspace::retarget`]) or closes
//! it. A stopped window holds its surface but no stream, and is never
//! heard.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session<C> {
    pub id: SessionId,
    pub surface: usize,
    /// The channel it plays, or played last while [`Session::playing`]
    /// is false.
    pub channel: C,
    /// Whether it plays (holds a stream); false after Stop.
    pub playing: bool,
    pub separate: bool,
    /// Compact PiP presentation in this session's existing player window.
    pub compact: bool,
    pub paused: bool,
    pub volume: crate::sound::Volume,
    pub audio_delay: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace<C> {
    sessions: Vec<Session<C>>,
    next_id: u64,
    pub browsing: Option<C>,
}

impl<C> Default for Workspace<C> {
    fn default() -> Self {
        Self {
            sessions: Vec::new(),
            next_id: 1,
            browsing: None,
        }
    }
}

impl<C: Clone + PartialEq> Workspace<C> {
    pub fn sessions(&self) -> &[Session<C>] {
        &self.sessions
    }
    pub fn on_surface(&self, surface: usize) -> Option<&Session<C>> {
        self.sessions.iter().find(|s| s.surface == surface)
    }
    /// How many windows play now (each holds one stream).
    pub fn playing(&self) -> usize {
        self.sessions.iter().filter(|s| s.playing).count()
    }
    pub fn browse(&mut self, channel: C) {
        self.browsing = Some(channel);
    }

    /// Reopening a channel finds the window playing it, without a new stream.
    /// A new one does not take the sound (an auxiliary one opens muted).
    pub fn open(&mut self, channel: C) -> Option<SessionId> {
        self.open_from(channel, 0)
    }

    /// A new window on its own guide, playing nothing yet (New window):
    /// `channel` is the one its guide shows first. It takes a surface but
    /// no stream, and the sound only once the viewer gives it.
    pub fn open_idle(&mut self, channel: C) -> Option<SessionId> {
        let id = self.open_new(channel, 1)?;
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == id) {
            session.playing = false;
        }
        Some(id)
    }

    /// The current app reserves surface zero for its main player.
    pub fn open_auxiliary(&mut self, channel: C) -> Option<SessionId> {
        self.open_from(channel, 1)
    }

    fn open_from(&mut self, channel: C, first_surface: usize) -> Option<SessionId> {
        if let Some(session) = self
            .sessions
            .iter_mut()
            .find(|s| s.playing && s.channel == channel)
        {
            session.separate = true;
            return Some(session.id);
        }
        self.open_new(channel, first_surface)
    }

    fn open_new(&mut self, channel: C, first_surface: usize) -> Option<SessionId> {
        let surface = (first_surface..iptv_core::multiview::MAX_SURFACES)
            .find(|surface| self.on_surface(*surface).is_none())?;
        let id = SessionId(self.next_id);
        self.next_id += 1;
        self.sessions.push(Session {
            id,
            surface,
            channel,
            playing: true,
            separate: true,
            compact: false,
            paused: false,
            volume: crate::sound::Volume::default(),
            audio_delay: 0,
        });
        Some(id)
    }

    pub fn return_to_main(&mut self, id: SessionId) {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
            s.separate = false;
        }
    }
    pub fn toggle_pause(&mut self, id: SessionId) {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
            s.paused = !s.paused;
        }
    }
    pub fn set_compact(&mut self, id: SessionId, compact: bool) {
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == id) {
            session.compact = compact;
        }
    }
    /// Session `id`'s window plays `channel` now (also after Stop).
    pub fn retarget(&mut self, id: SessionId, channel: C) {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
            s.channel = channel;
            s.playing = true;
        }
    }
    /// Stop in session `id`'s window: it stays open with nothing playing,
    /// and never has its sound on ([`Workspace::plays`]).
    pub fn stop(&mut self, id: SessionId) {
        let Some(session) = self.sessions.iter_mut().find(|s| s.id == id) else {
            return;
        };
        session.playing = false;
        session.paused = false;
    }

    /// Whether session `id`'s window plays (holds a stream): the only
    /// windows that can have their sound on.
    pub fn plays(&self, id: SessionId) -> bool {
        self.sessions.iter().any(|s| s.id == id && s.playing)
    }
    pub fn set_paused(&mut self, id: SessionId, paused: bool) {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
            s.paused = paused;
        }
    }
    /// Session `id`'s volume level (its Mute is the sound owner's, not
    /// kept here).
    pub fn set_volume(&mut self, id: SessionId, volume: crate::sound::Volume) {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
            s.volume = volume;
        }
    }
    pub fn set_audio_delay(&mut self, id: SessionId, delay: i32) {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
            s.audio_delay = delay;
        }
    }
    /// Closes session `id`.
    pub fn close(&mut self, id: SessionId) {
        self.sessions.retain(|s| s.id != id);
    }
}

/// Whether another player window, or a tile beside the main player, can take
/// a surface while player windows hold `held` of them. Every surface but the
/// main one is theirs to hold.
pub fn secondary_surface_free(held: usize) -> bool {
    held < iptv_core::multiview::MAX_SURFACES - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_presentation_is_per_session_and_stale_actions_cannot_target_a_reused_surface() {
        let mut w = Workspace::default();
        let first = w.open_auxiliary("one").unwrap();
        let second = w.open_auxiliary("two").unwrap();
        w.set_compact(first, true);
        assert!(w.on_surface(1).unwrap().compact);
        assert!(!w.on_surface(2).unwrap().compact);
        w.set_compact(second, true);
        w.set_compact(first, false);
        assert!(w.on_surface(2).unwrap().compact);
        w.close(first);
        let replacement = w.open_auxiliary("three").unwrap();
        w.set_compact(first, true);
        assert_eq!(w.on_surface(1).unwrap().id, replacement);
        assert!(!w.on_surface(1).unwrap().compact);
    }
    #[test]
    fn a_stopped_window_stays_open_and_plays_nothing_until_it_plays_again() {
        let mut w = Workspace::default();
        let a = w.open_auxiliary("a").unwrap();
        let b = w.open_auxiliary("b").unwrap();
        w.toggle_pause(b);
        w.stop(b);
        let stopped = w.on_surface(2).unwrap();
        assert_eq!(stopped.id, b, "the window and its surface stay");
        assert!(!stopped.playing && !stopped.paused);
        assert!(
            w.plays(a) && !w.plays(b),
            "a stopped window has no sound to own"
        );
        assert_eq!(w.playing(), 1);
        // Reopening its last channel opens a window that plays it.
        let again = w.open_auxiliary("b").unwrap();
        assert_ne!(again, b);
        assert_eq!(w.on_surface(3).unwrap().id, again);
        w.close(again);
        // Picking a channel in its guide plays there.
        w.retarget(b, "c");
        assert!(w.on_surface(2).unwrap().playing && w.plays(b));
        assert_eq!(w.open_auxiliary("c"), Some(b));
    }
    #[test]
    fn a_new_window_opens_idle_beside_one_already_playing_its_channel() {
        let mut w = Workspace::default();
        let playing = w.open_auxiliary("a").unwrap();
        let idle = w.open_idle("a").unwrap();
        assert_ne!(idle, playing, "a window of its own, not the one playing it");
        let session = w.on_surface(2).unwrap();
        assert!(!session.playing);
        assert_eq!(w.playing(), 1);
        assert_eq!(w.open_auxiliary("a"), Some(playing));
        w.open_idle("b").unwrap();
        assert_eq!(w.open_idle("c"), None, "every surface taken");
        // The other order: an idle window on a channel is not the window
        // that plays it, so opening that channel opens one that plays.
        let mut w = Workspace::default();
        let idle = w.open_idle("a").unwrap();
        let playing = w.open_auxiliary("a").unwrap();
        assert_ne!(playing, idle);
        assert!(w.on_surface(2).unwrap().playing);
        assert!(!w.on_surface(1).unwrap().playing);
    }
    #[test]
    fn auxiliary_players_reserve_the_main_surface_and_enforce_the_limit() {
        let mut w = Workspace::default();
        let one = w.open_auxiliary("one").unwrap();
        assert!(w.on_surface(0).is_none());
        assert_eq!(w.on_surface(1).unwrap().id, one);
        w.open_auxiliary("two").unwrap();
        w.open_auxiliary("three").unwrap();
        assert_eq!(w.open_auxiliary("four"), None);
        assert_eq!(w.open_auxiliary("one"), Some(one));
    }
    #[test]
    fn browsing_and_returning_preserve_independent_sessions() {
        let mut w = Workspace::default();
        let first = w.open("one").unwrap();
        let second = w.open("two").unwrap();
        let before = w.sessions().to_vec();
        w.browse("three");
        assert_eq!(w.sessions(), before);
        w.return_to_main(first);
        assert!(!w.sessions()[0].separate);
        assert_eq!(w.sessions()[0].id, first);
        assert!(w.sessions()[1].separate);
        assert_eq!(w.open("one"), Some(first));
        w.toggle_pause(second);
        assert!(!w.sessions()[0].paused && w.sessions()[1].paused);
        assert!(w.plays(second));
    }
    #[test]
    fn closing_one_releases_only_its_surface_and_old_actions_cannot_close_a_new_session() {
        let mut w = Workspace::default();
        let first = w.open("one").unwrap();
        let second = w.open("two").unwrap();
        w.close(first);
        let replacement = w.open("three").unwrap();
        assert_ne!(first, replacement);
        w.close(first);
        assert_eq!(w.sessions().len(), 2);
        assert_eq!(w.on_surface(0).unwrap().id, replacement);
        assert_eq!(w.on_surface(1).unwrap().id, second);
    }
}
