//! Score-safe wording shared by Sports, Search and notifications.

use iptv_core::sports::leagues::{self, FinishedLabel, GameNoun};
use iptv_core::sports::{
    Event, EventStatus, Interval, LeagueKey, Matchup, WatchStatus, profile::MatchupOrder,
};
use iptv_presentation::sports::{Scores, event_title, looks_scored, matchup_title};

use crate::kit::i18n::{tr, trf};

/// A lineup's free-form name can expose a score. Use its channel number
/// when a score-free channel label is needed.
pub(crate) fn score_safe_channel(name: &str, number: impl FnOnce() -> Option<u32>) -> String {
    if !looks_scored(name) {
        return name.to_owned();
    }
    unnamed_channel(number())
}

/// History can contain any channel name. Require a numeric result before
/// letting the score detector replace a name in this list.
pub(crate) fn history_channel_label(
    name: &str,
    number: impl FnOnce() -> Option<u32>,
) -> Option<String> {
    let digit = |ch: char| ch.is_ascii_digit();
    let paired = name
        .match_indices(['-', '–', '—', ':'])
        .any(|(at, separator)| {
            name[..at].trim_end().ends_with(digit)
                && name[at + separator.len()..].trim_start().starts_with(digit)
        });
    let headed = || {
        use iptv_core::sports::profile::COMPATIBILITY_GRAMMAR;
        name.split_once(':').is_some_and(|(heading, result)| {
            COMPATIBILITY_GRAMMAR
                .result_headings
                .iter()
                .any(|cue| cue.eq_ignore_ascii_case(heading.trim()))
                && result
                    .split(|ch| !digit(ch))
                    .filter(|word| !word.is_empty())
                    .nth(1)
                    .is_some()
        })
    };
    ((paired || headed()) && looks_scored(name)).then(|| unnamed_channel(number()))
}

#[cfg(test)]
#[test]
fn history_labels_only_replace_explicit_scores() {
    crate::kit::i18n::in_language("en", || {
        for name in [
            "Generated Sports 2-1",
            "Generated Sports 2 – 1",
            "Generated Sports 2:1",
            "FT: Thornwick United 2 Calderby Rovers 1",
        ] {
            assert_eq!(
                history_channel_label(name, || Some(5)).as_deref(),
                Some("Channel 5")
            );
        }
        for name in [
            "Local C",
            "How to Draw Animals 2 and 3",
            "News at 10-30",
            "Season 2026-27 Archive",
        ] {
            assert_eq!(history_channel_label(name, || Some(5)), None, "{name}");
        }
    });
}

fn unnamed_channel(number: Option<u32>) -> String {
    number.map_or_else(
        || tr("Channel").to_owned(),
        |number| trf("Channel {number}", &[("number", number.into())]),
    )
}

pub(crate) fn label_with_lock(option: &iptv_core::sports::WatchOption, label: String) -> String {
    if crate::wiring::runtime_owner::has_runtime()
        && !crate::wiring::runtime_owner::runtime().parental_allowed(
            &iptv_core::parental::Target::live(option.channel.source, &option.channel.channel),
        )
    {
        format!("🔒 {label}")
    } else {
        label
    }
}

pub(crate) fn channel_confirmed() -> &'static str {
    if crate::kit::scale::tv() {
        tr("Confirmed on this TV")
    } else {
        tr("Confirmed on this device")
    }
}

pub(crate) fn reminder_set_for(time: i64) -> String {
    let time = crate::kit::clock::label(time, crate::kit::clock::wall_unix());
    trf("Reminder set for {time}", &[("time", time.as_str().into())])
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartWording {
    Kickoff,
    MatchKickoff,
    TipOff,
    Generic,
    Programme,
}

impl StartWording {
    pub(crate) fn for_league(league: &LeagueKey) -> Self {
        match leagues::league(&league.0).map(|entry| (entry.game_start, entry.game_noun)) {
            Some((leagues::GameStart::Kickoff, GameNoun::Match)) => Self::MatchKickoff,
            Some((leagues::GameStart::Kickoff, _)) => Self::Kickoff,
            Some((leagues::GameStart::TipOff, _)) => Self::TipOff,
            _ => Self::Generic,
        }
    }

    pub(crate) fn header_time(self, time: String) -> String {
        if matches!(self, Self::Generic | Self::Programme) {
            return time;
        }
        trf(
            match self {
                Self::Kickoff | Self::Generic | Self::Programme => "Kickoff {time}",
                Self::MatchKickoff => "Kick-off {time}",
                Self::TipOff => "Tip-off {time}",
            },
            &[("time", time.as_str().into())],
        )
    }

    pub(crate) fn watch_hint(self) -> &'static str {
        tr(match self {
            Self::Kickoff => "OK: watch live or from kickoff",
            Self::MatchKickoff => "OK: watch live or from kick-off",
            Self::TipOff => "OK: watch live or from tip-off",
            Self::Generic | Self::Programme => "OK: watch live or from the start",
        })
    }

    pub(crate) fn for_replay(event: Option<&Event>, airing: Interval, now: i64) -> Self {
        event
            .filter(|event| leagues::ReplayProfile::for_league(&event.league.0).from_fixture_start)
            .filter(|event| {
                event.interval.is_some_and(|interval| {
                    let kickoff = interval.start();
                    kickoff <= now && airing.contains(kickoff)
                })
            })
            .map_or(Self::Programme, |event| Self::for_league(&event.league))
    }

    pub(crate) fn remind_me(self, minutes: u32) -> String {
        trf(
            match self {
                Self::TipOff => "Remind me {count} minutes before tip-off",
                Self::MatchKickoff => "Remind me {count} minutes before kick-off",
                _ => "Remind me {count} minutes before kickoff",
            },
            &[("count", minutes.into())],
        )
    }

    pub(crate) fn replay(self) -> &'static str {
        tr(match self {
            Self::TipOff => "Watch from tip-off",
            Self::MatchKickoff => "Watch from kick-off",
            Self::Kickoff | Self::Generic => "Watch from kickoff",
            Self::Programme => "Start from beginning",
        })
    }

    pub(crate) fn replay_on(self, channel: &str) -> String {
        trf(
            match self {
                Self::TipOff => "Watch from tip-off on {channel}",
                Self::MatchKickoff => "Watch from kick-off on {channel}",
                Self::Kickoff | Self::Generic => "Watch from kickoff on {channel}",
                Self::Programme => "Start from beginning on {channel}",
            },
            &[("channel", channel.into())],
        )
    }

    pub(crate) fn watching_replay(self, game: &str) -> String {
        trf(
            match self {
                Self::MatchKickoff => "Watching from kick-off · {game} · scores hidden",
                Self::Programme => "Watching from the start · {game} · scores hidden",
                _ => "Watching from kickoff · {game} · scores hidden",
            },
            &[("game", game.into())],
        )
    }

    pub(crate) fn watch_notice(self, game: &str, channel: &str) -> String {
        trf(
            match self {
                Self::Kickoff => "Kickoff — {game} has started on {channel}",
                Self::MatchKickoff => "Kick-off — {game} has started on {channel}",
                Self::TipOff => "Tip-off — {game} has started on {channel}",
                Self::Generic | Self::Programme => "{game} has started on {channel}",
            },
            &[("game", game.into()), ("channel", channel.into())],
        )
    }

    pub(crate) fn reminder_time(self, time: String) -> String {
        trf(
            match self {
                Self::TipOff => "Tip-off · {time}",
                Self::MatchKickoff => "Kick-off at {time}",
                _ => "Kickoff at {time}",
            },
            &[("time", time.as_str().into())],
        )
    }
}

pub(crate) fn strip_matchup(matchup: Matchup<'_>) -> String {
    let (Some(MatchupOrder::AwayFirst), [away, home]) = (matchup.venue_order(), matchup.teams())
    else {
        return matchup_title(matchup);
    };
    if away.name.is_empty() || home.name.is_empty() {
        return matchup_title(matchup);
    }
    trf(
        "{away} at {home}",
        &[
            ("away", away.name.as_str().into()),
            ("home", home.name.as_str().into()),
        ],
    )
}

pub(crate) fn sport_title(event: &Event) -> String {
    let title = event_title(event);
    if title.is_empty() {
        tr("Sports airing").to_owned()
    } else {
        title
    }
}

/// A provider label is free text. Only use it if it is safe before a score reveal.
pub(crate) fn fixture_title(event: &Event, label: Option<&str>) -> String {
    label
        .filter(|label| !looks_scored(label))
        .map_or_else(|| sport_title(event), str::to_owned)
}

/// Team names and observed order for speech, without any score data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SpokenMatchup {
    names: [String; 2],
    order: Option<MatchupOrder>,
}

impl SpokenMatchup {
    pub(crate) fn new(matchup: Matchup<'_>) -> Option<Self> {
        let pair = matchup.pair()?;
        if pair.iter().any(|side| side.team.name.is_empty()) {
            return None;
        }
        Some(Self {
            names: pair.map(|side| side.team.name.clone()),
            order: matchup.venue_order(),
        })
    }

    pub(crate) fn label(&self) -> String {
        let [first, second] = self.names.each_ref();
        match self.order {
            Some(MatchupOrder::AwayFirst) => trf(
                "{away} versus {home}",
                &[("away", first.into()), ("home", second.into())],
            ),
            Some(MatchupOrder::HomeFirst) => trf(
                "{home} versus {away}",
                &[("home", first.into()), ("away", second.into())],
            ),
            None => trf(
                "{first} versus {second}",
                &[("first", first.into()), ("second", second.into())],
            ),
        }
    }
}

pub(crate) fn event_time_for_league(event: &Event, scores: Scores) -> String {
    let status = match event.status {
        EventStatus::Scheduled => tr("Upcoming"),
        EventStatus::Live => tr("Live"),
        EventStatus::Final => finished_label(Some(&event.league)),
        EventStatus::Postponed => tr("Postponed"),
        EventStatus::Canceled => tr("Canceled"),
        EventStatus::Unknown => tr("Time to be announced"),
    };
    let when = event.interval.map_or_else(
        || tr("Time to be announced").to_owned(),
        |range| kickoff_time(range.start()),
    );
    let score = scores
        .for_event(event)
        .map_or_else(String::new, |[first, second]| {
            format!(" · {first}–{second}")
        });
    if event.interval.is_none() && event.status == EventStatus::Unknown {
        when
    } else {
        format!("{status} · {when}{score}")
    }
}

pub(crate) fn candidate_status(count: usize) -> String {
    format!(
        "{} · {}",
        tr("Not sure which channel"),
        trf(
            "{count, plural, one {# might be showing it} other {# might be showing it}}",
            &[("count", count.into())],
        ),
    )
}

pub(crate) fn with_candidate_status(time: String, count: usize) -> String {
    if count == 0 {
        time
    } else {
        format!("{time} · {}", candidate_status(count))
    }
}

pub(crate) fn postponed_pending() -> &'static str {
    tr("Postponed · New date pending")
}

pub(crate) fn kickoff_time(kickoff: i64) -> String {
    let offset = crate::kit::clock::offset_minutes(kickoff);
    let magnitude = offset.unsigned_abs();
    let sign = if offset < 0 { '−' } else { '+' };
    let zone = format!("UTC{sign}{:02}:{:02}", magnitude / 60, magnitude % 60);
    format!(
        "{} · {} ({zone})",
        crate::kit::clock::date_only(kickoff),
        crate::kit::clock::time_only(kickoff)
    )
}

pub(crate) fn watch_label(status: WatchStatus) -> &'static str {
    match status {
        WatchStatus::Confirmed => tr("On your channels"),
        WatchStatus::Possible => tr("Not sure which channel"),
        WatchStatus::Stale => tr("Airing needs verification"),
        WatchStatus::Restricted => tr("Restricted"),
    }
}

pub(crate) fn league_name(league: &LeagueKey) -> &str {
    if let Some(metadata) = leagues::league(&league.0) {
        let league_label = metadata.name;
        tr(league_label)
    } else if matches!(league.0.as_str(), "other" | "other-sports") {
        tr("Other sports")
    } else {
        &league.0
    }
}

/// A Sports group's name in the hub's list of groups.
pub(crate) fn group_label(group: &iptv_presentation::sports::GroupKey) -> String {
    use iptv_presentation::sports::GroupKey;
    match group {
        GroupKey::Today => tr("Today").to_owned(),
        GroupKey::Following => tr("Favorites").to_owned(),
        GroupKey::League(league) => league_name(league).to_owned(),
        GroupKey::Edition(edition) => edition.clone(),
    }
}

/// A short, local state line for the fixed game heading.
pub(crate) fn panel_state_for_league(event: &Event, now: i64) -> String {
    use crate::kit::clock::{date_only, time_only};
    let start = event.interval.map(|interval| interval.start());
    match (event.status, start) {
        (status @ (EventStatus::Live | EventStatus::Scheduled), Some(start)) => {
            let status = tr(if status == EventStatus::Live {
                "Live"
            } else {
                "Upcoming"
            });
            let time = StartWording::for_league(&event.league).header_time(time_only(start));
            let date = date_only(start);
            if date == date_only(now) {
                format!("{status} · {time}")
            } else {
                format!("{status} · {date} · {time}")
            }
        }
        (EventStatus::Live, None) => tr("Live").to_owned(),
        (EventStatus::Final, _) => finished_label(Some(&event.league)).to_owned(),
        (EventStatus::Postponed, _) => tr("Postponed").to_owned(),
        (EventStatus::Canceled, _) => tr("Canceled").to_owned(),
        (_, Some(start)) if date_only(start) == date_only(now) => trf(
            "Today {time}",
            &[("time", time_only(start).as_str().into())],
        ),
        (_, Some(start)) => format!("{} {}", date_only(start), time_only(start)),
        _ => tr("Time to be announced").to_owned(),
    }
}

pub(crate) fn sport_label(league: leagues::EspnLeague) -> Option<&'static str> {
    let league_label = league.sport_name()?;
    Some(tr(league_label))
}

fn sport_name(event: &Event) -> &str {
    leagues::league(&event.league.0)
        .and_then(|league| league.espn)
        .and_then(sport_label)
        .unwrap_or_else(|| league_name(&event.league))
}

pub(crate) fn game_guide_title(event: &Event, at: i64) -> String {
    let game = sport_title(event);
    if !leagues::matchup_for(&event.league.0).show_match_guide_context {
        return game;
    }
    let wording = if event.status == EventStatus::Live {
        StartWording::Generic
    } else {
        StartWording::for_league(&event.league)
    };
    let time = crate::kit::clock::time_only(at);
    trf(
        match (wording, fixture_noun(Some(&event.league))) {
            (StartWording::MatchKickoff, _) => {
                "Looking for {game} · kick-off {time} · Back: return to the match"
            }
            (StartWording::Kickoff, GameNoun::Game) => {
                "Looking for {game} · kickoff {time} · Back: return to the game"
            }
            (StartWording::Kickoff, GameNoun::Match) => {
                "Looking for {game} · kickoff {time} · Back: return to the match"
            }
            (_, GameNoun::Game) => "Looking for {game} · {time} · Back: return to the game",
            (_, GameNoun::Match) => "Looking for {game} · {time} · Back: return to the match",
        },
        &[
            ("game", game.as_str().into()),
            ("time", time.as_str().into()),
        ],
    )
}

pub(crate) fn game_guide_fallback(event: &Event, at: i64) -> String {
    let time = crate::kit::clock::time_only(at);
    trf(
        "No listings for {sport}. Showing all sports at {time}.",
        &[
            ("sport", sport_name(event).into()),
            ("time", time.as_str().into()),
        ],
    )
}

pub(crate) fn game_guide_empty(at: i64) -> String {
    let time = crate::kit::clock::time_only(at);
    trf(
        "No sports listings at {time}.",
        &[("time", time.as_str().into())],
    )
}

pub(crate) fn look_for_game_at(event: &Event, now: i64) -> Option<i64> {
    if event.status == EventStatus::Live
        && !leagues::matchup_for(&event.league.0).anchor_live_guide_at_kickoff
    {
        Some(now)
    } else {
        event.interval.map(|interval| interval.start())
    }
}

pub(crate) fn look_for_game(event: &Event, now: i64) -> String {
    look_for_game_at(event, now).map_or_else(
        || tr("Open Live TV guide").to_owned(),
        |at| {
            let time = crate::kit::clock::time_only(at);
            trf(
                "Look for it: {sport} on your channels at {time}",
                &[
                    ("sport", sport_name(event).into()),
                    ("time", time.as_str().into()),
                ],
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use iptv_core::sports::{EventKey, Team, TeamKey, VenueRole};

    use super::*;
    use crate::kit::i18n::in_language;

    #[test]
    fn game_start_copy_uses_league_wording_in_english_and_french() {
        for (language, league, reminder, replay, notice) in [
            (
                "en",
                "nba",
                "Remind me 10 minutes before tip-off",
                "Watch from tip-off",
                "Tip-off — Bayview – Red Valley has started on Local B",
            ),
            (
                "en",
                "nfl",
                "Remind me 10 minutes before kickoff",
                "Watch from kickoff",
                "Kickoff — Bayview – Red Valley has started on Local B",
            ),
            (
                "fr",
                "nba",
                "Me rappeler 10 minutes avant l’entre-deux initial",
                "Regarder depuis l’entre-deux initial",
                "Entre-deux initial – Bayview – Red Valley a commencé sur Local B",
            ),
            (
                "fr",
                "nfl",
                "Me rappeler 10 minutes avant le début",
                "Regarder depuis le coup d’envoi",
                "Coup d’envoi – Bayview – Red Valley a commencé sur Local B",
            ),
            (
                "en",
                "premier-league",
                "Remind me 10 minutes before kick-off",
                "Watch from kick-off",
                "Kick-off — Bayview – Red Valley has started on Local B",
            ),
            (
                "fr",
                "premier-league",
                "Me rappeler 10 minutes avant le début",
                "Regarder depuis le coup d’envoi",
                "Coup d’envoi – Bayview – Red Valley a commencé sur Local B",
            ),
            (
                "en",
                "ncaaf",
                "Remind me 10 minutes before kickoff",
                "Watch from kickoff",
                "Bayview – Red Valley has started on Local B",
            ),
        ] {
            in_language(language, || {
                let wording = StartWording::for_league(&LeagueKey(league.into()));
                assert_eq!(wording.remind_me(10), reminder);
                assert_eq!(wording.replay(), replay);
                assert_eq!(
                    wording.watch_notice("Bayview – Red Valley", "Local B"),
                    notice
                );
            });
        }
    }

    #[test]
    fn an_nba_advance_reminder_labels_a_start_after_midnight() {
        let time = "Sat 12 · 12:05 AM";
        let notice = in_language("en", || {
            StartWording::for_league(&LeagueKey("nba".into())).reminder_time(time.into())
        });
        assert_eq!(notice, "Tip-off · Sat 12 · 12:05 AM");
    }

    #[test]
    fn strip_matchup_follows_the_leagues_display_order() {
        let mut event = Event {
            key: EventKey("generated-matchup".into()),
            league: LeagueKey("nba".into()),
            participants: [
                ("bayview", "Bayview Bulls", "BB"),
                ("red-valley", "Red Valley", "RV"),
            ]
            .into_iter()
            .map(|(key, name, initials)| Team {
                key: TeamKey(key.into()),
                name: name.into(),
                initials: initials.into(),
                short_name: None,
            })
            .collect(),
            interval: None,
            status: EventStatus::Live,
            scores: Some([17, 24]),
        };
        let away_first = [VenueRole::Away, VenueRole::Home];
        let localized = ["en", "ja", "ko"]
            .map(|language| in_language(language, || strip_matchup(event.matchup(&away_first))));
        assert_eq!(
            localized,
            [
                "Bayview Bulls at Red Valley",
                "Bayview Bulls ＠ Red Valley",
                "Bayview Bulls @ Red Valley",
            ]
        );
        in_language("en", || {
            assert_eq!(
                strip_matchup(event.matchup(&[])),
                "Bayview Bulls – Red Valley"
            );
            assert_eq!(
                strip_matchup(event.matchup(&[VenueRole::Neutral; 2])),
                "Bayview Bulls – Red Valley"
            );
            event.league = LeagueKey("premier-league".into());
            event.participants.reverse();
            assert_eq!(
                strip_matchup(event.matchup(&[VenueRole::Home, VenueRole::Away])),
                "Red Valley – Bayview Bulls"
            );
        });
    }

    #[test]
    fn speech_keeps_team_names_intact_in_venue_and_neutral_order() {
        let mut game = Event {
            key: EventKey("generated-match".into()),
            league: LeagueKey("premier-league".into()),
            participants: [
                ("thornwick", "Thornwick – East"),
                ("calderby", "Calderby Rovers"),
            ]
            .map(|(key, name)| Team {
                key: TeamKey(key.into()),
                name: name.into(),
                initials: String::new(),
                short_name: None,
            })
            .to_vec(),
            interval: None,
            status: EventStatus::Final,
            scores: Some([3, 0]),
        };
        let remembered =
            SpokenMatchup::new(game.matchup(&[VenueRole::Home, VenueRole::Away])).unwrap();
        crate::kit::i18n::in_language("es", || {
            assert_eq!(
                remembered.label(),
                "Thornwick – East contra Calderby Rovers"
            );
        });
        crate::kit::i18n::in_language("en", || {
            assert_eq!(
                remembered.label(),
                "Thornwick – East versus Calderby Rovers"
            );
            let home_first = game.matchup(&[VenueRole::Home, VenueRole::Away]);
            let [home, away] = home_first.pair().unwrap();
            assert_eq!(home.role, VenueRole::Home);
            assert_eq!(away.role, VenueRole::Away);
            assert_eq!(
                SpokenMatchup::new(home_first).unwrap().label(),
                "Thornwick – East versus Calderby Rovers"
            );
            let neutral = game.matchup(&[VenueRole::Neutral; 2]);
            assert_eq!(neutral.venue_order(), None);
            assert_eq!(
                SpokenMatchup::new(neutral).unwrap().label(),
                "Thornwick – East versus Calderby Rovers"
            );

            game.league = LeagueKey("nfl".into());
            game.participants.reverse();
            let away_first = game.matchup(&[VenueRole::Away, VenueRole::Home]);
            assert_eq!(
                SpokenMatchup::new(away_first).unwrap().label(),
                "Calderby Rovers versus Thornwick – East"
            );
        });
    }
}

/// Localized status for a finished fixture.
pub(crate) fn finished_label(league: Option<&LeagueKey>) -> &'static str {
    finished_word(league.map_or_else(FinishedLabel::default, |league| {
        FinishedLabel::for_league(&league.0)
    }))
}

fn finished_word(label: FinishedLabel) -> &'static str {
    tr(match label {
        FinishedLabel::Final => "Final",
        FinishedLabel::FullTime => "Full time",
    })
}

/// Fixture noun for league-scoped copy, or the default for a mixed surface.
pub(crate) fn fixture_noun(league: Option<&LeagueKey>) -> GameNoun {
    league.map_or_else(GameNoun::default, |league| GameNoun::for_league(&league.0))
}

pub(crate) fn game_details(league: Option<&LeagueKey>) -> &'static str {
    tr(match fixture_noun(league) {
        GameNoun::Game => "Game details",
        GameNoun::Match => "Match details",
    })
}

pub(crate) fn fixtures_failed(noun: GameNoun) -> &'static str {
    tr(match noun {
        GameNoun::Game => "Sports fixtures are unavailable",
        GameNoun::Match => "Matches couldn't be loaded. Your channels still work.",
    })
}

pub(crate) fn loading_fixtures(noun: GameNoun) -> &'static str {
    tr(match noun {
        GameNoun::Game => "Loading sports fixtures…",
        GameNoun::Match => "Loading matches…",
    })
}

pub(crate) fn empty_fixture_window(noun: GameNoun) -> &'static str {
    tr(match noun {
        GameNoun::Game => "No games scheduled in this window",
        GameNoun::Match => "No matches scheduled in this window",
    })
}

/// Localized standalone singular noun. Sentences use whole catalog messages.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "The wording sweep wires this into the UI")
)]
pub(crate) fn game_noun(noun: leagues::GameNoun) -> &'static str {
    use leagues::GameNoun;

    tr(match noun {
        GameNoun::Game => "game",
        GameNoun::Match => "match",
    })
}

/// Localized standalone plural noun for labels without a count.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "The wording sweep wires this into the UI")
)]
pub(crate) fn game_noun_plural(noun: leagues::GameNoun) -> &'static str {
    use leagues::GameNoun;

    tr(match noun {
        GameNoun::Game => "games",
        GameNoun::Match => "matches",
    })
}

/// Localized strip count. The caller supplies the shared noun for mixed leagues.
pub(crate) fn unavailable_live_count(noun: leagues::GameNoun, count: usize) -> String {
    use leagues::GameNoun;

    trf(
        match noun {
            GameNoun::Game => {
                "{count, plural, one {# more live game isn't on your channels} other {# more live games aren't on your channels}}"
            }
            GameNoun::Match => {
                "{count, plural, one {# more live match isn't on your channels} other {# more live matches aren't on your channels}}"
            }
        },
        &[("count", count.into())],
    )
}

#[cfg(test)]
mod league_wording_tests {
    use leagues::GameNoun;

    use super::*;
    use crate::kit::i18n::in_language;

    #[test]
    fn finished_labels_use_league_wording_in_english() {
        in_language("en", || {
            for (key, label) in [
                ("nfl", "Final"),
                ("premier-league", "Full time"),
                ("generated-league", "Final"),
            ] {
                assert_eq!(finished_label(Some(&LeagueKey(key.into()))), label, "{key}");
            }
        });
    }

    #[test]
    fn finished_search_and_panel_text_follow_the_league_in_english_and_french() {
        use iptv_core::sports::EventKey;

        let mut event = Event {
            key: EventKey("generated-final".into()),
            league: LeagueKey("generated-league".into()),
            participants: Vec::new(),
            interval: None,
            status: EventStatus::Final,
            scores: Some([3, 1]),
        };
        for (locale, league, label, when) in [
            ("en", "premier-league", "Full time", "Time to be announced"),
            ("en", "nba", "Final", "Time to be announced"),
            (
                "fr",
                "premier-league",
                "Fin du match",
                "Horaire à confirmer",
            ),
            ("fr", "nba", "Terminé", "Horaire à confirmer"),
        ] {
            event.league = LeagueKey(league.into());
            in_language(locale, || {
                assert_eq!(
                    event_time_for_league(&event, Scores::Hidden),
                    format!("{label} · {when}"),
                    "{locale}/{league}"
                );
                assert_eq!(
                    panel_state_for_league(&event, 0),
                    label,
                    "{locale}/{league}"
                );
            });
        }
    }

    #[test]
    fn fixture_nouns_use_league_wording_in_english() {
        in_language("en", || {
            for (key, singular, plural) in [
                ("nfl", "game", "games"),
                ("premier-league", "match", "matches"),
                ("generated-league", "game", "games"),
            ] {
                let noun = GameNoun::for_league(key);
                assert_eq!(game_noun(noun), singular, "{key}");
                assert_eq!(game_noun_plural(noun), plural, "{key}");
                assert_eq!(
                    unavailable_live_count(noun, 1),
                    format!("1 more live {singular} isn't on your channels"),
                    "{key}"
                );
                assert_eq!(
                    unavailable_live_count(noun, 2),
                    format!("2 more live {plural} aren't on your channels"),
                    "{key}"
                );
            }
        });
    }

    #[test]
    fn match_count_uses_the_selected_languages_plural_rules() {
        in_language("ru", || {
            let noun = GameNoun::Match;
            let counts = [1, 2, 5, 21];
            assert_eq!(
                counts.map(|count| unavailable_live_count(noun, count)),
                [
                    "Ещё 1 матч в прямом эфире недоступен на ваших каналах",
                    "Ещё 2 матча в прямом эфире недоступны на ваших каналах",
                    "Ещё 5 матчей в прямом эфире недоступны на ваших каналах",
                    "Ещё 21 матч в прямом эфире недоступен на ваших каналах",
                ]
            );
        });
    }

    #[test]
    fn a_game_with_no_report_is_worded_as_still_to_come_during_its_slot() {
        use iptv_core::sports::{Event, EventKey, EventStatus, Interval, LeagueKey};
        let mut event = Event {
            key: EventKey("generated-unreported".into()),
            league: LeagueKey("generated-league".into()),
            participants: Vec::new(),
            interval: Interval::new(1_000, 4_600),
            status: EventStatus::Scheduled,
            scores: None,
        };
        in_language("en", || {
            for (status, heading, line) in [
                (EventStatus::Scheduled, "Upcoming", "Upcoming"),
                (EventStatus::Unknown, "Today", "Time to be announced"),
            ] {
                event.status = status;
                for said in [
                    (panel_state_for_league(&event, 2_000), heading),
                    (event_time_for_league(&event, Scores::Hidden), line),
                ] {
                    assert!(said.0.starts_with(said.1), "{status:?}: {}", said.0);
                }
                assert_eq!(look_for_game_at(&event, 2_000), Some(1_000));
            }
        });
    }
}
