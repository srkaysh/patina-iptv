//! A game over full-screen video, as the player shows it: the matchup,
//! where it stands, the channel and how sure Patina is that the channel
//! shows it. Scores never come with it.

use iptv_core::sports::EventKey;

/// How sure Patina is that the channel on screen shows the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sure {
    /// The guide's evidence verifies the airing: "on your channels".
    Verified,
    /// The viewer said so on this TV ("Yes, keep watching").
    Confirmed,
    /// A candidate channel nobody has verified yet.
    Unsure,
}

/// Where the game on screen stands. Scores never come with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameState {
    /// Not started yet.
    Upcoming,
    /// Being played.
    Live,
    /// Over.
    Final,
    /// Long past its slot with no report: not said to be anything.
    Unreported,
    /// Rescheduled without a current playable time.
    Postponed,
    /// Called off.
    Canceled,
}

/// The game on screen over full-screen video, for the info card, the
/// banner and the play bar (the app's games over video).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameOnScreen {
    /// The game.
    pub event: EventKey,
    /// The matchup, "Northport – Lake City".
    pub title: String,
    /// Both team labels for the compact play bar.
    pub matchup: Option<super::MatchupLabels>,
    /// The channel's name or its score-free channel label.
    pub channel: String,
    /// How sure Patina is that the channel shows it.
    pub sure: Sure,
    /// Where the game stands.
    pub state: GameState,
    /// The matchup Right (the previous channel) returns to, after a switch
    /// from another game.
    pub back_to: Option<String>,
    /// The viewer can bring back verification over this unverified airing.
    pub can_verify: bool,
}

/// A tile of the strip's live games section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveGame {
    /// The game.
    pub event: EventKey,
    /// The score-free, localized spoken matchup.
    pub spoken_title: String,
    /// Both team labels for the visible tile.
    pub matchup: Option<super::MatchupLabels>,
    /// Title for events without a complete pair.
    pub title: String,
    /// The channel it plays on (the first verified one, else a candidate).
    pub channel: String,
    /// How sure Patina is that the channel shows it.
    pub sure: Sure,
    /// It is the game on screen.
    pub playing: bool,
    /// One of the viewer's teams plays.
    pub mine: bool,
}

/// The strip's live games section: none while no game is live.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveGames {
    /// The fan's teams first, then by kickoff.
    pub games: Vec<LiveGame>,
    /// Live games no channel of the viewer's lists.
    pub elsewhere: usize,
    /// Wording for the unavailable games, using the shared noun for a mixed slate.
    pub elsewhere_noun: iptv_core::sports::leagues::GameNoun,
}

pub use iptv_core::sports::looks_scored;

#[cfg(test)]
mod tests {
    use super::looks_scored;

    #[test]
    fn keeps_programme_titles_with_clock_and_classic_labels() {
        for title in ["News at 10-30", "News at 9-30", "Darts: 6-4 Classic"] {
            assert!(!looks_scored(title), "{title}");
        }
    }

    #[test]
    fn keeps_numbered_programmes_with_an_archive_word_after_the_pair() {
        for title in [
            "Generated Curling Episode: 6-4 Classic",
            "Season 6–4 Classics",
            "Series 6 — 4 Archive",
            "Generated Curling Episode 6:4 · (Archives)",
        ] {
            assert!(!looks_scored(title), "{title}");
        }
    }

    #[test]
    fn masks_scores_followed_by_replay_words() {
        let unmasked: Vec<_> = [
            "Generated Football 24-17 Replay",
            "2-1 (Replay)",
            "3-2 Delayed",
            "6:4 Rerun",
            "Generated Curling 6 — 4 RERUN",
            "Generated Curling 6:4 · (Replay)",
            "Generated Football 24–17 Repeat",
            "Generated Football 24 — 17 Encore",
            "Generated Football 24-17 Tape",
        ]
        .into_iter()
        .filter(|title| !looks_scored(title))
        .collect();
        assert!(unmasked.is_empty(), "scores exposed in {unmasked:?}");
    }

    #[test]
    fn masks_number_pairs_without_an_immediate_archive_word() {
        for title in [
            "Generated Football 24-17",
            "Generated Football 24-17 Tonight",
            "Generated Football 24-17 Tonight Replay",
            "Classic: Alderwick 3-2 Brackenford",
        ] {
            assert!(looks_scored(title), "{title}");
        }
    }

    #[test]
    fn masks_full_time_results_with_clubs_between_the_scores() {
        for title in [
            "FT: Alderwick 2 Brackenford 1",
            "Full time: Ashwick County 0 Fenbridge United 0",
        ] {
            assert!(looks_scored(title), "{title}");
        }
        assert!(!looks_scored("FT: Which club hosts Week 2?"));
    }

    #[test]
    fn still_masks_football_and_basketball_scores() {
        for title in [
            "Generated Football 24-17",
            "Generated Football Final 17-10",
            "Generated Basketball 112-108",
            "Generated Basketball 98 – 103",
        ] {
            assert!(looks_scored(title), "{title}");
        }
    }

    #[test]
    fn distinguishes_colon_scores_from_clocks() {
        for score in ["2:1", "0:0", "24:17", "2 : 1"] {
            assert!(
                looks_scored(&format!("Generated Sports {score}")),
                "{score}"
            );
        }
        for clock in ["19:30", "9:05", "00:00", "19:30:45"] {
            assert!(
                !looks_scored(&format!("Generated Sports {clock}")),
                "{clock}"
            );
        }
    }

    #[test]
    fn masks_compound_and_explicit_results() {
        for label in [
            "Generated Replay 24-17/2026",
            "Generated Replay 2:1/12-12",
            "Generated Replay 2-1/3-0",
            "Generated Arena Final 17-10",
            "Generated Arena Score: 10-17",
            "Generated Arena Score: 7:10",
        ] {
            assert!(looks_scored(label), "{label}");
        }
    }

    #[test]
    fn preserves_numeric_dates() {
        for date in ["12-12", "2026-12-12", "12-12-2026", "2026-3-12"] {
            assert!(!looks_scored(&format!("Generated Sports {date}")), "{date}");
        }
    }

    #[test]
    fn recognizes_score_separators_with_optional_spaces() {
        for score in ["24-17", "24–17", "24 — 17", "24:17"] {
            assert!(looks_scored(&format!("Local Sports {score}")), "{score}");
        }
        assert!(!looks_scored("Local Sports 24 — After the game"));
    }
}
