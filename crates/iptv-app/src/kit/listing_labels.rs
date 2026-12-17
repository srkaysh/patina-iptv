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

/// Score-privacy decision owned by `iptv_presentation::sports::score_privacy`
/// (sealed there: only `window_privacy` makes one).
pub(crate) use iptv_presentation::sports::score_privacy::Privacy as ScorePrivacy;

/// What the kit adds to the decision: whether a programme title may show.
pub(crate) trait PlaybackTitle {
    fn playback_title_visible(self, title: &str) -> bool;
}

impl PlaybackTitle for ScorePrivacy {
    fn playback_title_visible(self, title: &str) -> bool {
        !self.hides_playback() || !programme_title_looks_scored(title)
    }
}

/// Uses the Sports playback label when score privacy hides a scored guide name.
pub(crate) fn playback_channel(
    number: Option<u32>,
    name: &str,
    game_channel: Option<&str>,
    privacy: ScorePrivacy,
) -> String {
    if privacy.hides_playback() {
        if let Some(label) = game_channel
            && looks_scored(name)
        {
            return label.to_owned();
        }
        return channel_label(name, number, privacy);
    }
    numbered(number, name)
}

pub(crate) fn channel_label(name: &str, number: Option<u32>, privacy: ScorePrivacy) -> String {
    if privacy.hides_playback() && looks_scored(name) {
        crate::kit::sports_words::score_safe_channel(name, || number)
    } else {
        numbered(number, name)
    }
}

/// The play bar's compact channel name beside its number: blank rather
/// than a scored provider name whenever scores are hidden.
pub(crate) fn compact_channel_name(name: String, privacy: ScorePrivacy) -> String {
    if privacy.hides_history() && looks_scored(&name) {
        String::new()
    } else {
        name
    }
}

/// The title of the programme after the current one, over playback.
///
/// `strict` asks for a real title that `follows` the current programme: the
/// play bar always, and the channel card while a game or a Sports replay is
/// on screen. Protected playback is always strict and drops a scored title.
/// Otherwise the plain listing text shows, gaps included.
pub(crate) fn next_title(
    listing: Option<Listing>,
    follows: bool,
    strict: bool,
    privacy: ScorePrivacy,
) -> Option<String> {
    if !strict && !privacy.hides_playback() {
        return Some(self::listing(listing));
    }
    match listing {
        Some(Listing::Title(title) | Listing::Live(title))
            if follows && !title.trim().is_empty() && privacy.playback_title_visible(&title) =>
        {
            Some(title)
        }
        _ => None,
    }
}

/// A Recently Watched row's listing: a scored title becomes a gap while
/// history is protected.
pub(crate) fn history_listing(listing: Option<Listing>, privacy: ScorePrivacy) -> Option<Listing> {
    if listing.is_some() && privacy.hides_history() {
        score_safe_listing(listing).or(Some(Listing::Gap))
    } else {
        listing
    }
}

pub(crate) fn history_channel_label(
    name: &str,
    number: Option<u32>,
    privacy: ScorePrivacy,
) -> Option<String> {
    privacy
        .hides_history()
        .then(|| crate::kit::sports_words::history_channel_label(name, || number))
        .flatten()
}

pub(crate) fn list_channel_label(
    name: &str,
    number: Option<u32>,
    in_history: bool,
    privacy: ScorePrivacy,
) -> String {
    if in_history && let Some(label) = history_channel_label(name, number, privacy) {
        return label;
    }
    channel_label(name, number, privacy)
}

pub(crate) fn listing_with_privacy(
    value: Option<Listing>,
    in_history: bool,
    privacy: ScorePrivacy,
) -> String {
    let protect = privacy.hides_playback() || (in_history && privacy.hides_history());
    listing(if protect {
        score_safe_listing(value)
    } else {
        value
    })
}

fn score_safe_listing(listing: Option<Listing>) -> Option<Listing> {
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
    scores_for: Rc<dyn Fn(&iptv_core::sports::EventKey) -> Scores>,
    privacy: Memo<ScorePrivacy>,
    hides_title: Rc<dyn Fn(&str) -> bool>,
}

pub(crate) fn provide_sports_scores(
    scores_for: impl Fn(&iptv_core::sports::EventKey) -> Scores + 'static,
    privacy: impl Fn() -> ScorePrivacy + 'static,
    hides_title: impl Fn(&str) -> bool + 'static,
) {
    provide_context(SportsScores {
        scores_for: Rc::new(scores_for),
        privacy: computed(privacy),
        hides_title: Rc::new(hides_title),
    });
}

/// Inherit the same listing classifier, with this window's playback policy.
pub(crate) fn provide_window_privacy(privacy: impl Fn() -> ScorePrivacy + 'static) {
    if let Some(context) = use_context::<SportsScores>() {
        provide_context(SportsScores {
            privacy: computed(privacy),
            ..context
        });
    }
}

pub(crate) fn programme_title_looks_scored(title: &str) -> bool {
    match use_context::<SportsScores>() {
        Some(context) => (context.hides_title)(title),
        None => iptv_core::sports::programme_title_looks_scored(title, || false),
    }
}

fn score_privacy() -> ScorePrivacy {
    use_context::<SportsScores>().map_or_else(
        iptv_presentation::sports::score_privacy::without_sports_context,
        |context| context.privacy.get(),
    )
}

/// Search follows the session, except that the game a Sports replay is
/// playing keeps its score hidden even when the replay continues in preview.
pub(crate) fn sports_scores_for(event: &iptv_core::sports::EventKey) -> Scores {
    use_context::<SportsScores>().map_or(Scores::Hidden, |context| (context.scores_for)(event))
}

/// Use the guide row's unnumbered channel label in menus opened from history.
pub(crate) fn history_channel(name: String, in_history: bool) -> String {
    if in_history && let Some(label) = history_channel_label(&name, None, score_privacy()) {
        return label;
    }
    name
}

/// A guide listing can appear in Recently watched long after the tune that put it there.
pub(crate) fn history_title(title: String, in_history: bool) -> String {
    if in_history && score_privacy().hides_history() && programme_title_looks_scored(&title) {
        String::new()
    } else {
        title
    }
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
    /// The three answers, made the only way callers can: asking the decision.
    mod levels {
        use super::ScorePrivacy;
        use iptv_presentation::sports::{
            Scores,
            score_privacy::{Window, WindowFacts, window_privacy},
        };

        fn ask(session: Option<Scores>, replay_here: bool) -> ScorePrivacy {
            window_privacy(&WindowFacts {
                window: Window::Main,
                session,
                replay_here,
                replay_on_main: replay_here,
                sports_playback: false,
            })
        }
        pub(super) fn visible() -> ScorePrivacy {
            ask(Some(Scores::Visible), false)
        }
        pub(super) fn hidden_history() -> ScorePrivacy {
            ask(Some(Scores::Hidden), false)
        }
        pub(super) fn hidden_playback() -> ScorePrivacy {
            ask(Some(Scores::Visible), true)
        }
    }

    use super::*;

    const SCORED: &str = "Local Sports 24-17";
    const PLAIN: &str = "Generated Evening News";

    fn title(text: &str) -> Option<Listing> {
        Some(Listing::Title(text.to_owned()))
    }

    /// Runs `check` where the scored-title test reads the window's Sports
    /// state, as it does in the app.
    fn with_sports_scores(check: impl FnOnce()) {
        use nsh_core::element::{Runtime, create_root};
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (root, ()) = create_root(|| {
            provide_sports_scores(|_| Scores::Visible, levels::visible, |name| name == SCORED);
            check();
        });
        root.dispose();
    }

    #[test]
    fn the_compact_play_bar_name_is_blank_whenever_scores_are_hidden() {
        with_sports_scores(|| {
            assert_eq!(
                compact_channel_name(SCORED.into(), levels::visible()),
                SCORED
            );
            for privacy in [levels::hidden_history(), levels::hidden_playback()] {
                assert!(compact_channel_name(SCORED.into(), privacy).is_empty());
            }
            for privacy in [
                levels::visible(),
                levels::hidden_history(),
                levels::hidden_playback(),
            ] {
                assert_eq!(compact_channel_name(PLAIN.into(), privacy), PLAIN);
            }
        });
    }

    #[test]
    fn the_next_title_is_strict_for_sports_and_protected_playback() {
        with_sports_scores(|| {
            let (visible, hidden_history, hidden_playback) = (
                levels::visible(),
                levels::hidden_history(),
                levels::hidden_playback(),
            );
            // Plain playback shows the listing text as it is, gaps included.
            for privacy in [visible, hidden_history] {
                assert_eq!(
                    next_title(title(SCORED), false, false, privacy).as_deref(),
                    Some(SCORED)
                );
                assert_eq!(
                    next_title(Some(Listing::Gap), true, false, privacy),
                    Some(listing(Some(Listing::Gap)))
                );
            }
            // A game or replay on screen asks for a real title that follows.
            assert_eq!(
                next_title(title(SCORED), true, true, visible).as_deref(),
                Some(SCORED)
            );
            assert_eq!(next_title(title(PLAIN), false, true, visible), None);
            assert_eq!(next_title(Some(Listing::Gap), true, true, visible), None);
            assert_eq!(next_title(title("  "), true, true, visible), None);
            // Protected playback is strict on its own and drops a scored title.
            for strict in [false, true] {
                assert_eq!(
                    next_title(title(SCORED), true, strict, hidden_playback),
                    None
                );
                assert_eq!(
                    next_title(title(PLAIN), true, strict, hidden_playback).as_deref(),
                    Some(PLAIN)
                );
                assert_eq!(
                    next_title(title(PLAIN), false, strict, hidden_playback),
                    None
                );
            }
        });
    }

    /// A current airing reads as `Listing::Live`, a title the guide marks
    /// live: the Next preview shows it as it shows a plain title.
    #[test]
    fn the_next_title_reads_a_live_listing_as_it_reads_a_title() {
        with_sports_scores(|| {
            let (visible, hidden_playback) = (levels::visible(), levels::hidden_playback());
            let live = |text: &str| Some(Listing::Live(text.to_owned()));
            for strict in [false, true] {
                assert_eq!(
                    next_title(live(PLAIN), true, strict, visible).as_deref(),
                    Some(PLAIN),
                    "strict: {strict}"
                );
                assert_eq!(
                    next_title(live(PLAIN), true, strict, hidden_playback).as_deref(),
                    Some(PLAIN),
                    "strict: {strict}, protected"
                );
            }
            // The same rules as a title: it must follow, carry text, and
            // not give a score away while playback is protected.
            assert_eq!(next_title(live(PLAIN), false, true, visible), None);
            assert_eq!(next_title(live("  "), true, true, visible), None);
            assert_eq!(next_title(live(SCORED), true, true, hidden_playback), None);
        });
    }

    #[test]
    fn a_history_listing_hides_a_scored_title_while_history_is_protected() {
        with_sports_scores(|| {
            let (visible, hidden_history, hidden_playback) = (
                levels::visible(),
                levels::hidden_history(),
                levels::hidden_playback(),
            );
            assert_eq!(history_listing(title(SCORED), visible), title(SCORED));
            for privacy in [hidden_history, hidden_playback] {
                assert_eq!(history_listing(title(SCORED), privacy), Some(Listing::Gap));
                assert_eq!(history_listing(title(PLAIN), privacy), title(PLAIN));
                assert_eq!(history_listing(None, privacy), None);
            }
        });
    }

    #[test]
    fn a_live_window_inherits_the_classifier_without_the_main_replay_override() {
        use nsh_core::element::{Runtime, create_root};
        use nsh_core::prelude::signal;
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (root, ()) = create_root(|| {
            let title = "Generated final";
            let name = "Local Sports 24-17";
            let replayed = iptv_core::sports::EventKey("replayed".into());
            let shielded = replayed.clone();
            provide_sports_scores(
                move |event| {
                    if *event == shielded {
                        Scores::Hidden
                    } else {
                        Scores::Visible
                    }
                },
                levels::hidden_playback,
                move |s| s == title,
            );
            let other = iptv_core::sports::EventKey("other".into());
            assert_eq!(sports_scores_for(&other), Scores::Visible);
            assert_eq!(sports_scores_for(&replayed), Scores::Hidden);
            let (secondary, ()) = create_root(|| {
                let preference = signal(levels::visible());
                provide_window_privacy(move || preference.get());
                assert_eq!(history_title(title.into(), true), title);
                assert_eq!(history_channel(name.into(), true), name);
                preference.set(levels::hidden_history());
                assert!(history_title(title.into(), true).is_empty());
                assert_ne!(history_channel(name.into(), true), name);
            });
            secondary.dispose();
            assert!(history_title(title.into(), true).is_empty());
        });
        root.dispose();
    }

    #[test]
    fn a_hidden_number_leaves_the_name_alone() {
        assert_eq!(
            super::numbered(Some(12), "Generated News"),
            "12  Generated News"
        );
        assert_eq!(super::numbered(None, "Generated News"), "Generated News");
    }

    #[test]
    fn score_privacy_helpers_follow_visible_history_and_playback_modes() {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            crate::kit::i18n::in_language("en", || {
                let scored_ch = "Local Sports 24-17";
                let scored_listing =
                    Some(Listing::Title("Northport 2-1 Lake City (FT)".to_owned()));

                assert_eq!(
                    channel_label(scored_ch, Some(5), levels::visible()),
                    "5  Local Sports 24-17"
                );
                assert_eq!(
                    channel_label(scored_ch, Some(5), levels::hidden_history()),
                    "5  Local Sports 24-17"
                );
                assert_eq!(
                    channel_label(scored_ch, Some(5), levels::hidden_playback()),
                    "Channel 5"
                );

                assert_eq!(
                    list_channel_label(scored_ch, Some(5), true, levels::visible()),
                    "5  Local Sports 24-17"
                );
                assert_eq!(
                    list_channel_label(scored_ch, Some(5), true, levels::hidden_history()),
                    "Channel 5"
                );
                assert_eq!(
                    list_channel_label(scored_ch, Some(5), false, levels::hidden_history()),
                    "5  Local Sports 24-17"
                );

                assert_eq!(
                    listing_with_privacy(scored_listing.clone(), true, levels::visible()),
                    "Northport 2-1 Lake City (FT)"
                );
                assert_eq!(
                    listing_with_privacy(scored_listing.clone(), true, levels::hidden_history()),
                    ""
                );
                assert_eq!(
                    listing_with_privacy(scored_listing.clone(), false, levels::hidden_history()),
                    "Northport 2-1 Lake City (FT)"
                );
                assert_eq!(
                    listing_with_privacy(scored_listing, false, levels::hidden_playback()),
                    ""
                );

                assert_eq!(
                    playback_channel(Some(5), scored_ch, Some("Channel 5"), levels::visible()),
                    "5  Local Sports 24-17"
                );
                assert_eq!(
                    playback_channel(
                        Some(5),
                        scored_ch,
                        Some("Channel 5"),
                        levels::hidden_playback()
                    ),
                    "Channel 5"
                );
            })
        });
        owner.dispose();
    }
}
