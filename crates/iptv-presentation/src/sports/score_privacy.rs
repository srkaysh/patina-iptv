//! Score privacy as a table: plain facts in, one answer out.
//!
//! Two questions, asked of different facts, kept apart on purpose:
//! - the *window* question: how much of a score may a label, an announcement or
//!   a list in this window show ([`window_privacy`], [`replay_protected`]);
//! - the *hub* question: what the Sports hub and its game panel show for one
//!   game or one feed ([`event_scores`], [`reveal_offered`], [`feed_names_shown`],
//!   [`preview_caption_generic`]).
//!
//! The app reads the facts in one place per question and applies the answer.
//! Nothing here reads a store, a window or a clock.

use super::Scores;

/// How much of a score a surface may show.
///
/// Sealed: the only way to get one is [`window_privacy`] (the decision). There
/// is no `Default`, no `From` and no public level, so no caller can make up an
/// answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Privacy(Level);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    /// Scores are visible everywhere (the session shows scores and no Sports
    /// replay protects them).
    Visible,
    /// Session scores are hidden outside active Sports playback (protects
    /// history lists).
    HiddenHistory,
    /// Scores are hidden during active Sports playback or a Sports replay
    /// (protects playback labels, announcements and history lists).
    HiddenPlayback,
}

impl Privacy {
    /// Playback labels, announcements and lists hide scores.
    pub fn hides_playback(self) -> bool {
        self.0 == Level::HiddenPlayback
    }

    /// History lists hide scores.
    pub fn hides_history(self) -> bool {
        self.0 != Level::Visible
    }
}

/// Which window asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    /// The main window's first surface.
    Main,
    /// A multiview tile: a surface other than the first. It plays no replay.
    Tile,
    /// A player window. It plays no replay of its own and follows the main
    /// window's (owner, 2026-12-16).
    Player,
}

/// What the app reads for one window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowFacts {
    pub window: Window,
    /// The session choice. `None`: this window has no Sports store, which
    /// hides history.
    pub session: Option<Scores>,
    /// A Sports replay plays on this window's own first surface.
    pub replay_here: bool,
    /// A Sports replay plays in the main window.
    pub replay_on_main: bool,
    /// Sports playback is active (a publication, a pending start, a replay or
    /// a live game on the current channel).
    pub sports_playback: bool,
}

/// Whether a Sports replay protects scores in this window.
pub fn replay_protected(facts: &WindowFacts) -> bool {
    match facts.window {
        Window::Player => facts.replay_on_main,
        Window::Tile => false,
        Window::Main => facts.replay_here,
    }
}

/// The decision for playback labels, announcements and lists in one window.
pub fn window_privacy(facts: &WindowFacts) -> Privacy {
    if replay_protected(facts) {
        return Privacy(Level::HiddenPlayback);
    }
    if facts.session == Some(Scores::Visible) {
        return Privacy(Level::Visible);
    }
    if facts.sports_playback {
        Privacy(Level::HiddenPlayback)
    } else {
        Privacy(Level::HiddenHistory)
    }
}

/// The answer for a surface with no Sports context at all: it hides history,
/// like a window without a Sports store ([`WindowFacts::session`] `None`).
pub fn without_sports_context() -> Privacy {
    window_privacy(&WindowFacts {
        window: Window::Main,
        session: None,
        replay_here: false,
        replay_on_main: false,
        sports_playback: false,
    })
}

/// What the app reads for the Sports hub, once per question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HubFacts {
    /// The session choice.
    pub session: Scores,
    /// The game panel over playback shields a protected replay's results.
    pub hide_playback: bool,
    /// Any Sports replay is playing (it names no game for a feed).
    pub any_replay: bool,
}

/// What the app reads for one game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventFacts {
    /// This game's replay is the one playing.
    pub replayed: bool,
    /// The viewer revealed this game alone.
    pub revealed: bool,
}

/// Whether this game's score shows: every score, or this one alone.
pub fn event_scores(hub: &HubFacts, event: &EventFacts) -> Scores {
    if hub.hide_playback || event.replayed {
        return Scores::Hidden;
    }
    if hub.session == Scores::Visible || event.revealed {
        Scores::Visible
    } else {
        Scores::Hidden
    }
}

/// Whether the game panel offers "Show score" for a live or final game.
pub fn reveal_offered(hub: &HubFacts, event: &EventFacts, has_score: bool) -> bool {
    has_score && hub.session == Scores::Hidden && !hub.hide_playback && !event.replayed
}

/// Whether a feed's free-form channel name shows. A feed names no game, so
/// any replay hides it.
pub fn feed_names_shown(hub: &HubFacts) -> bool {
    hub.session == Scores::Visible && !hub.hide_playback && !hub.any_replay
}

/// Whether the hub's preview caption shows the generic "Current preview".
pub fn preview_caption_generic(hub: &HubFacts) -> bool {
    hub.session == Scores::Hidden || hub.any_replay
}

#[cfg(test)]
mod tests {
    /// The one place a `Privacy` is made: [`window_privacy`] (and
    /// [`without_sports_context`] through it). The sealed type has no other
    /// constructor; this fails if a new site in the module makes one.
    #[test]
    fn only_the_decision_makes_a_privacy() {
        only_the_decision_makes_a_privacy_in(include_str!("score_privacy.rs"));
    }

    /// The check reads the file as checked out: a Windows checkout with
    /// CRLF line endings must be judged the same as an LF one.
    #[test]
    fn the_privacy_check_reads_a_crlf_checkout() {
        let lf = include_str!("score_privacy.rs").replace("\r\n", "\n");
        only_the_decision_makes_a_privacy_in(&lf.replace('\n', "\r\n"));
    }

    fn only_the_decision_makes_a_privacy_in(source: &str) {
        let source = source.replace("\r\n", "\n");
        let shipped = &source[..source.find("#[cfg(test)]").unwrap()];
        let start = shipped.find("pub fn window_privacy").unwrap();
        let end = start + shipped[start..].find("\n}\n").unwrap();
        // Any level named outside the decision, bar the two readers (which
        // compare `self.0`), is a way to make a Privacy: `Self(Level::X)`, a
        // `fn probe() -> Self`, a constant.
        let mut offset = 0;
        for line in shipped.split_inclusive('\n') {
            let at = offset;
            offset += line.len();
            let code = line.split("//").next().unwrap();
            if code.contains("Level::") && !(start..end).contains(&at) && !code.contains("self.0") {
                panic!("a level is named outside window_privacy: {line}");
            }
            for banned in ["Default", "impl From", "impl FromStr"] {
                if !(start..end).contains(&at) {
                    assert!(
                        !code.contains(banned),
                        "`{banned}` is another way to make a Privacy: {line}"
                    );
                }
            }
        }
    }

    use super::*;
    use Scores::{Hidden, Visible};

    fn window(
        window: Window,
        session: Option<Scores>,
        replay_here: bool,
        replay_on_main: bool,
        sports_playback: bool,
    ) -> WindowFacts {
        WindowFacts {
            window,
            session,
            replay_here,
            replay_on_main,
            sports_playback,
        }
    }

    #[test]
    fn a_replay_protects_the_window_it_plays_in_and_every_player_window() {
        let cases = [
            // (window, replay_here, replay_on_main, protected)
            (Window::Main, true, true, true),
            (Window::Main, false, true, false),
            (Window::Main, true, false, true),
            (Window::Tile, true, true, false),
            (Window::Player, false, true, true),
            (Window::Player, true, false, false),
        ];
        for (kind, here, on_main, protected) in cases {
            let facts = window(kind, Some(Visible), here, on_main, false);
            assert_eq!(replay_protected(&facts), protected, "{facts:?}");
            let expected = if protected {
                Privacy(Level::HiddenPlayback)
            } else {
                Privacy(Level::Visible)
            };
            assert_eq!(window_privacy(&facts), expected, "{facts:?}");
        }
    }

    #[test]
    fn hidden_scores_follow_playback_and_a_missing_store_hides_history() {
        for (session, playback, expected) in [
            (Some(Visible), true, Privacy(Level::Visible)),
            (Some(Visible), false, Privacy(Level::Visible)),
            (Some(Hidden), true, Privacy(Level::HiddenPlayback)),
            (Some(Hidden), false, Privacy(Level::HiddenHistory)),
            (None, true, Privacy(Level::HiddenPlayback)),
            (None, false, Privacy(Level::HiddenHistory)),
        ] {
            let facts = window(Window::Main, session, false, false, playback);
            assert_eq!(window_privacy(&facts), expected, "{facts:?}");
        }
    }

    fn hub(session: Scores, hide_playback: bool, any_replay: bool) -> HubFacts {
        HubFacts {
            session,
            hide_playback,
            any_replay,
        }
    }

    #[test]
    fn a_game_shows_unless_playback_shields_it_or_the_session_hides_it_unrevealed() {
        for session in [Visible, Hidden] {
            for hide_playback in [false, true] {
                for replayed in [false, true] {
                    for revealed in [false, true] {
                        let shielded = hide_playback || replayed;
                        let expected = if !shielded && (session == Visible || revealed) {
                            Visible
                        } else {
                            Hidden
                        };
                        let hub = hub(session, hide_playback, replayed);
                        let event = EventFacts { replayed, revealed };
                        assert_eq!(event_scores(&hub, &event), expected, "{hub:?} {event:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_reveal_is_offered_only_for_a_scored_unshielded_game_under_hidden_scores() {
        let plain = EventFacts {
            replayed: false,
            revealed: false,
        };
        assert!(reveal_offered(&hub(Hidden, false, false), &plain, true));
        assert!(!reveal_offered(&hub(Hidden, false, false), &plain, false));
        assert!(!reveal_offered(&hub(Visible, false, false), &plain, true));
        assert!(!reveal_offered(&hub(Hidden, true, false), &plain, true));
        let replayed = EventFacts {
            replayed: true,
            revealed: false,
        };
        assert!(!reveal_offered(&hub(Hidden, false, true), &replayed, true));
    }

    #[test]
    fn a_feed_name_and_the_preview_caption_answer_different_questions() {
        // A feed's name shows only when nothing hides it.
        assert!(feed_names_shown(&hub(Visible, false, false)));
        assert!(!feed_names_shown(&hub(Hidden, false, false)));
        assert!(!feed_names_shown(&hub(Visible, true, false)));
        assert!(!feed_names_shown(&hub(Visible, false, true)));
        // The caption ignores the panel's playback shield: only the session
        // choice and any replay make it generic.
        assert!(!preview_caption_generic(&hub(Visible, false, false)));
        assert!(!preview_caption_generic(&hub(Visible, true, false)));
        assert!(preview_caption_generic(&hub(Hidden, false, false)));
        assert!(preview_caption_generic(&hub(Visible, false, true)));
    }
}
