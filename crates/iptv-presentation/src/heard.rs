//! Which players have their sound on (#135, #1199): the one owner of that
//! rule, across every player (the main player, each multiview tile, each
//! desktop player window).
//!
//! [`Heard`] holds the set of players whose sound is on, by identity
//! ([`Player`]: the main player, a tile's id or a window's session), so a
//! presentation change (enlarging, reducing, a full-screen detour, a window
//! resized or made compact) never moves a sound. Each player's sound is its
//! own: nothing limits how many are on at once. Four commands change it:
//!
//! - [`Heard::listen_only`] ("Listen to this"): this player is heard alone;
//! - [`Heard::toggle`] (Sound on / Sound off): this player only, the others
//!   stay as they are;
//! - [`Heard::follow`]: a focus move landing on a player ("Sound follows the
//!   selected tile") is a Listen to this on it;
//! - [`Heard::gone`] (a tile removed, a window closed or stopped): when the
//!   last sound that was on goes with it, the sound goes back to the player
//!   heard before it that is still there, else to the caller's fallback
//!   (the main player). A sound the viewer turned off stays off.
//!
//! It also keeps the players whose sound Listen to this switched off, most
//! recent last, for that handback. Views, the interruption handling and the
//! per-surface mute only ask this owner. When a multiview session ends, the
//! tile that carries on as the main player keeps its own sound (on only if no
//! window has sound); the other tiles' sounds go with the session. Nothing
//! here plays anything: the caller mutes every player not on.

use crate::playback_windows::SessionId;

/// A player, by identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Player {
    /// The full-screen player, while no multiview session exists.
    Main,
    /// A multiview tile, by its id (`Tile::id`).
    Tile(u32),
    /// A desktop player window, by its session.
    Window(SessionId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heard<K> {
    /// The players whose sound is on.
    on: Vec<K>,
    /// Players switched off by a Listen to this elsewhere, most recent
    /// last; never one that is on, no duplicates.
    before: Vec<K>,
    /// Players the viewer turned off themselves (Sound off, Mute) and not
    /// on since: a sound handed back never goes to one of these.
    off: Vec<K>,
    /// How many Listen to this changed something, so a caller can tell
    /// that another player took the sound since it last looked.
    listens: u32,
}

impl<K: Copy + PartialEq> Heard<K> {
    /// Only `first` has its sound on, nothing was before.
    pub fn new(first: K) -> Self {
        Heard {
            on: vec![first],
            before: Vec::new(),
            off: Vec::new(),
            listens: 0,
        }
    }

    /// Whether `player`'s sound is on.
    pub fn is_on(&self, player: K) -> bool {
        self.on.contains(&player)
    }

    /// How many times a Listen to this took the sound from another player.
    pub fn listens(&self) -> u32 {
        self.listens
    }

    /// The players whose sound is on.
    pub fn on(&self) -> &[K] {
        &self.on
    }

    /// Whether any player other than `player` has its sound on.
    pub fn others_on(&self, player: K) -> bool {
        self.on.iter().any(|p| *p != player)
    }

    /// Whether `player` is the only one with its sound on.
    pub fn alone(&self, player: K) -> bool {
        self.on == [player]
    }

    /// "Listen to this": `player` is heard alone from now on; the ones
    /// heard until now are remembered. Whether anything changed.
    pub fn listen_only(&mut self, player: K) -> bool {
        if self.alone(player) {
            return false;
        }
        self.listens = self.listens.wrapping_add(1);
        self.before.retain(|b| *b != player);
        self.off.retain(|o| *o != player);
        for gone in std::mem::replace(&mut self.on, vec![player]) {
            if gone != player {
                self.before.retain(|b| *b != gone);
                self.before.push(gone);
            }
        }
        true
    }

    /// A focus move landed on `player` with the sound following the focus:
    /// a Listen to this on it. Whether anything changed.
    pub fn follow(&mut self, player: K) -> bool {
        self.listen_only(player)
    }

    /// Sound on / Sound off on `player` alone. Whether it is on now.
    pub fn toggle(&mut self, player: K) -> bool {
        let now = !self.is_on(player);
        self.set_on(player, now);
        now
    }

    /// Turns `player`'s sound on or off, the others' unchanged.
    pub fn set_on(&mut self, player: K, on: bool) {
        self.before.retain(|b| *b != player);
        self.off.retain(|o| *o != player);
        if on {
            if !self.is_on(player) {
                self.on.push(player);
            }
        } else {
            self.on.retain(|p| *p != player);
            self.off.push(player);
        }
    }

    /// `player` went away (a tile removed, a window closed or stopped).
    /// When its sound was the last one on, the sound goes back to the most
    /// recent player heard before it for which `present` holds, else to
    /// `fallback`; other sounds stay as they were, and a sound the viewer
    /// turned off stays off.
    pub fn gone(&mut self, player: K, fallback: K, present: impl Fn(K) -> bool) {
        self.before.retain(|b| *b != player);
        self.off.retain(|o| *o != player);
        let was_on = self.is_on(player);
        self.on.retain(|p| *p != player);
        if !was_on || !self.on.is_empty() {
            return;
        }
        let back = loop {
            match self.before.pop() {
                Some(previous) if present(previous) => break previous,
                Some(_) => {}
                None if self.off.contains(&fallback) => return,
                None => break fallback,
            }
        };
        self.on.push(back);
        self.before.retain(|b| *b != back);
    }

    /// A step was undone (a tile added with the sound following it, then
    /// refused): every player that was on in `earlier` and for which
    /// `present` holds is on again, unless the viewer turned it off since.
    pub fn restore(&mut self, earlier: &Heard<K>, present: impl Fn(K) -> bool) {
        for p in earlier.on() {
            if !self.is_on(*p) && !self.off.contains(p) && present(*p) {
                self.before.retain(|b| b != p);
                self.on.push(*p);
            }
        }
    }

    /// `from` is `to` from now on (the main player becoming the first tile
    /// of a multiview session, and back): its sound state moves with it.
    pub fn rekey(&mut self, from: K, to: K) {
        if from == to {
            return;
        }
        let was_on = self.is_on(from);
        let was_off = self.off.contains(&from);
        self.on.retain(|p| *p != from && *p != to);
        self.before.retain(|b| *b != from && *b != to);
        self.off.retain(|o| *o != from && *o != to);
        if was_on {
            self.on.push(to);
        }
        if was_off {
            self.off.push(to);
        }
    }
}

impl Heard<Player> {
    /// A multiview session opened on the main player: the main player is
    /// the session's tile `first` from now on, its sound as it was.
    pub fn session_opened(&mut self, first: u32) {
        self.rekey(Player::Main, Player::Tile(first));
    }

    /// The multiview session ended and its tile `survivor` plays on as the
    /// main player. The tiles' sounds go with the session, and the main
    /// player keeps the survivor's own: on when the survivor's sound was on
    /// and no desktop window has sound, off when it was off, whatever the
    /// other tiles' sounds were. With no surviving tile (every channel left
    /// the guide), the main player is on when any tile was.
    pub fn session_closed(&mut self, survivor: Option<u32>) {
        let window_on = self.on.iter().any(|p| matches!(p, Player::Window(_)));
        let survivor = survivor.or_else(|| {
            self.on.iter().find_map(|p| match p {
                Player::Tile(id) => Some(*id),
                _ => None,
            })
        });
        if let Some(id) = survivor {
            self.rekey(Player::Tile(id), Player::Main);
        }
        let keep = |p: &Player| !matches!(p, Player::Tile(_));
        self.on.retain(keep);
        self.before.retain(keep);
        self.off.retain(keep);
        if window_on {
            self.on.retain(|p| *p != Player::Main);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listening_moves_the_sound_and_remembers_where_it_was() {
        let mut h = Heard::new(0);
        assert!(!h.listen_only(0), "the heard one again changes nothing");
        assert!(h.listen_only(2));
        assert!(h.listen_only(3));
        assert_eq!(h.on(), [3]);
        // Removing one heard before only forgets it.
        h.gone(2, 0, |_| true);
        assert_eq!(h.on(), [3]);
        // The heard one gone: back to the one before it (2 is forgotten).
        h.gone(3, 9, |_| true);
        assert_eq!(h.on(), [0]);
    }

    #[test]
    fn the_heard_one_gone_falls_back_past_players_no_longer_there() {
        let mut h = Heard::new(1);
        h.listen_only(2);
        h.listen_only(3);
        // 2 went without being reported: skipped, then the fallback.
        h.gone(3, 7, |k| k != 2 && k != 1);
        assert_eq!(h.on(), [7]);
        let mut h = Heard::new(1);
        h.listen_only(2);
        h.listen_only(1);
        h.listen_only(2);
        h.gone(2, 7, |_| true);
        assert_eq!(h.on(), [1], "no duplicate history");
        h.gone(1, 7, |_| true);
        assert_eq!(h.on(), [7]);
    }

    #[test]
    fn toggling_touches_one_player_and_listen_only_switches_the_rest_off() {
        let mut h = Heard::new(0);
        assert!(h.toggle(1), "the second player's sound on");
        assert!(h.toggle(2));
        assert_eq!(h.on(), [0, 1, 2], "no limit, the others unchanged");
        assert!(!h.toggle(0), "off again");
        assert_eq!((h.is_on(0), h.is_on(1), h.is_on(2)), (false, true, true));
        assert!(h.others_on(1) && !h.alone(1));
        assert!(h.listen_only(2));
        assert_eq!(h.on(), [2]);
        assert!(h.alone(2) && !h.others_on(2));
        assert!(!h.listen_only(2), "nothing to change");
        // The last sound off leaves silence: nothing takes it over.
        assert!(!h.toggle(2));
        assert!(h.on().is_empty());
    }

    #[test]
    fn follow_is_listen_only_on_the_player_the_focus_lands_on() {
        let mut h = Heard::new(0);
        h.toggle(1);
        assert!(h.follow(2));
        assert_eq!(h.on(), [2]);
        assert!(!h.follow(2), "a focus that stays takes nothing");
    }

    #[test]
    fn a_player_gone_keeps_the_other_sounds_and_hands_back_only_the_last() {
        let mut h = Heard::new(0);
        h.toggle(1);
        h.toggle(2);
        h.gone(1, 9, |_| true);
        assert_eq!(h.on(), [0, 2], "others on stay on");
        h.gone(0, 9, |_| true);
        h.gone(2, 9, |_| true);
        assert_eq!(h.on(), [9], "the last one gone: the fallback");
        // A player that was never on moves nothing when it goes.
        let mut h = Heard::new(0);
        h.toggle(1);
        h.toggle(0);
        h.gone(2, 9, |_| true);
        assert_eq!(h.on(), [1]);
        // A sound the viewer turned off is not handed back.
        let mut h = Heard::new(0);
        h.listen_only(1);
        h.toggle(1);
        assert!(h.on().is_empty());
        h.gone(1, 9, |_| true);
        assert!(
            h.on().is_empty(),
            "turned off by the viewer, not handed back"
        );
    }

    #[test]
    fn a_player_the_viewer_turned_off_is_never_handed_the_sound() {
        // A (0) turned off, B (1) on, B removed: A stays off.
        let mut h = Heard::new(0);
        h.toggle(0);
        h.toggle(1);
        h.gone(1, 0, |_| true);
        assert!(h.on().is_empty(), "the fallback was turned off");
        // Turned on again, it is a fallback again.
        let mut h = Heard::new(0);
        h.toggle(0);
        h.toggle(0);
        h.listen_only(1);
        h.gone(1, 0, |_| true);
        assert_eq!(h.on(), [0]);
        // The one heard before still comes back.
        let mut h = Heard::new(5);
        h.toggle(5);
        h.toggle(5);
        h.listen_only(1);
        h.gone(1, 9, |_| true);
        assert_eq!(h.on(), [5], "back to the one heard before");
        // A fallback never turned off still gets the sound.
        let mut h = Heard::new(0);
        h.toggle(0);
        h.toggle(0);
        h.toggle(1);
        h.toggle(0);
        h.gone(0, 9, |_| true);
        assert_eq!(h.on(), [1]);
        // Its identity moves with it (the main player becoming a tile).
        let mut h = Heard::new(0);
        h.toggle(0);
        h.toggle(1);
        h.rekey(0, 7);
        h.gone(1, 7, |_| true);
        assert!(h.on().is_empty(), "still off under its new identity");
    }

    #[test]
    fn rekey_moves_a_players_state_to_its_new_identity() {
        let mut h = Heard::new(0);
        h.toggle(1);
        h.rekey(0, 5);
        assert_eq!(h.on(), [1, 5]);
        h.rekey(7, 8);
        assert_eq!(h.on(), [1, 5], "an absent player stays absent");
        h.toggle(5);
        h.rekey(5, 6);
        assert_eq!(h.on(), [1], "off stays off");
    }

    #[test]
    fn a_session_hands_the_main_players_sound_to_its_first_tile_and_back() {
        let mut h = Heard::new(Player::Main);
        h.session_opened(0);
        assert_eq!(h.on(), [Player::Tile(0)]);
        // The surviving tile keeps its own sound: on, so the main player is.
        h.toggle(Player::Tile(1));
        h.session_closed(Some(0));
        assert_eq!(h.on(), [Player::Main]);
        // The viewer turned the survivor off: the main player is off too.
        let mut h = Heard::new(Player::Main);
        h.session_opened(0);
        h.toggle(Player::Tile(0));
        h.session_closed(Some(0));
        assert!(h.on().is_empty());
        // The main player's own state moves in and out of a session.
        let mut h = Heard::new(Player::Main);
        h.toggle(Player::Main);
        h.session_opened(0);
        assert!(h.on().is_empty(), "off stays off");
    }

    #[test]
    fn the_surviving_tile_keeps_its_own_sound_when_the_session_closes() {
        // A silent survivor, another tile on: the main player stays off.
        let mut h = Heard::new(Player::Main);
        h.session_opened(0);
        h.toggle(Player::Tile(1));
        h.toggle(Player::Tile(0));
        h.session_closed(Some(0));
        assert!(h.on().is_empty(), "a silent survivor stays silent");
        // A survivor on (another tile off): the main player is on.
        let mut h = Heard::new(Player::Main);
        h.session_opened(0);
        h.toggle(Player::Tile(2));
        h.toggle(Player::Tile(2));
        h.session_closed(Some(0));
        assert_eq!(h.on(), [Player::Main]);
        // A survivor that is not the first tile counts by its own id.
        let mut h = Heard::new(Player::Main);
        h.session_opened(0);
        h.toggle(Player::Tile(2));
        h.session_closed(Some(2));
        assert_eq!(h.on(), [Player::Main]);
        // A window with sound keeps it alone, the survivor on or not.
        let window = Player::Window(SessionId(1));
        let mut h = Heard::new(Player::Main);
        h.session_opened(0);
        h.toggle(window);
        h.toggle(Player::Tile(2));
        h.session_closed(Some(0));
        assert_eq!(h.on(), [window]);
        // No surviving tile: the main player is on when any tile was.
        let mut h = Heard::new(Player::Main);
        h.session_opened(0);
        h.toggle(Player::Tile(0));
        h.toggle(Player::Tile(4));
        h.session_closed(None);
        assert_eq!(h.on(), [Player::Main]);
        let mut h = Heard::new(Player::Main);
        h.session_opened(0);
        h.toggle(Player::Tile(0));
        h.session_closed(None);
        assert!(h.on().is_empty());
    }
}
