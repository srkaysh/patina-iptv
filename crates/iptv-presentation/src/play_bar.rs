//! The pointer's play bar over full-screen video (desktop mouse, tablet
//! touch and TV remote): when it shows and when it hides on its own,
//! and where a press on its progress bar seeks to.
//!
//! The mouse moving over the video shows it; a tap (or a click) on the
//! video shows it, and another hides it. It hides once nothing happened
//! for [`HIDE_AFTER_MS`], but not while the mouse rests on it nor while a
//! popup it opened (a chooser, the program details) is open, nor while a
//! screen reader runs: moving from control to control takes a screen
//! reader's user longer than the delay, so the bar stays until the viewer
//! hides it (WCAG 2.2.1). Using one of its controls counts as something
//! happening. Times are milliseconds on the caller's monotonic clock (no
//! clock access here).

pub mod layout;
pub mod strip;

use iptv_core::vod::Kind;

/// What Back from full-screen video has to go back to, as plain values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BackFrom {
    /// A saved recording plays.
    pub recording: bool,
    /// The movie or episode playing returns to its details, in this library.
    pub title: Option<Kind>,
    /// A multiview tile is watched full screen.
    pub tile: bool,
    /// The Sports hub takes the video back.
    pub hub: bool,
}

/// Where Back from full-screen video goes (no prose).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackDestination {
    Recordings,
    Movies,
    Shows,
    Multiview,
    Sports,
    Guide,
}

/// The one order Back follows. The play bar's label names the result and the
/// Back handler goes there.
#[must_use]
pub fn back_destination(from: BackFrom) -> BackDestination {
    match from {
        BackFrom {
            recording: true, ..
        } => BackDestination::Recordings,
        BackFrom {
            title: Some(Kind::Movie),
            ..
        } => BackDestination::Movies,
        BackFrom { title: Some(_), .. } => BackDestination::Shows,
        BackFrom { tile: true, .. } => BackDestination::Multiview,
        BackFrom { hub: true, .. } => BackDestination::Sports,
        _ => BackDestination::Guide,
    }
}

/// How long the bar stays after the last pointer input.
pub const HIDE_AFTER_MS: u64 = 3_000;

/// Stable identities shared by pointer buttons and remote focus. Hosts supply
/// the currently enabled controls; focus never depends on a rendered index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Control {
    Mute,
    Volume,
    Listen,
    More,
    /// Previous channel (Ch−, not last-channel recall).
    PreviousChannel,
    Rewind,
    PlayPause,
    Forward,
    /// Next channel (Ch+).
    NextChannel,
    Record,
    Favorite,
    Tracks,
    Details,
    Picture,
    Channels,
    /// Apple's system AirPlay menu beside Cast on macOS. Only its own
    /// button opens that menu, so it never goes under More.
    AirPlay,
    Cast,
    Multiview,
    /// Another Patina window, on its own guide (desktops with player
    /// windows).
    NewWindow,
    Pip,
    Guide,
    /// The live games strip (Sports), only while a game plays.
    LiveGames,
    Search,
    Fullscreen,
    Timeline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayBar {
    pub shown: bool,
    pub focus: Option<Control>,
    /// The mouse is over the bar: it stays.
    pub hovered: bool,
    /// A popup it opened is open: it stays.
    pub held: bool,
    /// A screen reader runs (TalkBack, VoiceOver): it stays until hidden.
    pub reader: bool,
    idle_ms: u64,
    hide_at_ms: Option<u64>,
    /// A held remote key decides tap or hold at this time: apart from the
    /// idle deadline, so the bar's use meanwhile does not pull it in.
    hold_until_ms: Option<u64>,
}

impl Default for PlayBar {
    fn default() -> Self {
        Self::with_idle_ms(HIDE_AFTER_MS)
    }
}

impl PlayBar {
    /// Creates a hidden bar with a host-selected idle delay.
    pub const fn with_idle_ms(idle_ms: u64) -> Self {
        Self {
            shown: false,
            focus: None,
            hovered: false,
            held: false,
            reader: false,
            idle_ms,
            hide_at_ms: None,
            hold_until_ms: None,
        }
    }

    /// The mouse moved over the video.
    pub fn pointer_moved(&mut self, now_ms: u64) {
        self.shown = true;
        self.focus = None;
        self.restart(now_ms);
    }

    /// A tap or a click on the video (not on the bar): shows the bar, or
    /// hides it when it shows.
    pub fn tapped(&mut self, now_ms: u64) {
        if self.shown {
            self.hide();
        } else {
            self.shown = true;
            self.focus = None;
            self.restart(now_ms);
        }
    }

    /// Explicit remote activation opens the same bar with transport focus.
    pub fn remote(&mut self, now_ms: u64) {
        self.open_on(Control::PlayPause, now_ms);
    }

    /// Opens the bar with the given control focused.
    pub fn open_on(&mut self, control: Control, now_ms: u64) {
        self.shown = true;
        self.hovered = false;
        self.focus = Some(control);
        self.restart(now_ms);
    }

    pub fn focus_control(&mut self, control: Control, now_ms: u64) {
        self.focus = Some(control);
        self.used(now_ms);
    }

    /// Traverse available controls by identity, including after capabilities
    /// change while the bar is visible.
    pub fn move_focus(&mut self, step: isize, enabled: &[Control], now_ms: u64) {
        if enabled.is_empty() {
            return;
        }
        let current = self
            .focus
            .and_then(|c| enabled.iter().position(|v| *v == c))
            .or_else(|| enabled.iter().position(|c| *c == Control::PlayPause))
            .unwrap_or(0);
        let next = (current as isize + step).clamp(0, enabled.len() as isize - 1) as usize;
        self.focus_control(enabled[next], now_ms);
    }

    /// One of the bar's controls was used: it stays a while longer.
    pub fn used(&mut self, now_ms: u64) {
        if self.shown {
            self.restart(now_ms);
        }
    }

    /// The mouse came over the bar (`true`) or left it.
    pub fn hover(&mut self, over: bool, now_ms: u64) {
        self.hovered = over;
        if self.shown {
            self.restart(now_ms);
        }
    }

    /// A popup opened (`true`) or closed over the video: the bar stays
    /// while one is open, and the delay starts again once it closes.
    pub fn hold(&mut self, open: bool, now_ms: u64) {
        self.held = open;
        if self.shown {
            self.restart(now_ms);
        }
    }

    /// A screen reader started (`true`) or stopped: while one runs the bar
    /// stays until the viewer hides it; once it stops the delay starts
    /// again.
    pub fn screen_reader(&mut self, on: bool, now_ms: u64) {
        self.reader = on;
        if self.shown {
            self.restart(now_ms);
        }
    }

    pub fn hide(&mut self) {
        self.shown = false;
        self.focus = None;
        self.hovered = false;
        self.hide_at_ms = None;
        self.hold_until_ms = None;
    }

    /// When it hides unless something happens (for scheduling); `None`
    /// while hidden, while the mouse rests on it, a popup is open or a
    /// screen reader runs. A held key's deadline counts when later than
    /// its own.
    pub fn hide_at_ms(&self) -> Option<u64> {
        if self.hovered || self.held || self.reader {
            None
        } else {
            match (self.hide_at_ms, self.hold_until_ms) {
                (Some(idle), Some(hold)) => Some(idle.max(hold)),
                (idle, hold) => idle.or(hold.filter(|_| self.shown)),
            }
        }
    }

    /// Hides once the deadline passed. Returns whether it hid.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        match self.hide_at_ms() {
            Some(at) if self.shown && now_ms >= at => {
                self.hide();
                true
            }
            _ => false,
        }
    }

    /// A remote key is held and decides tap or hold at `at_ms`: the bar
    /// stays at least until then, so the press finds it on release.
    pub fn keep_until(&mut self, at_ms: u64) {
        if self.shown {
            self.hold_until_ms = Some(at_ms);
        }
    }

    /// The held key's press was decided or dropped: only the bar's own
    /// deadline counts again.
    pub fn release_hold(&mut self) {
        self.hold_until_ms = None;
    }

    /// Whether a held key keeps the bar ([`Self::keep_until`]).
    pub fn holding(&self) -> bool {
        self.hold_until_ms.is_some()
    }

    /// Changes the idle delay (a system's recommended accessibility
    /// timeout, for one). A bar shown now restarts its delay from `now_ms`
    /// with it, so a longer one applies at once.
    pub fn set_idle_ms(&mut self, idle_ms: u64, now_ms: u64) {
        self.idle_ms = idle_ms;
        if self.hide_at_ms.is_some() {
            self.restart(now_ms);
        }
    }

    /// The idle delay.
    pub fn idle_ms(&self) -> u64 {
        self.idle_ms
    }

    fn restart(&mut self, now_ms: u64) {
        self.hide_at_ms = Some(now_ms.saturating_add(self.idle_ms));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_longer_idle_delay_applies_to_the_bar_shown_now() {
        let mut bar = PlayBar::default();
        bar.set_idle_ms(30_000, 0);
        assert_eq!(bar.hide_at_ms(), None, "a hidden bar stays hidden");
        bar.set_idle_ms(HIDE_AFTER_MS, 0);
        bar.remote(0);
        assert_eq!(bar.hide_at_ms(), Some(HIDE_AFTER_MS));
        // The system asks for 30 s while the bar shows, without input.
        bar.set_idle_ms(30_000, 1_000);
        assert_eq!(bar.hide_at_ms(), Some(31_000));
        assert!(!bar.tick(HIDE_AFTER_MS));
    }

    #[test]
    fn a_held_key_keeps_the_bar_until_its_press_is_decided() {
        let mut bar = PlayBar::default();
        bar.keep_until(10_000);
        assert_eq!(bar.hide_at_ms(), None, "a hidden bar stays hidden");
        bar.remote(0);
        bar.keep_until(HIDE_AFTER_MS + 500);
        assert!(!bar.tick(HIDE_AFTER_MS));
        assert!(bar.tick(HIDE_AFTER_MS + 500));
        // Use meanwhile restarts its own timer, not the held key's.
        bar.remote(0);
        bar.keep_until(5_000);
        bar.used(100);
        assert_eq!(bar.hide_at_ms(), Some(5_000));
        bar.release_hold();
        assert!(!bar.holding());
        assert_eq!(bar.hide_at_ms(), Some(100 + HIDE_AFTER_MS));
    }

    #[test]
    fn the_mouse_shows_it_until_it_rests() {
        let mut bar = PlayBar::default();
        assert!(!bar.shown);
        bar.pointer_moved(1_000);
        assert!(bar.shown);
        assert_eq!(bar.hide_at_ms(), Some(1_000 + HIDE_AFTER_MS));
        // Moving again moves the deadline.
        bar.pointer_moved(2_500);
        assert!(!bar.tick(4_000));
        assert!(bar.shown);
        assert!(bar.tick(2_500 + HIDE_AFTER_MS));
        assert!(!bar.shown);
        assert_eq!(bar.hide_at_ms(), None);
    }

    #[test]
    fn it_stays_while_the_mouse_rests_on_it() {
        let mut bar = PlayBar::default();
        bar.pointer_moved(0);
        bar.hover(true, 1_000);
        assert_eq!(bar.hide_at_ms(), None);
        assert!(!bar.tick(60_000));
        assert!(bar.shown);
        // Leaving it starts the delay again.
        bar.hover(false, 60_000);
        assert!(!bar.tick(61_000));
        assert!(bar.tick(60_000 + HIDE_AFTER_MS));
    }

    #[test]
    fn it_stays_while_a_popup_it_opened_is_open() {
        let mut bar = PlayBar::default();
        bar.tapped(0);
        bar.hold(true, 1_000);
        assert_eq!(bar.hide_at_ms(), None);
        assert!(!bar.tick(60_000));
        assert!(bar.shown);
        // The popup closed: hidden after the delay, not at once.
        bar.hold(false, 60_000);
        assert!(!bar.tick(61_000));
        assert!(bar.tick(60_000 + HIDE_AFTER_MS));
        // A popup open while it hides (the remote's) leaves it hidden.
        bar.hold(true, 70_000);
        assert!(!bar.shown);
        // Hiding keeps the hold: it still knows the popup is open.
        bar.tapped(71_000);
        assert_eq!(bar.hide_at_ms(), None);
    }

    #[test]
    fn it_stays_while_a_screen_reader_runs_until_hidden() {
        let mut bar = PlayBar::default();
        bar.screen_reader(true, 0);
        bar.tapped(0);
        assert_eq!(bar.hide_at_ms(), None);
        assert!(!bar.tick(60_000));
        assert!(bar.shown);
        // Another tap (a double tap on the video) still hides it.
        bar.tapped(60_000);
        assert!(!bar.shown);
        // The reader stops: the delay counts again from then.
        bar.tapped(61_000);
        bar.screen_reader(false, 62_000);
        assert!(!bar.tick(62_000 + HIDE_AFTER_MS - 1));
        assert!(bar.tick(62_000 + HIDE_AFTER_MS));
        // Hidden, it still knows the reader runs.
        bar.screen_reader(true, 70_000);
        bar.tapped(71_000);
        assert_eq!(bar.hide_at_ms(), None);
    }

    #[test]
    fn a_tap_toggles_it_and_using_it_keeps_it() {
        let mut bar = PlayBar::default();
        bar.tapped(0);
        assert!(bar.shown);
        bar.used(2_000);
        assert!(!bar.tick(HIDE_AFTER_MS));
        assert!(bar.shown);
        bar.tapped(2_500);
        assert!(!bar.shown);
        // Using a hidden bar does not show it.
        bar.used(3_000);
        assert!(!bar.shown);
        assert_eq!(bar.hide_at_ms(), None);
    }

    #[test]
    fn remote_focus_skips_unavailable_controls_and_recovers_by_identity() {
        use Control::*;
        let mut bar = PlayBar::default();
        bar.remote(0);
        assert_eq!(bar.focus, Some(PlayPause));
        bar.move_focus(1, &[Mute, PlayPause, Favorite, Guide], 100);
        assert_eq!(bar.focus, Some(Favorite));
        // Favorite disappears: recover from transport, not its old index.
        bar.move_focus(1, &[Mute, PlayPause, Picture, Guide], 200);
        assert_eq!(bar.focus, Some(Picture));
        bar.move_focus(-99, &[Mute, PlayPause, Picture, Guide], 300);
        assert_eq!(bar.focus, Some(Mute));
        assert!(!bar.tick(3_299));
        assert!(bar.tick(3_300));
        assert_eq!(bar.focus, None);
    }
}

#[cfg(test)]
mod back_tests {
    use super::{BackDestination as To, BackFrom, Kind, back_destination};

    #[test]
    fn back_goes_to_recordings_then_the_title_the_tile_the_hub_and_the_guide() {
        // Every combination, against the first of these that applies.
        for bits in 0..8 {
            for title in [
                None,
                Some(Kind::Movie),
                Some(Kind::Series),
                Some(Kind::Episode),
            ] {
                let from = BackFrom {
                    recording: bits & 1 != 0,
                    title,
                    tile: bits & 2 != 0,
                    hub: bits & 4 != 0,
                };
                let order = [
                    from.recording.then_some(To::Recordings),
                    title.map(|kind| match kind {
                        Kind::Movie => To::Movies,
                        _ => To::Shows,
                    }),
                    from.tile.then_some(To::Multiview),
                    from.hub.then_some(To::Sports),
                ];
                let to = order.into_iter().flatten().next().unwrap_or(To::Guide);
                assert_eq!(back_destination(from), to, "{from:?}");
            }
        }
    }
}
