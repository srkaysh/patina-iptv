use crate::sports::WatchStatus;

use super::*;

#[test]
fn earliest_persisted_original_wins_in_any_link_order() {
    let records = [
        record("a-unsaved", None),
        record("b-saved", Some(10)),
        record("c-earliest", Some(5)),
        record("d-same-time", Some(5)),
    ];
    let links = [
        link(&records[1], &records[0]),
        link(&records[1], &records[2]),
        link(&records[3], &records[0]),
        link(&records[1], &records[3]),
    ];
    let projection = EventLinks::from_verified(&records, &links);
    assert_eq!(projection.redirects().count(), 3);
    assert_eq!(projection.original_records().count(), 4);
    for record in &records {
        assert_eq!(projection.canonical(&record.key), Some(&records[2].key));
    }

    let mut reordered = records.clone();
    reordered.reverse();
    let mut reversed_links = links;
    reversed_links.reverse();
    assert_eq!(
        projection,
        EventLinks::from_verified(&reordered, &reversed_links)
    );
}

#[test]
fn losing_link_authority_restores_originals_and_keeps_dismissals_local() {
    let records = [
        record("observed-original", Some(5)),
        record("later-local-observation", Some(10)),
    ];
    let linked = EventLinks::from_verified(&records, &[link(&records[0], &records[1])]);
    assert_eq!(linked.canonical(&records[1].key), Some(&records[0].key));
    let option = WatchOption {
        event: records[1].key.clone(),
        channel: channel(),
        airing: interval(),
        revision: "revision-1".into(),
        name: "Arena 3".into(),
        status: WatchStatus::Confirmed,
    };
    let dismissal = Dismissal::for_original(&option);
    let canonical_option = WatchOption {
        event: records[0].key.clone(),
        ..option.clone()
    };
    assert!(
        !dismissal.applies_to(&canonical_option),
        "no transfer across display aliases"
    );

    let split = EventLinks::from_verified(&records, &[]);
    assert_eq!(split.canonical(&records[1].key), Some(&records[1].key));
    assert_eq!(split.redirects().count(), 0);
    assert!(
        dismissal.applies_to(&option),
        "original choice survives regrouping"
    );
    for candidate in [
        WatchOption {
            channel: Identity {
                source: 2,
                ..channel()
            },
            ..option.clone()
        },
        WatchOption {
            channel: Identity {
                incarnation: "recreated-catalog".into(),
                ..channel()
            },
            ..option.clone()
        },
        WatchOption {
            channel: Identity {
                channel: "arena-4".into(),
                ..channel()
            },
            ..option.clone()
        },
        WatchOption {
            airing: Interval::new(1, 120).expect("shifted airing"),
            ..option.clone()
        },
        WatchOption {
            revision: "revision-2".into(),
            ..option.clone()
        },
    ] {
        assert!(!dismissal.applies_to(&candidate));
    }
}

#[test]
fn unsaved_component_is_deterministic_and_missing_records_are_never_invented() {
    let records = [record("known-a", None), record("known-b", None)];
    let missing = record("not-in-owner", None);
    let invalid = VerifiedLink {
        revision: String::new(),
        ..link(&records[0], &records[1])
    };
    let projection = EventLinks::from_verified(&records, &[invalid, link(&records[0], &missing)]);
    assert_eq!(projection.canonical(&records[1].key), Some(&records[1].key));
    assert_eq!(projection.canonical(&missing.key), None);

    let projection = EventLinks::from_verified(&records, &[link(&records[1], &records[0])]);
    assert_eq!(projection.canonical(&records[1].key), Some(&records[0].key));
}

#[test]
fn a_repeated_record_keeps_its_earliest_persistence() {
    let records = [
        record("rival", Some(7)),
        record("repeated", None),
        record("repeated", Some(9)),
        record("repeated", Some(3)),
        record("repeated", Some(5)),
        record("repeated", None),
    ];
    let projection = EventLinks::from_verified(&records, &[link(&records[0], &records[1])]);
    let originals: Vec<_> = projection.original_records().collect();
    assert_eq!(
        originals,
        [(&records[1].key, Some(3)), (&records[0].key, Some(7))]
    );
    assert_eq!(
        projection.canonical(&records[0].key),
        Some(&records[1].key),
        "the earliest copy outranks the rival"
    );
    assert_eq!(projection.redirects().count(), 1);
}

#[test]
fn fixture_links_need_every_provider_namespace_part() {
    let records = [
        record("espn-copy", Some(20)),
        record("guide-copy", Some(10)),
    ];
    let fixture = FixtureRef {
        provider: "generated-provider".into(),
        sport: "hockey".into(),
        league: "nhl".into(),
        event: "401".into(),
    };
    let fixture_link = |fixture: FixtureRef| VerifiedLink {
        authority: LinkAuthority::Fixture(fixture),
        ..link(&records[0], &records[1])
    };

    let linked = EventLinks::from_verified(&records, &[fixture_link(fixture.clone())]);
    assert_eq!(linked.canonical(&records[0].key), Some(&records[1].key));

    for unscoped in [
        FixtureRef {
            provider: String::new(),
            ..fixture.clone()
        },
        FixtureRef {
            sport: String::new(),
            ..fixture.clone()
        },
        FixtureRef {
            league: String::new(),
            ..fixture.clone()
        },
        FixtureRef {
            event: String::new(),
            ..fixture.clone()
        },
    ] {
        let projection = EventLinks::from_verified(&records, &[fixture_link(unscoped)]);
        assert_eq!(projection.redirects().count(), 0);
        assert_eq!(projection.canonical(&records[0].key), Some(&records[0].key));
    }

    for channel in [
        Identity {
            incarnation: String::new(),
            ..channel()
        },
        Identity {
            channel: String::new(),
            ..channel()
        },
    ] {
        let unscoped = VerifiedLink {
            authority: LinkAuthority::Airing {
                channel,
                interval: interval(),
            },
            ..link(&records[0], &records[1])
        };
        assert_eq!(
            EventLinks::from_verified(&records, &[unscoped])
                .redirects()
                .count(),
            0
        );
    }
    let self_link = link(&records[0], &records[0]);
    assert_eq!(
        EventLinks::from_verified(&records, &[self_link])
            .redirects()
            .count(),
        0
    );
}

fn record(key: &str, persisted_at: Option<i64>) -> EventRecord {
    EventRecord {
        key: EventKey(key.into()),
        persisted_at,
    }
}

fn link(first: &EventRecord, second: &EventRecord) -> VerifiedLink {
    VerifiedLink {
        first: first.key.clone(),
        second: second.key.clone(),
        authority: LinkAuthority::Airing {
            channel: channel(),
            interval: interval(),
        },
        revision: "revision-1".into(),
    }
}

fn channel() -> Identity {
    Identity {
        source: 1,
        incarnation: "original-catalog".into(),
        channel: "arena-3".into(),
    }
}

fn interval() -> Interval {
    Interval::new(0, 120).expect("generated airing")
}

// --- Characterization of the four copies of "the keys of one game" ---------
//
// Logic plan wave 2. Each helper below spells one app or runtime copy as it is
// written today, over the same `EventLinks`, so the copies can be compared
// before they move behind `EventLinks` (they pass on the old code).

/// `a` is the displayed game; `b` and `c` redirect to it; `d` is a projected
/// alias of it; `e` stands alone.
fn merged_game() -> (EventLinks, [EventKey; 5]) {
    let records = [
        record("game-a", Some(1)),
        record("game-b", Some(2)),
        record("game-c", Some(3)),
        record("game-e", Some(5)),
    ];
    let links = EventLinks::from_verified(
        &records,
        &[
            link(&records[1], &records[0]),
            link(&records[2], &records[0]),
        ],
    );
    let d = EventKey("game-d".into());
    let links = links.with_projection([(d.clone(), records[0].key.clone())].into());
    let [a, b, c, e] = records.map(|record| record.key);
    (links, [a, b, c, d, e])
}

/// `root/sports.rs:371-376`, one canonical at a time (Search aliases).
fn search_copy(links: &EventLinks, game: &EventKey) -> Vec<EventKey> {
    links
        .projection_redirects()
        .filter_map(|(original, canonical)| (canonical == game).then(|| original.clone()))
        .collect()
}

/// `root/sports_watch.rs:1425-1437` (`answer_keys`, where a store exists).
fn answers_copy(links: &EventLinks, event: &EventKey) -> Vec<EventKey> {
    let selected = links.projected(event).unwrap_or(event);
    std::iter::once(selected)
        .chain(
            links
                .projection_redirects()
                .filter_map(|(original, target)| (target == selected).then_some(original)),
        )
        .cloned()
        .collect()
}

/// `root/sports.rs:585-610` (cancel a reminder): the keys of the preferences
/// whose game is the game of `original`. Here the preferences are `events`.
fn cancel_copy(links: &EventLinks, original: &EventKey, events: &[EventKey]) -> Vec<EventKey> {
    let game = links.projected(original).unwrap_or(original);
    events
        .iter()
        .filter(|event| links.projected(event).unwrap_or(event) == game)
        .cloned()
        .collect()
}

/// `iptv-runtime/src/sports/reminders.rs:855-865` (the advance alarm): the
/// aliases of `event`, kept only when one of them is a projected alias.
fn advance_copy(links: &EventLinks, event: &EventKey) -> Vec<EventKey> {
    let mut aliases = Vec::new();
    let mut consolidated = false;
    for (alias, target) in links.projection_redirects() {
        if target == event {
            aliases.push(alias.clone());
            consolidated |= links.canonical(alias) != Some(target);
        }
    }
    if !consolidated {
        aliases.clear();
    }
    aliases
}

#[test]
fn search_lists_a_games_redirected_originals_before_its_projected_aliases() {
    let (links, [a, b, c, d, e]) = merged_game();
    assert_eq!(search_copy(&links, &a), [b.clone(), c.clone(), d]);
    assert_eq!(search_copy(&links, &b), []);
    assert_eq!(search_copy(&links, &e), []);
}

#[test]
fn a_viewers_answer_is_kept_under_the_game_and_every_alias_whichever_key_asked() {
    let (links, [a, b, c, d, e]) = merged_game();
    let all = [a.clone(), b.clone(), c.clone(), d.clone()];
    for asked in &all {
        assert_eq!(answers_copy(&links, asked), all, "asked as {asked:?}");
    }
    assert_eq!(answers_copy(&links, &e), [e.clone()]);
    let unknown = EventKey("game-unknown".into());
    assert_eq!(answers_copy(&links, &unknown), [unknown]);
}

#[test]
fn cancelling_a_reminder_takes_every_preference_on_the_same_game() {
    let (links, [a, b, c, d, e]) = merged_game();
    let preferences = [e.clone(), d.clone(), c.clone(), a.clone(), b.clone()];
    for asked in [&a, &b, &c, &d] {
        assert_eq!(
            cancel_copy(&links, asked, &preferences),
            [d.clone(), c.clone(), a.clone(), b.clone()],
            "asked as {asked:?}"
        );
    }
    assert_eq!(cancel_copy(&links, &e, &preferences), [e]);
}

#[test]
fn the_advance_alarm_claims_aliases_only_when_a_projected_alias_consolidates_them() {
    let (links, [a, b, c, d, _e]) = merged_game();
    assert_eq!(advance_copy(&links, &a), [b.clone(), c.clone(), d.clone()]);
    // With no projected alias, the redirected originals are dropped: the
    // store's own redirect already keeps them under one key.
    let records = [record("only-a", Some(1)), record("only-b", Some(2))];
    let redirected = EventLinks::from_verified(&records, &[link(&records[1], &records[0])]);
    assert_eq!(
        search_copy(&redirected, &records[0].key),
        [records[1].key.clone()]
    );
    assert_eq!(advance_copy(&redirected, &records[0].key), []);
}

#[test]
fn the_copies_agree_on_every_key_except_one_both_redirected_and_projected() {
    // The one input where the forward form (`projected`) and the reverse
    // form (`projection_redirects`) disagree: a key that redirects to one game
    // and is also projected to another. The runtime's builder skips such
    // keys for two of its three sources (`fixture_links.rs:455`, `:475`);
    // the third (`display::consolidate`) is not checked here.
    let records = [
        record("game-a", Some(1)),
        record("game-b", Some(2)),
        record("game-t", Some(9)),
    ];
    let both = EventLinks::from_verified(&records, &[link(&records[1], &records[0])])
        .with_projection([(records[1].key.clone(), records[2].key.clone())].into());
    let [a, b, t] = records.map(|record| record.key);
    // Forward: `b` belongs to `a`.
    assert_eq!(both.projected(&b), Some(&a));
    // Reverse: `b` is an alias of both `a` and `t`.
    assert_eq!(search_copy(&both, &a), [b.clone()]);
    assert_eq!(search_copy(&both, &t), [b]);
}
