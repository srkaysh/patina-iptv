//! Vocabulary for built-in guide listings, independent of source-profile v0.

use super::{COMPATIBILITY_TIMING, KickoffTiming};

/// Which side is listed first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchupOrder {
    AwayFirst,
    HomeFirst,
}

impl MatchupOrder {
    /// Put a left/right pair in canonical away/home order.
    pub fn away_home<T>(self, left: T, right: T) -> [T; 2] {
        match self {
            Self::AwayFirst => [left, right],
            Self::HomeFirst => [right, left],
        }
    }
}

/// The roles, if any, asserted by a folded delimiter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchSeparator {
    pub text: &'static str,
    pub venue_order: Option<MatchupOrder>,
}

/// Name variants specific to a competition.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NameDecorations {
    pub expand_state: bool,
    pub state_suffixes: &'static [&'static str],
    pub club_affixes: &'static [&'static str],
}

impl NameDecorations {
    pub const PLAIN: Self = Self {
        expand_state: false,
        state_suffixes: &[],
        club_affixes: &[],
    };
    pub const COLLEGE_HOCKEY: Self = Self {
        state_suffixes: &[
            "ma", "pa", "ny", "oh", "fl", "ca", "tx", "in", "il", "mn", "wi", "nc", "sc",
        ],
        ..Self::PLAIN
    };
    pub const COLLEGE: Self = Self {
        expand_state: true,
        ..Self::COLLEGE_HOCKEY
    };
    pub const SOCCER: Self = Self {
        club_affixes: &[
            "fc", "cf", "afc", "ac", "sc", "sk", "aif", "fk", "sv", "if", "bk",
        ],
        ..Self::PLAIN
    };
}

/// Built-in listing vocabulary shared across competitions and sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuideGrammar {
    pub separators: &'static [MatchSeparator],
    pub separator_folds: &'static [(&'static str, &'static str)],
    pub prefix_delimiters: &'static [&'static str],
    pub raw_delimiters: &'static [char],
    pub delimiter_words: &'static [&'static str],
    pub explicit_separator_words: &'static [&'static str],
    /// Fallback slot order for exact local pairs. Neutral delimiters assert no venue.
    pub listing_order: MatchupOrder,
    /// Opt in for guide dialects with independently corroborated venue wording.
    pub corroborated_venue: bool,
    pub college_basketball: &'static [&'static str],
    /// Folded guide words that explicitly identify a women's competition.
    pub women_markers: &'static [&'static str],
    /// Provider sports that a bare football label may identify.
    pub football_sports: &'static [&'static str],
    pub sport_categories: &'static [(&'static str, &'static str)],
    pub generic_sports_categories: &'static [&'static str],
    pub live: &'static str,
    pub new: &'static str,
    pub replay_words: &'static [&'static str],
    /// Archive labels that may follow a known programme number.
    pub archive_words: &'static [&'static str],
    /// Standalone programme headings that use paired numbers before an archive label.
    pub numbered_archive_programmes: &'static [&'static str],
    /// Labels that precede a programme number.
    pub programme_number_words: &'static [&'static str],
    pub programme_number_headings: &'static [&'static str],
    /// Guide phrases that introduce or state a result.
    pub result_markers: &'static [&'static str],
    pub result_headings: &'static [&'static str],
    pub result_end_markers: &'static [&'static str],
    /// Programme suffixes that identify a recap after two named scores.
    pub highlight_words: &'static [&'static str],
    /// Outcomes explicit enough to mask without recognizing a team.
    pub programme_outcomes: &'static [&'static str],
    /// Verbs that state a result after a competitor's name.
    pub result_verbs: &'static [&'static str],
    pub result_outcome_phrases: &'static [&'static str],
    /// Additional wording that rules out a first-run cup listing.
    pub cup_result_terms: &'static [&'static str],
    /// Number words and an optional joining word in a spelled-out score.
    pub score_number_words: &'static [&'static str],
    pub score_joiner: &'static str,
    pub studio_words: &'static [&'static str],
    pub studio_phrases: &'static [&'static str],
    pub placeholder_phrases: &'static [&'static str],
    pub placeholder_title: &'static str,
    pub subtitle_replay_words: &'static [&'static str],
    pub subtitle_studio_words: &'static [&'static str],
    pub subtitle_decorations: &'static [&'static str],
    pub subtitle_rank_limit: u8,
    pub qualifier_length: usize,
    pub shifted_station_words: &'static [&'static str],
    pub numbered_shift_marker: &'static str,
}

impl GuideGrammar {
    pub(in crate::sports) fn outcome_terms(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.result_verbs
            .iter()
            .chain(self.result_end_markers)
            .chain(self.result_outcome_phrases)
            .copied()
    }
}

/// Each shipped league uses the existing built-in guide dialect.
pub const COMPATIBILITY_GRAMMAR: GuideGrammar = GuideGrammar {
    separators: &[
        MatchSeparator {
            text: " at ",
            venue_order: Some(MatchupOrder::AwayFirst),
        },
        MatchSeparator {
            text: " versus ",
            venue_order: None,
        },
        MatchSeparator {
            text: " vs ",
            venue_order: None,
        },
        MatchSeparator {
            text: " v ",
            venue_order: None,
        },
        MatchSeparator {
            text: " c ",
            venue_order: None,
        },
    ],
    separator_folds: &[
        ("@", " at "),
        (" - ", " vs "),
        ("–", " vs "),
        ("—", " vs "),
        (" vs. ", " vs "),
        (" v. ", " v "),
        (" c. ", " c "),
    ],
    prefix_delimiters: &[":", " - ", "–", "—"],
    raw_delimiters: &['@', ':', '–', '—'],
    delimiter_words: &["at", "versus", "vs", "vs.", "v", "v.", "c.", "-"],
    explicit_separator_words: &["vs", "vs.", "versus", "v", "v.", "c."],
    listing_order: MatchupOrder::AwayFirst,
    corroborated_venue: false,
    college_basketball: &["ncaab", "ncaa basketball", "college basketball"],
    women_markers: &[
        "women", "womens", "ncaaw", "ncaawb", "wbb", "lady", "ladies", "femenino", "femenina",
        "feminino", "feminina",
    ],
    football_sports: &["football", "soccer"],
    sport_categories: &[
        ("soccer", "soccer"),
        ("association football", "soccer"),
        ("basketball", "basketball"),
        ("baseball", "baseball"),
        ("american football", "football"),
        ("hockey", "hockey"),
        ("ice hockey", "hockey"),
    ],
    generic_sports_categories: &["sports", "sport", "sporting event"],
    live: "live",
    new: "new",
    replay_words: &[
        "replay",
        "repeat",
        "encore",
        "classic",
        "classics",
        "archive",
        "archives",
        "replays",
        "repeats",
        "encores",
        "rebroadcasts",
        "reruns",
        "tape",
        "delayed",
        "rebroadcast",
        "rerun",
    ],
    archive_words: &["classic", "classics", "archive", "archives"],
    numbered_archive_programmes: &["darts", "snooker"],
    programme_number_words: &["episode"],
    programme_number_headings: &["season", "series"],
    result_markers: &["ft", "full time", "result", "results", "final score"],
    result_headings: &["ft", "full time", "score", "final", "result"],
    result_end_markers: &["ft", "full time", "final", "aet", "pens"],
    highlight_words: &["highlight", "highlights"],
    programme_outcomes: &["wins on penalties", "won on penalties", "after extra time"],
    result_verbs: &[
        "wins", "won", "beat", "beats", "defeats", "defeated", "loses", "lost", "draw", "draws",
        "drew",
    ],
    result_outcome_phrases: &["on penalties", "after extra time", "on aggregate"],
    cup_result_terms: &[
        "beaten",
        "beating",
        "defeat",
        "defeating",
        "win",
        "winning",
        "lose",
        "losing",
        "drawn",
        "drawing",
        "knock out",
        "knocks out",
        "knocked out",
        "knocking out",
        "through to",
        "advance",
        "advances",
        "advanced",
        "advancing",
        "nil",
    ],
    score_number_words: &[
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
        "eleven", "twelve",
    ],
    score_joiner: "to",
    studio_words: &[
        "highlight",
        "highlights",
        "pregame",
        "postgame",
        "preview",
        "recap",
        "studio",
        "analysis",
        "countdown",
        "magazine",
        "roundtable",
        "roundup",
        "discussion",
        "review",
        "interview",
        "gameday",
        "news",
        "watchalong",
        "warmup",
    ],
    studio_phrases: &[
        "pre game",
        "post game",
        "pre match",
        "post match",
        "in game",
        "goals show",
        "press conference",
        "watch along",
        "warm up",
    ],
    placeholder_phrases: &[
        "no game",
        "no event",
        "next game",
        "next event",
        "todays event has ended",
        "today s event has ended",
        "signing off",
        "off air",
        "to be announced",
        "no information",
        "no program",
    ],
    placeholder_title: "tba",
    subtitle_replay_words: &["replay", "encore", "rebroadcast", "rerun"],
    subtitle_studio_words: &["highlight", "highlights", "pregame", "postgame", "recap"],
    subtitle_decorations: &[
        "w",
        "f",
        "m",
        "women",
        "men",
        "femenino",
        "femenina",
        "feminino",
        "feminina",
        "masculino",
        "masculina",
        "hd",
        "fhd",
        "uhd",
        "4k",
        "1080p",
        "720p",
    ],
    subtitle_rank_limit: 25,
    qualifier_length: 3,
    shifted_station_words: &["timeshift", "delayed", "encore"],
    numbered_shift_marker: "plus",
};

/// How a competition participates in generic guide labels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuideLeagueScope {
    /// Labels identify just this competition.
    Competition,
    /// This generic label can qualify a competition in the given provider sport.
    Sport(&'static str),
    /// The broad college basketball label needs an independent gender cue.
    CollegeBasketball {
        /// Whether this is the women's competition.
        women: bool,
    },
}

impl GuideLeagueScope {
    /// Provider sport described by a generic guide label.
    pub const fn generic_sport(self) -> Option<&'static str> {
        match self {
            Self::Sport(sport) => Some(sport),
            _ => None,
        }
    }
}

/// Matchup metadata for one league.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchupProfile {
    /// Preferred fixture display order for consumers that opt into display profiles.
    pub display_order: MatchupOrder,
    pub grammar: &'static GuideGrammar,
    pub timing: KickoffTiming,
    /// Folded competition prefixes, in priority order.
    pub prefixes: &'static [&'static str],
    /// Folded labels for rival competitions. These block title prefixes and category cues.
    pub competition_exclusions: &'static [&'static str],
    /// Folded suffixes allowed after the league name on an unnamed guide candidate.
    pub guide_candidate_suffixes: &'static [&'static str],
    /// Offer plausibly matched guide airings that fall short of verification.
    pub allow_named_guide_candidates: bool,
    /// Offer a different verified live channel when playback fails.
    pub verified_failover: bool,
    /// Open the match's live guide search at the fixture start.
    pub anchor_live_guide_at_kickoff: bool,
    /// Show the matchup, search time and Back hint above the match's guide.
    pub show_match_guide_context: bool,
    /// Show the number of possible channels for an unverified match.
    pub show_guide_candidate_count: bool,
    /// Focus guide lookup before unverified channel choices in the match panel.
    pub prefer_guide_for_candidates: bool,
    /// Include the airing start time when quoting an unverified listing.
    pub show_guide_listing_start: bool,
    /// Show both club names on the revealed final score line.
    pub show_named_final_score: bool,
    /// Cup competitions eligible for a guide-only listing for a followed club.
    pub guide_cup_competitions: &'static [&'static str],
    pub names: NameDecorations,
    /// How generic guide labels interact with the competition.
    pub guide_scope: GuideLeagueScope,
    /// Require the competition to be named before using directory-supplied aliases.
    pub scoped_roster_aliases: bool,
    /// Keep schedule-backed events under their established provider event keys.
    pub retain_provider_event: bool,
}

impl MatchupProfile {
    pub const fn compatibility(prefixes: &'static [&'static str]) -> Self {
        Self {
            display_order: MatchupOrder::AwayFirst,
            grammar: &COMPATIBILITY_GRAMMAR,
            timing: COMPATIBILITY_TIMING,
            prefixes,
            competition_exclusions: &[],
            guide_candidate_suffixes: &[],
            allow_named_guide_candidates: false,
            verified_failover: false,
            anchor_live_guide_at_kickoff: false,
            show_match_guide_context: false,
            show_guide_candidate_count: false,
            prefer_guide_for_candidates: false,
            show_guide_listing_start: false,
            show_named_final_score: false,
            guide_cup_competitions: &[],
            names: NameDecorations::PLAIN,
            guide_scope: GuideLeagueScope::Competition,
            scoped_roster_aliases: false,
            retain_provider_event: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::COMPATIBILITY_GRAMMAR;

    #[test]
    fn archive_words_are_also_replay_words() {
        let grammar = &COMPATIBILITY_GRAMMAR;
        for word in grammar.archive_words {
            assert!(grammar.replay_words.contains(word), "{word}");
        }
    }
}
