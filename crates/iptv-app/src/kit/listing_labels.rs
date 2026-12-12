//! Guide labels at the app's current language.

use std::{collections::BTreeSet, rc::Rc};

use iptv_core::guide::{GroupName, Listing, Schedule};
use iptv_core::sports::Event;
use iptv_presentation::lists::Entry;
use iptv_presentation::sports::{Scores, looks_scored};
use iptv_runtime::sports::participant_roster_names;
use nsh_core::prelude::{Memo, computed, provide_context, use_context};

pub fn listing(listing: Option<Listing>) -> String {
    iptv_presentation::listings::listing_text(listing, crate::kit::i18n::language())
}

/// `name` after its channel `number`, or alone while channel numbers are
/// hidden (`guide.show_channel_numbers`): the lines that name a channel
/// over the video, in the channel list and in the choosers.
pub(crate) fn numbered(number: Option<u32>, name: &str) -> String {
    number.map_or_else(|| name.to_owned(), |number| format!("{number}  {name}"))
}

/// Uses the Sports playback label when the guide name carries a score.
pub(crate) fn playback_channel(
    number: Option<u32>,
    name: &str,
    game_channel: Option<&str>,
) -> String {
    match game_channel {
        Some(label) if looks_scored(name) => label.to_owned(),
        _ => numbered(number, name),
    }
}

pub(crate) fn channel_with_score_privacy(name: &str, number: Option<u32>, protect: bool) -> String {
    if protect && looks_scored(name) {
        crate::kit::sports_words::score_safe_channel(name, || number)
    } else {
        numbered(number, name)
    }
}

pub(crate) fn listing_with_score_privacy(value: Option<Listing>, protect: bool) -> String {
    listing(if protect {
        score_safe_listing(value)
    } else {
        value
    })
}

pub(crate) fn score_safe_listing(listing: Option<Listing>) -> Option<Listing> {
    listing.filter(|item| !listing_looks_scored(item))
}

fn listing_looks_scored(listing: &Listing) -> bool {
    match listing {
        Listing::Title(title) | Listing::Live(title) => programme_title_looks_scored(title),
        Listing::Gap | Listing::Loading => false,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProgrammeTeams(BTreeSet<Vec<String>>);

impl ProgrammeTeams {
    pub(crate) fn from_events(events: &[Event]) -> Self {
        Self(
            events
                .iter()
                .flat_map(|event| {
                    event.participants.iter().flat_map(|team| {
                        let display_names = std::iter::once(team.name.as_str())
                            .chain(team.short_name.as_deref())
                            .map(iptv_search::tokens);
                        let roster_names =
                            participant_roster_names(&event.league, team).map(iptv_search::tokens);
                        display_names.chain(roster_names)
                    })
                })
                .filter(|name| !name.is_empty())
                .collect(),
        )
    }

    pub(crate) fn hides(&self, title: &str) -> bool {
        iptv_core::sports::programme_title_looks_scored(title, || {
            let words = iptv_search::tokens(title);
            self.0
                .iter()
                .any(|name| words.windows(name.len()).any(|phrase| phrase == name))
        })
    }
}

#[derive(Clone)]
struct SportsScores {
    scores: Memo<Scores>,
    hides_title: Rc<dyn Fn(&str) -> bool>,
}

pub(crate) fn provide_sports_scores(
    scores: impl Fn() -> Scores + 'static,
    hides_title: impl Fn(&str) -> bool + 'static,
) {
    provide_context(SportsScores {
        scores: computed(scores),
        hides_title: Rc::new(hides_title),
    });
}

pub(crate) fn programme_title_looks_scored(title: &str) -> bool {
    match use_context::<SportsScores>() {
        Some(context) => (context.hides_title)(title),
        None => iptv_core::sports::programme_title_looks_scored(title, || false),
    }
}

fn sports_scores_hidden() -> bool {
    use_context::<SportsScores>().is_none_or(|context| context.scores.get() == Scores::Hidden)
}

/// Use the guide row's unnumbered channel label in menus opened from history.
pub(crate) fn history_channel(name: String, in_history: bool) -> String {
    if in_history
        && sports_scores_hidden()
        && let Some(label) = crate::kit::sports_words::history_channel_label(&name, || None)
    {
        return label;
    }
    name
}

/// A guide listing can appear in Recently watched long after the tune that put it there.
pub(crate) fn history_title(title: String, in_history: bool) -> String {
    if in_history && !sports_next_visible(&title) {
        String::new()
    } else {
        title
    }
}

/// Applies the current Sports score preference to a programme title.
pub(crate) fn sports_next_visible(title: &str) -> bool {
    !sports_scores_hidden() || !programme_title_looks_scored(title)
}

/// Safe fallbacks for a replay entered from Sports.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ReplayLabels {
    pub(crate) title: String,
    pub(crate) channel: String,
    pub(crate) league: Option<iptv_core::sports::LeagueKey>,
    pub(crate) fixture_replay: Option<FixtureReplayStart>,
    pub(crate) verification_hint: Option<iptv_core::sports::leagues::GameNoun>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FixtureReplayStart {
    Kickoff,
    Programme,
}

impl ReplayLabels {
    pub(crate) fn listing(&self, programme: Option<Listing>) -> String {
        if programme.as_ref().is_some_and(listing_looks_scored) {
            self.title.clone()
        } else {
            listing(programme)
        }
    }
}

pub fn group(name: GroupName) -> String {
    crate::kit::i18n::group_label(name)
}

/// Localize built-in lists by identity; provider group names are opaque.
pub fn entry_name(entry: usize, catalog: &dyn Schedule) -> String {
    group(iptv_presentation::lists::entry_name(entry, catalog))
}

/// Expansion state of a playlist heading in a combined guide.
pub(crate) fn playlist_expanded(entry: usize, schedule: &dyn Schedule) -> Option<bool> {
    match Entry::at(entry) {
        Entry::Group(group) if schedule.group_is_playlist(group) => {
            Some(!schedule.group_is_collapsed(group))
        }
        _ => None,
    }
}

/// The disclosure triangle of a playlist heading: ▶ folded, ▼ open.
pub(crate) fn playlist_arrow(expanded: Option<bool>) -> &'static str {
    match expanded {
        Some(false) => "▶",
        Some(true) => "▼",
        None => "",
    }
}

pub(crate) fn browser_entry_name(entry: usize, schedule: &dyn Schedule) -> String {
    let name = entry_name(entry, schedule);
    if let Entry::Group(group) = Entry::at(entry)
        && schedule.group_depth(group) > 0
    {
        return format!("    {name}");
    }
    name
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_hidden_number_leaves_the_name_alone() {
        assert_eq!(
            super::numbered(Some(12), "Generated News"),
            "12  Generated News"
        );
        assert_eq!(super::numbered(None, "Generated News"), "Generated News");
    }
}
