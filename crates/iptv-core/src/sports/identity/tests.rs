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

// --- The keys of one game (logic plan wave 2, lane "alias") ----------------
//
// Four copies spelled this rule over the raw redirect tables: the Search
// aliases (`root/sports.rs`), the cancel-a-reminder keys (`root/sports.rs`),
// the viewer's answer keys (`root/sports_watch.rs`) and the advance alarm's
// aliases (`iptv-runtime/src/sports/reminders.rs`). The expected values below
// were first asserted against each copy as it was written (commit
// "Characterize the four spellings ..."); now one set of helpers serves all.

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

fn aliases(links: &EventLinks, game: &EventKey) -> Vec<EventKey> {
    links.aliases_of(game).cloned().collect()
}

#[test]
fn search_lists_a_games_redirected_originals_before_its_projected_aliases() {
    let (links, [a, b, c, d, e]) = merged_game();
    assert_eq!(aliases(&links, &a), [b.clone(), c.clone(), d.clone()]);
    assert_eq!(aliases(&links, &b), []);
    assert_eq!(aliases(&links, &e), []);
    let by_game = links.aliases_by_game();
    assert_eq!(by_game.len(), 1);
    assert_eq!(by_game[&a], [&b, &c, &d]);
}

#[test]
fn a_viewers_answer_is_kept_under_the_game_and_every_alias_whichever_key_asked() {
    let (links, [a, b, c, d, e]) = merged_game();
    let all = [a.clone(), b.clone(), c.clone(), d.clone()];
    for asked in &all {
        assert_eq!(links.keys_of(asked), all, "asked as {asked:?}");
    }
    assert_eq!(links.keys_of(&e), std::slice::from_ref(&e));
    let unknown = EventKey("game-unknown".into());
    assert_eq!(links.keys_of(&unknown), [unknown]);
}

#[test]
fn every_original_is_shown_as_the_game_it_belongs_to() {
    let (links, [a, b, c, d, e]) = merged_game();
    for original in [&a, &b, &c, &d] {
        assert_eq!(links.game_of(original), &a, "{original:?}");
    }
    assert_eq!(links.game_of(&e), &e);
    let unknown = EventKey("game-unknown".into());
    assert_eq!(links.game_of(&unknown), &unknown);
}

#[test]
fn the_advance_alarm_claims_aliases_only_when_a_projected_alias_consolidates_them() {
    // The runtime keeps this extra condition; it reads the aliases from here.
    fn claimed(links: &EventLinks, event: &EventKey) -> Vec<EventKey> {
        let found: Vec<_> = links.aliases_of(event).collect();
        let consolidated = found
            .iter()
            .any(|alias| links.canonical(alias) != Some(event));
        if consolidated {
            found.into_iter().cloned().collect()
        } else {
            Vec::new()
        }
    }
    let (links, [a, b, c, d, _e]) = merged_game();
    assert_eq!(claimed(&links, &a), [b, c, d]);
    // With no projected alias, the redirected originals are dropped: the
    // store's own redirect already keeps them under one key.
    let records = [record("only-a", Some(1)), record("only-b", Some(2))];
    let redirected = EventLinks::from_verified(&records, &[link(&records[1], &records[0])]);
    assert_eq!(
        aliases(&redirected, &records[0].key),
        [records[1].key.clone()]
    );
    assert_eq!(claimed(&redirected, &records[0].key), []);
}

/// Owner decision 27 (alias Q1): a key both redirected and projected is
/// impossible. The runtime builder cannot produce one: `display::consolidate`
/// aliases only keys of the events it is given, and `project` hands it only
/// the canonical ones (a redirected local event is skipped before it is pushed,
/// `fixture_links.rs`); its other two sources skip keys the links know. Every
/// builder goes through `with_projection`, which fails on such an input in
/// debug builds, so a builder that started to produce one fails the scenarios
/// that run it.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "a key is both redirected and projected")]
fn a_key_both_redirected_and_projected_is_refused() {
    let records = [
        record("game-a", Some(1)),
        record("game-b", Some(2)),
        record("game-t", Some(9)),
    ];
    let [a, b, t] = records.clone().map(|record| record.key);
    let links = EventLinks::from_verified(&records, &[link(&records[1], &records[0])]);
    assert_eq!(links.canonical(&b), Some(&a), "b is redirected to a");
    let _ = links.with_projection([(b, t)].into());
}

#[test]
fn a_redirected_key_and_a_projected_key_can_share_a_game() {
    // The allowed shape: b is redirected to a, and a separate key u is
    // projected onto a; both are shown as a, forward and reverse alike.
    let records = [
        record("game-a", Some(1)),
        record("game-b", Some(2)),
        record("game-u", Some(3)),
    ];
    let [a, b, u] = records.clone().map(|record| record.key);
    let links = EventLinks::from_verified(&records, &[link(&records[1], &records[0])])
        .with_projection([(u.clone(), a.clone())].into());
    for key in [&b, &u] {
        assert_eq!(links.game_of(key), &a);
    }
    let mut shown = aliases(&links, &a);
    shown.sort();
    assert_eq!(shown, [b, u]);
}
