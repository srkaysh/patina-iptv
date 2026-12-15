use iptv_core::guide::Airing;

use super::SearchAction::*;
use super::*;
use iptv_search::MatchQuality;

fn ch(channel: usize) -> ChannelHit {
    ChannelHit {
        identity: iptv_search::ChannelId::new(None, format!("synthetic-{channel}")),
        channel,
        score: MatchQuality::Prefix,
    }
}

fn pr(channel: usize, start: UnixTime) -> ProgramHit {
    ProgramHit {
        identity: iptv_search::ChannelId::new(None, format!("synthetic-{channel}")),
        channel,
        start,
        end: start + 1800,
        title: format!("Show {channel}-{start}"),
        airing: Airing::Upcoming,
        catchup: false,
        score: MatchQuality::Word,
    }
}

fn typed(q: &str) -> SearchState {
    let mut s = SearchState::new(SearchHistory::default());
    assert_eq!(s.apply(Type(q.into())), SearchEffect::Search(q.into()));
    s
}

const P: fn(usize, UnixTime) -> ResultId = |channel, start| ResultId::Program {
    channel: iptv_search::ChannelId::new(None, format!("synthetic-{channel}")),
    start,
    end: start + 1800,
};

#[test]
fn stale_taps_cannot_choose_a_revised_airing_with_the_same_start() {
    let mut state = typed("synthetic");
    let original = pr(3, 105);
    let old = ResultId::program(&original);
    state.set_results("synthetic", Vec::new(), vec![original.clone()]);
    let mut edited = original;
    edited.end -= 1;
    let fresh = ResultId::program(&edited);
    state.set_results("synthetic", Vec::new(), vec![edited]);
    assert_eq!(state.apply(Pick(Focus::Result(old))), SearchEffect::None);
    assert_eq!(
        state.apply(Pick(Focus::Result(fresh.clone()))),
        SearchEffect::Play(fresh)
    );
}

#[test]
fn idle_shows_history_and_picks_an_entry() {
    let history = SearchHistory::from_list(["kestrel", "orchard"], 20);
    let mut s = SearchState::new(history);
    assert_eq!(s.phase(), Phase::Idle);
    assert!(s.keyboard_visible());
    s.apply(Down);
    s.apply(Down);
    assert_eq!(s.focus(), &Focus::History("orchard".into()));
    s.apply(Down);
    assert_eq!(
        s.focus(),
        &Focus::History("orchard".into()),
        "stays on the last"
    );
    assert_eq!(s.apply(Ok), SearchEffect::Search("orchard".into()));
    assert_eq!((s.query(), s.phase()), ("orchard", Phase::Typing));
    assert!(!s.keyboard_visible());
    assert_eq!(s.history().entries(), ["orchard", "kestrel"]);
    // Keyboard hidden: results take focus.
    assert!(s.set_results("orchard", vec![ch(5)], vec![]));
    assert_eq!(
        s.focus(),
        &Focus::Result(ResultId::Channel(iptv_search::ChannelId::new(
            None,
            "synthetic-5"
        )))
    );
    // Up from history's first entry goes back to the input.
    let mut s = SearchState::new(SearchHistory::from_list(["one"], 20));
    s.apply(Down);
    s.apply(Up);
    assert_eq!(s.focus(), &Focus::Input);
}

#[test]
fn typing_drops_stale_results_and_submit_moves_focus() {
    let mut s = typed("ke");
    assert_eq!(
        s.apply(Type("kes".into())),
        SearchEffect::Search("kes".into())
    );
    assert!(!s.set_results("ke", vec![ch(1)], vec![]), "stale");
    assert_eq!(s.phase(), Phase::Typing);
    assert!(s.set_results("kes", vec![ch(1), ch(7)], vec![pr(2, 100)]));
    assert_eq!(s.phase(), Phase::Results);
    assert_eq!(s.focus(), &Focus::Input, "keyboard still up");
    assert_eq!(s.apply(Ok), SearchEffect::None);
    assert!(!s.keyboard_visible());
    assert_eq!(
        s.focus(),
        &Focus::Result(ResultId::Channel(iptv_search::ChannelId::new(
            None,
            "synthetic-1"
        )))
    );
    assert_eq!(s.history().entries(), ["kes"]);
}

#[test]
fn moves_between_input_tabs_and_results_keeping_focus_per_tab() {
    let mut s = typed("owl");
    s.set_results("owl", vec![ch(1), ch(7)], vec![pr(2, 100), pr(3, 50)]);
    s.apply(Down);
    assert_eq!(s.focus(), &Focus::Tabs);
    s.apply(Down);
    s.apply(Down);
    s.apply(Down);
    assert_eq!(
        s.focus(),
        &Focus::Result(ResultId::Channel(iptv_search::ChannelId::new(
            None,
            "synthetic-7"
        )))
    );
    s.apply(Right);
    assert_eq!(s.tab(), Tab::Programs);
    assert_eq!(s.focus(), &Focus::Result(P(2, 100)));
    s.apply(Down);
    s.apply(Left);
    assert_eq!(
        s.focus(),
        &Focus::Result(ResultId::Channel(iptv_search::ChannelId::new(
            None,
            "synthetic-7"
        ))),
        "remembered"
    );
    s.apply(Right);
    assert_eq!(s.focus(), &Focus::Result(P(3, 50)), "remembered");
    s.apply(Up);
    s.apply(Up);
    assert_eq!(s.focus(), &Focus::Tabs);
    s.apply(Left);
    assert_eq!((s.tab(), s.focus()), (Tab::Channels, &Focus::Tabs));
    s.apply(Up);
    assert_eq!(s.focus(), &Focus::Input);
}

#[test]
fn play_and_come_back_keeps_query_and_focused_result() {
    let mut s = typed("owl");
    s.set_results("owl", vec![ch(1)], vec![pr(2, 100), pr(3, 50), pr(3, 900)]);
    s.apply(Ok);
    s.apply(Right);
    s.apply(Down);
    assert_eq!(s.focus(), &Focus::Result(P(3, 50)));
    assert_eq!(s.apply(Ok), SearchEffect::Play(P(3, 50)));
    // Back from the player: refresh, results come back in another order.
    assert_eq!(s.resume(), SearchEffect::Search("owl".into()));
    s.set_results("owl", vec![ch(1)], vec![pr(3, 50), pr(9, 10), pr(2, 100)]);
    assert_eq!((s.query(), s.tab()), ("owl", Tab::Programs));
    assert_eq!(
        s.focus(),
        &Focus::Result(P(3, 50)),
        "same item, not same row"
    );
    // The program ended and dropped out: the same channel's next one.
    s.resume();
    s.set_results("owl", vec![ch(1)], vec![pr(2, 100), pr(3, 900)]);
    assert_eq!(s.focus(), &Focus::Result(P(3, 900)));
    // Nothing left on that channel: the first result.
    s.resume();
    s.set_results("owl", vec![ch(1)], vec![pr(4, 1), pr(2, 100)]);
    assert_eq!(s.focus(), &Focus::Result(P(4, 1)));
    assert_eq!(s.history().entries(), ["owl"]);
}

#[test]
fn switches_to_the_tab_with_results_and_handles_no_results() {
    let mut s = typed("nuit");
    s.set_results("nuit", vec![], vec![pr(1, 0)]);
    assert_eq!(s.tab(), Tab::Programs);
    s.apply(Ok);
    assert_eq!(s.focus(), &Focus::Result(P(1, 0)));
    s.apply(Left);
    assert_eq!(s.tab(), Tab::Programs, "no empty tab to switch to");
    s.apply(Type("nuitx".into()));
    s.set_results("nuitx", vec![], vec![]);
    assert_eq!((s.phase(), s.focus()), (Phase::NoResults, &Focus::Input));
    s.apply(Down);
    assert_eq!(s.focus(), &Focus::Input);
}

/// #282: finished programs without replay are a filter in the results,
/// not a setting.
#[test]
fn the_filter_row_switches_finished_programs_without_replay() {
    let mut s = SearchState::new(SearchHistory::default()).with_filter();
    s.apply(Type("owl".into()));
    assert!(!s.past_without_replay());
    s.set_results("owl", vec![ch(1)], vec![pr(2, 100)]);
    s.apply(Ok);
    s.apply(Up);
    assert_eq!(
        s.focus(),
        &Focus::Filter,
        "the filter row is below the tabs"
    );
    s.apply(Up);
    assert_eq!(s.focus(), &Focus::Tabs);
    s.apply(Down);
    assert_eq!(s.focus(), &Focus::Filter);
    assert_eq!(s.apply(Ok), SearchEffect::Search("owl".into()));
    assert!(s.past_without_replay());
    assert_eq!(s.phase(), Phase::Typing);
    s.set_results("owl", vec![ch(1)], vec![pr(2, 100), pr(3, 50)]);
    assert_eq!(s.focus(), &Focus::Filter, "the filter keeps the focus");
    // A tap switches it back.
    assert_eq!(
        s.apply(Pick(Focus::Filter)),
        SearchEffect::Search("owl".into())
    );
    assert!(!s.past_without_replay());
    // No results: the filter stays in reach, as it may bring some.
    s.set_results("owl", vec![], vec![]);
    assert_eq!(s.focus(), &Focus::Filter);
    s.apply(Up);
    assert_eq!(s.focus(), &Focus::Input);
    s.apply(Down);
    assert_eq!(s.focus(), &Focus::Filter);
    // Without a query there is no filter row; nor where it is not offered.
    s.apply(Clear);
    assert!(!s.filter_shown());
    assert_eq!(s.apply(Pick(Focus::Filter)), SearchEffect::None);
    assert!(!typed("owl").filter_shown());
}

#[test]
fn back_hides_keyboard_then_returns_to_input_then_closes() {
    let mut s = typed("owl");
    s.set_results("owl", vec![ch(1)], vec![]);
    assert_eq!(s.apply(Back), SearchEffect::None);
    assert!(!s.keyboard_visible());
    assert_eq!(s.phase(), Phase::Results, "results stay");
    s.apply(Down);
    s.apply(Down);
    assert_eq!(s.apply(Back), SearchEffect::None);
    assert_eq!(s.focus(), &Focus::Input);
    assert_eq!(s.apply(Back), SearchEffect::Close);
    s.apply(ShowKeyboard);
    assert!(s.keyboard_visible());
    assert_eq!(s.apply(Clear), SearchEffect::None);
    assert_eq!((s.phase(), s.query()), (Phase::Idle, ""));
    assert!(s.channels().is_empty());
    assert!(
        !s.set_results("", vec![ch(1)], vec![]),
        "idle ignores results"
    );
    assert_eq!(s.apply(Back), SearchEffect::Close);
    assert_eq!(s.resume(), SearchEffect::None);
}

#[test]
fn taps_pick_history_results_and_tabs() {
    let mut s = SearchState::new(SearchHistory::from_list(["kestrel", "orchard"], 20));
    assert_eq!(
        s.apply(Pick(Focus::History("gone".into()))),
        SearchEffect::None
    );
    assert_eq!(s.apply(Pick(Focus::Tabs)), SearchEffect::None);
    assert_eq!(
        s.apply(Pick(Focus::History("orchard".into()))),
        SearchEffect::Search("orchard".into())
    );
    assert!(!s.keyboard_visible());
    assert!(s.set_results("orchard", vec![ch(1), ch(2)], vec![pr(3, 100), pr(4, 200)]));
    // A program tap switches tab, remembers the result and plays it.
    assert_eq!(
        s.apply(Pick(Focus::Result(P(4, 200)))),
        SearchEffect::Play(P(4, 200))
    );
    assert_eq!(
        (s.tab(), s.focus()),
        (Tab::Programs, &Focus::Result(P(4, 200)))
    );
    assert_eq!(
        s.apply(Pick(Focus::Result(P(9, 9)))),
        SearchEffect::None,
        "not a result"
    );
    // Tab labels: back to channels lands on the first, then the remembered one.
    s.apply(ShowTab(Tab::Channels));
    assert_eq!(
        s.focus(),
        &Focus::Result(ResultId::Channel(iptv_search::ChannelId::new(
            None,
            "synthetic-1"
        )))
    );
    s.apply(ShowTab(Tab::Programs));
    assert_eq!(s.focus(), &Focus::Result(P(4, 200)));
    // A tab without results does not open; from the field, focus goes to the tabs.
    assert!(s.set_results("orchard", vec![ch(1)], vec![]));
    s.apply(Pick(Focus::Input));
    assert!(s.keyboard_visible());
    s.apply(ShowTab(Tab::Programs));
    assert_eq!(s.tab(), Tab::Channels);
    s.apply(ShowTab(Tab::Channels));
    assert_eq!(s.focus(), &Focus::Tabs);
}

#[test]
fn keyboard_hidden_by_the_platform_keeps_the_screen() {
    let mut s = typed("kes");
    s.apply(KeyboardHidden);
    assert!(!s.keyboard_visible());
    assert_eq!((s.query(), s.focus()), ("kes", &Focus::Input));
    // The next Back leaves (nothing else to close).
    assert_eq!(s.apply(Back), SearchEffect::Close);
    // Idle: tapping history entries works, results do not exist.
    let mut s = SearchState::new(SearchHistory::default());
    assert_eq!(
        s.apply(Pick(Focus::Result(ResultId::Channel(
            iptv_search::ChannelId::new(None, "synthetic-0")
        )))),
        SearchEffect::None
    );
}

#[test]
fn catalog_reordering_preserves_semantic_focus_and_play_identity() {
    let mut state = typed("synthetic");
    let first = ch(3);
    let id = ResultId::Channel(first.identity.clone());
    state.set_results("synthetic", vec![first.clone()], Vec::new());
    state.apply(Pick(Focus::Result(id.clone())));
    let mut reordered = first;
    reordered.channel = 0;
    state.set_results("synthetic", vec![reordered], Vec::new());
    assert_eq!(state.focus(), &Focus::Result(id.clone()));
    assert_eq!(state.apply(Ok), SearchEffect::Play(id));
}

#[test]
fn program_fallback_stays_on_the_semantic_channel_after_positions_change() {
    let mut state = typed("synthetic");
    let original = pr(3, 100);
    state.set_results("synthetic", Vec::new(), vec![original.clone()]);
    state.apply(Pick(Focus::Result(P(3, 100))));
    let mut replacement = original;
    replacement.channel = 9;
    replacement.start = 200;
    replacement.end = 2000;
    state.set_results("synthetic", Vec::new(), vec![replacement]);
    assert_eq!(state.focus(), &Focus::Result(P(3, 200)));
}

#[test]
fn program_fallback_never_follows_a_recreated_source_with_the_same_content_key() {
    let mut state = typed("synthetic");
    let old_channel =
        iptv_search::ChannelId::in_source(1, "generated-original", "shared-provider-key");
    let mut original = pr(3, 100);
    original.identity = old_channel.clone();
    state.set_results("synthetic", Vec::new(), vec![original.clone()]);
    state.apply(Pick(Focus::Result(ResultId::Program {
        channel: old_channel.clone(),
        start: 100,
        end: original.end,
    })));
    let mut refreshed = original.clone();
    refreshed.channel = 9;
    refreshed.start = 200;
    state.set_results("synthetic", Vec::new(), vec![pr(0, 200), refreshed]);
    assert_eq!(
        state.focus(),
        &Focus::Result(ResultId::Program {
            channel: old_channel,
            start: 200,
            end: original.end,
        })
    );
    let first = pr(0, 300);
    let first_id = ResultId::program(&first);
    let mut recreated = original;
    recreated.identity =
        iptv_search::ChannelId::in_source(1, "generated-recreated", "shared-provider-key");
    recreated.channel = 9;
    recreated.start = 300;
    state.set_results("synthetic", Vec::new(), vec![first, recreated]);
    assert_eq!(state.focus(), &Focus::Result(first_id.clone()));
    assert_eq!(state.apply(Ok), SearchEffect::Play(first_id));
}

#[test]
fn duplicate_name_only_rows_have_distinct_index_scoped_navigation_identity() {
    let mut index = iptv_search::ChannelIndex::from_names(["Generated", "Generated"]);
    index.add_key(0, "first-extra");
    index.add_key(1, "second-extra");
    let hits = index.search_channels("generated", &Default::default(), Default::default());
    assert_eq!(hits.len(), 2);
    assert_ne!(hits[0].identity, hits[1].identity);
    assert!(hits.iter().all(|hit| hit.identity.is_anonymous()));
    let mut state = typed("generated");
    state.set_results("generated", hits.clone(), Vec::new());
    state.apply(Down);
    state.apply(Down);
    assert_eq!(
        state.focus(),
        &Focus::Result(ResultId::Channel(hits[0].identity.clone()))
    );
    state.apply(Down);
    assert_eq!(
        state.apply(Ok),
        SearchEffect::Play(ResultId::Channel(hits[1].identity.clone()))
    );
    assert_eq!(
        index.search_channels("second-extra", &Default::default(), Default::default())[0].identity,
        hits[1].identity
    );
    let replacement = iptv_search::ChannelIndex::from_names(["Generated", "Generated"])
        .search_channels("generated", &Default::default(), Default::default());
    assert!(
        replacement
            .iter()
            .all(|hit| hits.iter().all(|old| old.identity != hit.identity))
    );
    state.set_results("generated", replacement.clone(), Vec::new());
    assert_eq!(
        state.focus(),
        &Focus::Result(ResultId::Channel(replacement[0].identity.clone()))
    );
}

#[test]
fn late_results_keep_focus_on_the_dismissed_input() {
    let mut state = typed("owl");
    state.set_results("owl", vec![ch(1)], vec![]);
    state.apply(KeyboardHidden);
    state.set_results("owl", vec![ch(1)], vec![pr(2, 100)]);
    assert_eq!(state.focus(), &Focus::Input);
    assert_eq!(state.programs().len(), 1);
}

#[test]
fn submitted_query_focuses_its_first_results_unless_the_viewer_navigates() {
    for navigation in [None, Some(Down), Some(Right), Some(ShowKeyboard)] {
        let mut state = typed("owl");
        state.apply(Ok);
        state.set_results("owl", vec![], vec![]);
        assert_eq!(state.focus(), &Focus::Input);
        if let Some(action) = navigation.clone() {
            state.apply(action);
        }
        state.set_results("owl", vec![], vec![pr(2, 100)]);
        let expected = if navigation.is_some() {
            Focus::Input
        } else {
            Focus::Result(P(2, 100))
        };
        assert_eq!(state.focus(), &expected, "after {navigation:?}");
    }
}

#[test]
fn resume_refreshes_results_and_keeps_input_focus() {
    let mut state = typed("owl");
    state.set_results("owl", vec![ch(1)], vec![]);
    state.apply(KeyboardHidden);
    assert_eq!(state.resume(), SearchEffect::Search("owl".into()));
    state.set_results("owl", vec![ch(1)], vec![pr(2, 100)]);
    assert_eq!(state.focus(), &Focus::Input);
}

#[test]
fn sports_search_retains_the_exact_fixture_across_reordering() {
    use iptv_core::sports::{Event, EventKey, EventStatus, LeagueKey, WatchStatus};

    let mut state = SearchState::new(SearchHistory::default()).with_filter();
    state.apply(SearchAction::Type("Northport".to_owned()));
    let fixture = |name: &str| SportsHit {
        event: Event {
            key: EventKey(name.to_owned()),
            league: LeagueKey("nba".to_owned()),
            participants: Vec::new(),
            interval: None,
            status: EventStatus::Unknown,
            scores: None,
        },
        event_label: None,
        roles: Default::default(),
        aliases: Vec::new(),
        watch: SportsWatch::Unverified(WatchStatus::Possible),
    };
    let first = fixture("fixture-one");
    let other = fixture("fixture-two");
    assert!(state.set_results_with_sports("Northport", vec![], vec![], vec![first.clone()]));
    assert_eq!(state.tab(), Tab::Sports);
    assert!(!state.filter_shown());

    let result = ResultId::Sports(first.event.key.clone());
    assert!(state.focus_listed(&result));
    assert!(state.set_results_with_sports(
        "Northport",
        vec![],
        vec![],
        vec![other.clone(), first.clone()],
    ));
    assert_eq!(state.focus(), &Focus::Result(result.clone()));

    let mut linked = fixture("persisted-local");
    linked.aliases.push(first.event.key.clone());
    let canonical = ResultId::Sports(linked.event.key.clone());
    assert!(state.set_results_with_sports(
        "Northport",
        vec![],
        vec![],
        vec![other.clone(), linked],
    ));
    assert_eq!(state.focus(), &Focus::Result(canonical.clone()));
    assert_eq!(state.apply(SearchAction::Ok), SearchEffect::Play(canonical));

    assert!(state.set_results_with_sports("Northport", vec![], vec![], vec![other, first]));
    assert_eq!(state.focus(), &Focus::Result(result.clone()));
    assert_eq!(state.apply(SearchAction::Ok), SearchEffect::Play(result));
}

#[test]
fn explicit_searches_are_reported_even_when_the_history_does_not_change() {
    let mut state = SearchState::new(SearchHistory::from_list(["local"], 20));
    let mut touches = Vec::new();
    let mut record = |query: &str| touches.push(query.to_owned());
    state.apply_with_history(Pick(Focus::History("local".into())), &mut record);
    state.apply_with_history(Type("local".into()), &mut record);
    assert_eq!(
        state.apply_with_history(Ok, &mut record),
        SearchEffect::None
    );
    let hit = pr(4, 1200);
    let id = ResultId::program(&hit);
    state.set_results("local", vec![], vec![hit]);
    state.apply_with_history(Pick(Focus::Result(P(99, 1234))), &mut record);
    assert_eq!(
        state.apply_with_history(Pick(Focus::Result(id.clone())), &mut record),
        SearchEffect::Play(id)
    );
    assert_eq!(touches, ["local", "local", "local"]);
    assert_eq!(state.history().entries(), ["local"]);
}

fn sports_listing() -> (Event, WatchOption) {
    use iptv_core::sports::Interval;
    let option = WatchOption {
        event: EventKey("game".into()),
        channel: iptv_core::live::Identity {
            source: 1,
            incarnation: "generated".into(),
            channel: "fixture".into(),
        },
        airing: Interval::new(200, 400).unwrap(),
        revision: String::new(),
        name: "Generated Arena".into(),
        status: WatchStatus::Confirmed,
    };
    let event = Event {
        key: option.event.clone(),
        league: iptv_core::sports::LeagueKey("nba".into()),
        participants: Vec::new(),
        interval: Interval::new(240, 400),
        status: EventStatus::Live,
        scores: None,
    };
    (event, option)
}

#[test]
fn sports_watch_observes_airing_kickoff_and_final_status() {
    use iptv_core::sports::Interval;
    let (mut event, mut option) = sports_listing();
    for (now, expected) in [
        (100, SportsWatch::Upcoming),
        (199, SportsWatch::Upcoming),
        (200, SportsWatch::Upcoming),
        (201, SportsWatch::Upcoming),
        (239, SportsWatch::Upcoming),
        (240, SportsWatch::Live),
        (241, SportsWatch::Live),
        (399, SportsWatch::Live),
    ] {
        assert_eq!(
            SportsWatch::Unlisted.consider(&event, &option, now, || panic!()),
            expected
        );
    }
    event.interval = None;
    assert_eq!(
        SportsWatch::Unlisted.consider(&event, &option, 200, || panic!()),
        SportsWatch::Live
    );
    event.interval = Interval::new(240, 320);
    assert_eq!(
        SportsWatch::Unlisted.consider(&event, &option, 399, || panic!()),
        SportsWatch::Live
    );

    for status in [EventStatus::Live, EventStatus::Final] {
        event.status = status;
        for now in [400, 401] {
            for (available, expected) in [(true, SportsWatch::Replay), (false, SportsWatch::Aired)]
            {
                let mut called = false;
                let watch = SportsWatch::Unlisted.consider(&event, &option, now, || {
                    called = true;
                    available
                });
                assert!(called);
                assert_eq!(watch, expected);
            }
        }
    }
    assert_eq!(
        SportsWatch::Unlisted.consider(&event, &option, 199, || panic!()),
        SportsWatch::Upcoming
    );
    for now in [200, 320] {
        assert_eq!(
            SportsWatch::Unlisted.consider(&event, &option, now, || panic!()),
            SportsWatch::Aired
        );
    }
    for status in [
        WatchStatus::Possible,
        WatchStatus::Stale,
        WatchStatus::Restricted,
    ] {
        option.status = status;
        for now in [199, 300, 400] {
            assert_eq!(
                SportsWatch::Unlisted.consider(&event, &option, now, || panic!()),
                SportsWatch::Unverified(status)
            );
        }
    }
}

#[test]
fn sports_watch_ranks_options_without_skipping_ended_listings() {
    use SportsWatch::*;
    use iptv_core::sports::Interval;
    let (event, live) = sports_listing();
    let listing = |start, status, key: &str| WatchOption {
        airing: Interval::new(start, start + 100).unwrap(),
        status,
        revision: key.into(),
        ..live.clone()
    };
    let replay = listing(10, WatchStatus::Confirmed, "replay");
    let later = listing(500, WatchStatus::Confirmed, "later");
    let aired = listing(110, WatchStatus::Confirmed, "aired");
    let possible = listing(110, WatchStatus::Possible, "possible");
    let stale = listing(110, WatchStatus::Stale, "stale");
    let restricted = listing(110, WatchStatus::Restricted, "restricted");
    let options = [
        (&live, Live),
        (&replay, Replay),
        (&later, Upcoming),
        (&aired, Aired),
        (&possible, Unverified(WatchStatus::Possible)),
        (&stale, Unverified(WatchStatus::Stale)),
        (&restricted, Unverified(WatchStatus::Restricted)),
    ];
    for (i, &(stronger, expected)) in options.iter().enumerate() {
        for &(weaker, _) in &options[i..] {
            for pair in [[stronger, weaker], [weaker, stronger]] {
                let mut calls = Vec::new();
                let winner = pair.into_iter().fold(Unlisted, |current, option| {
                    current.consider(&event, option, 300, || {
                        calls.push(option.revision.as_str());
                        option.revision == "replay"
                    })
                });
                assert_eq!(winner, expected, "{pair:?}");
                let probes: Vec<_> = pair
                    .iter()
                    .map(|o| o.revision.as_str())
                    .filter(|key| matches!(*key, "replay" | "aired"))
                    .collect();
                assert_eq!(calls, probes);
            }
        }
    }
    // The defensive Confirmed label has the same precedence as Possible.
    let incumbent = Unverified(WatchStatus::Confirmed);
    assert_eq!(
        incumbent.consider(&event, &possible, 300, || panic!()),
        incumbent
    );
}
