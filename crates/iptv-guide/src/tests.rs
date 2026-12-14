use iptv_core::guide::GroupName;
use iptv_core::guide::Listing;
use iptv_core::guide::{Airing, Program, Schedule, now_minute};
use iptv_epg::{
    ChannelKey, FeedId, GuideStore, MatchIndex, Overrides, ParseOptions, PlaylistChannel,
    SourceBuilder, StoreOptions, parse_xmltv,
};
use iptv_providers::m3u::parse_m3u;

use super::{EpgSchedule, GuideChannel};

use crate::test_support::schedule::{
    NOW, mid_minute_schedule, schedule, store_for, store_from, store_with, xmltv,
};

#[test]
fn a_program_starting_mid_minute_owns_that_minute() {
    let s = mid_minute_schedule();
    let second = s.program_at(0, 30);
    assert_eq!(
        s.listing(0, second),
        Some(Listing::Title("Second".into())),
        "the minute it starts in"
    );
    assert_eq!(second, Program { start: 30, end: 60 });
    let first = s.program_at(0, 29);
    assert_eq!(s.listing(0, first), Some(Listing::Title("First".into())));
    assert_eq!(first.end, 30, "cells meet without overlapping");
    let cells = s.programs_between(0, 0, 60);
    assert_eq!(cells, vec![first, second]);
}

#[test]
fn recording_target_matches_a_short_cell_starting_late_in_the_minute() {
    use iptv_providers::model::{M3uSourceConfig, SourceConfig};
    let authority = crate::playback::SourceAuthority::new(
        1,
        "generated".into(),
        SourceConfig::M3u(M3uSourceConfig {
            location: iptv_providers::SecretUrl::new("https://example.test/guide.m3u"),
            user_agent: None,
            referrer: None,
            origin: None,
        }),
    );
    let schedule = crate::test_support::schedule::consecutive_programs(45, 105)
        .with_source_authority(Some(authority.into()));
    let cell = schedule.program_at(0, 0);
    assert_eq!(cell, Program { start: 0, end: 1 });
    let target = schedule.recording_target(0, 0, "Gap").unwrap();
    assert!(
        matches!(target.listing, iptv_core::recording::AiringListing::Title(title) if title == "Second")
    );
    assert_eq!(target.original.start, NOW + 45);
    assert_eq!(target.original.end, NOW + 105);
    assert_eq!(
        schedule.listing(0, cell),
        Some(Listing::Title("Second".into()))
    );
}

#[test]
fn real_programs_map_to_guide_minutes_with_titles_and_descriptions() {
    let s = schedule();
    let p = s.program_at(0, 0);
    assert_eq!(
        p,
        Program {
            start: -30,
            end: 30
        }
    );
    assert_eq!(s.listing(0, p), Some(Listing::Title("Alpha News".into())));
    assert_eq!(s.description(0, p).as_deref(), Some("About Alpha News."));
    assert_eq!(s.catchup_days(0), 3);
}

#[test]
fn descriptions_left_out_of_memory_come_from_the_lookup() {
    let a = ChannelKey::new("a");
    let store = store_with(&[(&a, Some("a.test"), "Alpha")], false);
    let ch = GuideChannel {
        key: a,
        name: "Alpha".to_owned(),
        number: 1,
        catchup_days: 0,
    };
    let plain = EpgSchedule::new(vec![("News".to_owned(), vec![ch.clone()])], store, NOW);
    let p = plain.program_at(0, 0);
    assert_eq!(plain.description(0, p), None);
    let store = store_with(&[(&ch.key, Some("a.test"), "Alpha")], false);
    let lazy = EpgSchedule::new(vec![("News".to_owned(), vec![ch])], store, NOW)
        .with_description_lookup(|key, start| Some(format!("{key} at {}", start - NOW)));
    assert_eq!(lazy.description(0, p).as_deref(), Some("a at -1800"));
    // No program there: nothing to look up.
    assert_eq!(lazy.description(0, lazy.program_at(0, 70)), None);
}

#[test]
fn gaps_are_filled_with_slots_clipped_to_neighbors() {
    let s = schedule();
    let gap = s.program_at(0, 70);
    assert_eq!(
        gap,
        Program { start: 60, end: 90 },
        "between Alpha Talk and Alpha Late"
    );
    assert_eq!(s.listing(0, gap), Some(Listing::Gap));
    assert_eq!(
        s.program_at(1, 10),
        Program { start: 0, end: 60 },
        "no EPG: hour slots"
    );
}

#[test]
fn programs_in_a_window_are_contiguous() {
    let s = schedule();
    for ch in 0..2 {
        let ps = s.programs_between(ch, -30, 150);
        assert!(
            ps.first().unwrap().start <= -30 && ps.last().unwrap().end >= 120,
            "{ps:?}"
        );
        for w in ps.windows(2) {
            assert_eq!(w[0].end, w[1].start, "channel {ch}: {ps:?}");
        }
    }
    let alpha = s.programs_between(0, -30, 150);
    assert_eq!(
        alpha,
        [
            Program {
                start: -30,
                end: 30
            },
            Program { start: 30, end: 60 },
            Program { start: 60, end: 90 },
            Program {
                start: 90,
                end: 120
            },
        ]
    );
}

#[test]
fn a_catalog_becomes_grouped_channels() {
    let m3u = parse_m3u(
        "#EXTM3U\n\
         #EXTINF:-1 tvg-id=\"a.test\" group-title=\"News\" catchup=\"default\" catchup-days=\"2\" catchup-source=\"http://archive.example.com/a?utc={utc}\",Alpha\n\
         http://live.example.com/a.m3u8\n\
         #EXTINF:-1 group-title=\"Kids\" tvg-logo=\"http://logos.example.com/k.png\",Kappa\n\
         http://live.example.com/k.m3u8\n\
         #EXTINF:-1 group-title=\"News\",Beta\n\
         http://live.example.com/b.m3u8\n\
         #EXTINF:-1,Loose\n\
         http://live.example.com/l.m3u8\n",
    );
    let s = EpgSchedule::from_catalog(&m3u.groups, &m3u.channels.items, GuideStore::new(), NOW);
    let names: Vec<_> = (0..s.group_count()).map(|g| s.group_label(g)).collect();
    assert_eq!(
        names,
        [
            GroupName::Named("News".into()),
            GroupName::Named("Kids".into()),
            GroupName::Ungrouped,
        ]
    );
    assert_eq!(s.group_start(1), 2);
    let channels: Vec<String> = (0..s.channel_count()).map(|c| s.channel_name(c)).collect();
    assert_eq!(channels, ["Alpha", "Beta", "Kappa", "Loose"]);
    assert_eq!(s.catchup_days(0), 2);
    assert_eq!(s.catchup_days(1), 0);
    // "All channels" lists them as the playlist does.
    assert_eq!(s.playlist_order(), [0, 2, 1, 3]);
    assert_eq!(
        s.channel_logo(2).as_deref(),
        Some("http://logos.example.com/k.png")
    );
    assert_eq!(s.channel_logo(0), None);
}

#[test]
fn the_concrete_schedule_is_reachable_behind_the_trait() {
    let s: std::rc::Rc<dyn Schedule> = std::rc::Rc::new(schedule());
    let epg = s.as_any().and_then(|a| a.downcast_ref::<EpgSchedule>());
    assert!(epg.is_some_and(|e| e.channel(0).is_some()));
    let synthetic: &dyn Schedule = &iptv_core::guide::SyntheticSchedule;
    assert!(synthetic.as_any().is_none());
}

#[test]
fn the_epoch_is_the_import_hour_and_now_follows_the_wall_clock() {
    let (a, b) = (ChannelKey::new("a"), ChannelKey::new("b"));
    let store = store_for(&[(&a, Some("a.test"), "Alpha"), (&b, None, "Beta")]);
    let ch = |key, number| GuideChannel {
        key,
        name: String::new(),
        number,
        catchup_days: 0,
    };
    // Imported 25 minutes and 13 seconds past the hour.
    let s = EpgSchedule::new(
        vec![("News".to_owned(), vec![ch(a, 7), ch(b, 8)])],
        store,
        NOW + 25 * 60 + 13,
    );
    assert_eq!((s.epoch(), s.epoch_unix()), (NOW, NOW));
    assert!(s.follows_wall_clock());
    assert_eq!((s.minute(NOW + 90), s.unix(-30)), (1, NOW - 1800));
    // Programs keep their minutes from the epoch, whatever the time now.
    let news = Program {
        start: -30,
        end: 30,
    };
    assert_eq!(s.program_at(0, 0), news);
    let now = now_minute(&s, NOW + 25 * 60 + 13, 0);
    assert_eq!(now, 25);
    assert_eq!(news.airing(now), Airing::Live);
    // Five minutes later the next program is live without a rebuild.
    let later = now_minute(&s, NOW + 30 * 60, 0);
    assert_eq!(news.airing(later), Airing::Ended);
    assert_eq!((s.channel_number(0), s.channel_number(1)), (7, 8));
}

#[test]
fn catchup_urls_carry_epoch_times_and_numbers_come_from_the_playlist() {
    let m3u = parse_m3u(
        "#EXTM3U\n\
         #EXTINF:-1 group-title=\"Kids\",Kappa\n\
         http://live.example.com/k.m3u8\n\
         #EXTINF:-1 tvg-chno=\"42\" group-title=\"News\" catchup=\"default\" catchup-days=\"2\" catchup-source=\"http://archive.example.com/a?utc={utc}&end={utcend}&now={lutc}\",Alpha\n\
         http://live.example.com/a.m3u8\n\
         #EXTINF:-1 group-title=\"News\",Beta\n\
         http://live.example.com/b.m3u8\n",
    );
    let s = EpgSchedule::from_catalog(
        &m3u.groups,
        &m3u.channels.items,
        GuideStore::new(),
        NOW + 600,
    );
    let names: Vec<_> = (0..s.channel_count()).map(|c| s.channel_name(c)).collect();
    assert_eq!(names, ["Kappa", "Alpha", "Beta"]);
    let numbers: Vec<u32> = (0..s.channel_count())
        .map(|c| s.channel_number(c))
        .collect();
    assert_eq!(numbers, [1, 42, 3], "tvg-chno, else the playlist position");
    let past = Program {
        start: -120,
        end: -60,
    };
    let url = s.catchup_url(1, past, 15).expect("archived program");
    assert_eq!(
        url,
        format!(
            "http://archive.example.com/a?utc={}&end={}&now={}",
            NOW - 7200,
            NOW - 3600,
            NOW + 900
        )
    );
    // A seek 10 minutes in opens the archive from there to the same end.
    let sought = s
        .resolve_from(1, Some(past), 600, s.clock_at(15))
        .ready()
        .expect("archived program");
    assert_eq!(
        sought.url,
        format!(
            "http://archive.example.com/a?utc={}&end={}&now={}",
            NOW - 7200 + 600,
            NOW - 3600,
            NOW + 900
        )
    );
}

#[test]
fn titles_stored_with_superscript_badges_show_them_as_words() {
    // A guide stored before import folded badges: the title still carries
    // "ᴸᶦᵛᵉ", which the guide, header, info card and play bar show as text.
    let mut parsed = parse_xmltv(xmltv().as_bytes(), ParseOptions::default()).expect("parses");
    parsed.programs[0].title = "Alpha Newsᴸᶦᵛᵉ".to_owned();
    let mut builder = SourceBuilder::new(FeedId(1), 0, StoreOptions::default(), NOW);
    parsed
        .channels
        .into_iter()
        .for_each(|c| builder.push_channel(c));
    parsed
        .programs
        .into_iter()
        .for_each(|p| builder.push_program(p));
    let source = builder.finish();
    let a = ChannelKey::new("a");
    let mut index = MatchIndex::new();
    index.add_source(source.id(), source.priority(), source.channels());
    let matched = index.match_channels(
        [PlaylistChannel {
            key: &a,
            tvg_id: Some("a.test"),
            name: "Alpha",
            tvg_name: None,
        }],
        &Overrides::default(),
    );
    let mut store = GuideStore::new();
    store.replace_source(source);
    store.set_matches(matched.matches);
    let channel = GuideChannel {
        key: a,
        name: "Alpha".to_owned(),
        number: 0,
        catchup_days: 0,
    };
    let s = EpgSchedule::new(vec![("News".to_owned(), vec![channel])], store, NOW);
    assert_eq!(
        s.listing(0, s.program_at(0, 0)),
        Some(Listing::Title("Alpha News Live".into()))
    );
    assert_eq!(
        s.listing(0, s.program_at(0, 45)),
        Some(Listing::Title("Alpha Talk".into()))
    );
}

/// A store cannot hold a group id twice, but the constructor must not
/// depend on that: a repeated id is one group, and every group has
/// exactly one key, one name and one first channel.
#[test]
fn a_repeated_group_id_keeps_keys_names_and_starts_together() {
    let m = parse_m3u(
        "#EXTM3U\n\
         #EXTINF:-1 group-title=\"News\",A\nhttp://example.test/a\n\
         #EXTINF:-1 group-title=\"Sport\",B\nhttp://example.test/b\n\
         #EXTINF:-1 group-title=\"News\",C\nhttp://example.test/c\n\
         #EXTINF:-1,D\nhttp://example.test/d\n",
    );
    let (news, sport) = (m.groups[0].clone(), m.groups[1].clone());
    let mut again = news.clone();
    again.name = "News again".to_owned();
    let repeated = [news.clone(), again, sport.clone(), sport.clone()];
    let s = EpgSchedule::from_catalog(&repeated, &m.channels.items, GuideStore::new(), NOW);
    let plain = EpgSchedule::from_catalog(&m.groups, &m.channels.items, GuideStore::new(), NOW);

    let groups = |s: &EpgSchedule| {
        (0..s.group_count())
            .map(|g| (s.group_key(g), s.group_label(g), s.group_channels(g)))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        groups(&s),
        [
            (
                news.id.as_str().to_owned(),
                GroupName::Named("News".into()),
                vec![0, 1]
            ),
            (
                sport.id.as_str().to_owned(),
                GroupName::Named("Sport".into()),
                vec![2]
            ),
            ("__other__".to_owned(), GroupName::Ungrouped, vec![3]),
        ]
    );
    assert_eq!(groups(&s), groups(&plain), "the repeats add nothing");
    assert_eq!(
        (
            s.group_keys.len(),
            s.group_names.len(),
            s.group_starts.len()
        ),
        (3, 3, 3)
    );

    // Arranging the groups walks every key and reads its name: with more
    // keys than names this indexed past the end.
    s.set_organization(super::Organization {
        channels: Vec::new(),
        groups: vec![(
            sport.id.as_str().to_owned(),
            "Sport first".to_owned(),
            false,
        )],
        ..Default::default()
    });
    assert_eq!(
        (0..s.group_count())
            .map(|g| s.group_label(g))
            .collect::<Vec<_>>(),
        [
            GroupName::Named("Sport first".into()),
            GroupName::Named("News".into()),
            GroupName::Ungrouped
        ]
    );
}

/// A schedule prepared on another thread is the one organized in place.
#[test]
fn a_prepared_schedule_crosses_threads_and_matches_one_organized_in_place() {
    use super::Organization;
    fn send<T: Send>(value: T) -> T {
        value
    }
    let parsed = parse_m3u(
        "#EXTM3U\n\
         #EXTINF:-1 tvg-id=\"a\" group-title=\"News\",Alpha\nhttp://example.test/a\n\
         #EXTINF:-1 tvg-id=\"b\" group-title=\"Sport\",Beta\nhttp://example.test/b\n\
         #EXTINF:-1 tvg-id=\"c\" group-title=\"News\",Gamma\nhttp://example.test/c\n",
    );
    let (groups, channels) = (parsed.groups, parsed.channels.items);
    let id = |n: usize| channels[n].id.as_str().to_owned();
    let organization = Organization {
        channels: vec![
            (id(2), "Renamed".into(), false),
            (id(0), "Alpha".into(), true),
        ],
        groups: vec![(groups[1].id.as_str().to_owned(), "Games".into(), false)],
        ..Default::default()
    };
    let lists = vec![("mine".to_owned(), "Mine".to_owned(), vec![id(2), id(1)])];
    let in_place = EpgSchedule::from_catalog(&groups, &channels, GuideStore::default(), NOW);
    in_place.set_organization(organization.clone());
    in_place.set_group_lists(lists.clone());
    let (g, c) = (groups.clone(), channels.clone());
    let prepared = std::thread::spawn(move || {
        send(EpgSchedule::prepare(
            &g,
            &c,
            GuideStore::default(),
            NOW,
            Some((organization, lists)),
        ))
    })
    .join()
    .unwrap();
    let prepared = EpgSchedule::from_prepared(prepared);
    let view = |s: &EpgSchedule| {
        (
            (0..s.channel_count())
                .map(|c| (s.channel_name(c), s.channel_hidden(c), s.channel_key(c)))
                .collect::<Vec<_>>(),
            (0..s.group_count())
                .map(|g| (s.group_key(g), s.group_label(g), s.group_channels(g)))
                .collect::<Vec<_>>(),
            s.playlist_order(),
        )
    };
    assert_eq!(view(&prepared), view(&in_place));
    assert_eq!(
        prepared.channel_name(prepared.find_channel(&id(2)).unwrap()),
        "Renamed"
    );
    let plain = EpgSchedule::prepare(&groups, &channels, GuideStore::default(), NOW, None);
    let plain = EpgSchedule::from_prepared(plain);
    let fresh = EpgSchedule::from_catalog(&groups, &channels, GuideStore::default(), NOW);
    assert_eq!(view(&plain), view(&fresh));
}

#[test]
fn a_listing_distinguishes_a_title_from_a_gap_and_a_missing_row() {
    let schedule = schedule();
    assert_eq!(
        schedule.listing(1, schedule.program_at(1, 0)),
        Some(Listing::Gap)
    );
    assert_eq!(schedule.listing(2, Program { start: 0, end: 60 }), None);
    for title in ["No information", "Loading…"] {
        let key = ChannelKey::new("a");
        let xml = xmltv().replace("Alpha News", title);
        let store = store_from(&xml, &[(&key, Some("a.test"), "Alpha")], true);
        let schedule = EpgSchedule::new(
            vec![(
                "Other".into(),
                vec![GuideChannel {
                    key,
                    name: "Alpha".into(),
                    number: 1,
                    catchup_days: 0,
                }],
            )],
            store,
            NOW,
        );
        assert_eq!(
            schedule.listing(0, schedule.program_at(0, 0)),
            Some(Listing::Title(title.into()))
        );
        assert_eq!(schedule.group_label(0), GroupName::Named("Other".into()));
    }
}

#[test]
fn imported_group_names_stay_opaque_even_under_the_reserved_key() {
    for name in ["Other", "Category 1"] {
        let mut parsed = parse_m3u(&format!(
            "#EXTM3U\n#EXTINF:-1 group-title=\"{name}\",Synthetic Channel\nhttps://synthetic.example.test/live\n",
        ));
        parsed.groups[0].id = iptv_providers::id::GroupId::from_stored("__other__");
        parsed.channels.items[0].groups = vec![parsed.groups[0].id.clone()];
        let schedule = EpgSchedule::from_catalog(
            &parsed.groups,
            &parsed.channels.items,
            GuideStore::new(),
            NOW,
        );
        assert_eq!(schedule.group_label(0), GroupName::Named(name.into()));
    }
}

#[test]
fn the_generated_ungrouped_bucket_retains_its_identity_through_preparation() {
    let parsed = parse_m3u(
        "#EXTM3U\n#EXTINF:-1,Synthetic Ungrouped Channel\nhttps://synthetic.example.test/live\n",
    );
    let schedule = EpgSchedule::from_catalog(
        &parsed.groups,
        &parsed.channels.items,
        GuideStore::new(),
        NOW,
    );
    assert_eq!(schedule.group_label(0), GroupName::Ungrouped);
    schedule.set_organization(super::Organization::default());
    assert_eq!(schedule.group_label(0), GroupName::Ungrouped);

    let schedule = EpgSchedule::from_prepared(EpgSchedule::prepare(
        &parsed.groups,
        &parsed.channels.items,
        GuideStore::new(),
        NOW,
        None,
    ));
    assert_eq!(schedule.group_label(0), GroupName::Ungrouped);
    for name in ["Renamed", "Other"] {
        schedule.set_organization(super::Organization {
            groups: vec![("__other__".into(), name.into(), false)],
            ..Default::default()
        });
        assert_eq!(schedule.group_label(0), GroupName::Named(name.into()));

        schedule.set_group_lists(vec![(
            "__other__".into(),
            name.into(),
            vec![parsed.channels.items[0].id.as_str().to_owned()],
        )]);
        assert_eq!(schedule.group_label(0), GroupName::Named(name.into()));
    }
    schedule.set_organization(super::Organization::default());
    assert_eq!(schedule.group_label(0), GroupName::Ungrouped);
}

#[test]
fn a_group_clock_correction_does_not_shift_shared_guide_bindings() {
    use iptv_core::organization::GroupPreferences;

    let parsed = parse_m3u(
        "#EXTM3U\n\
         #EXTINF:-1 tvg-id=\"a.test\" group-title=\"Generated A\",Alpha\n\
         http://example.test/alpha\n\
         #EXTINF:-1 tvg-id=\"a.test\" group-title=\"Generated B\",Beta\n\
         http://example.test/beta\n",
    );
    let groups = parsed.groups;
    let channels = parsed.channels.items;
    let a = ChannelKey::new(channels[0].id.as_str());
    let b = ChannelKey::new(channels[1].id.as_str());
    let guide = store_for(&[(&a, Some("a.test"), "Alpha"), (&b, Some("a.test"), "Beta")]);
    let schedule = EpgSchedule::from_catalog(&groups, &channels, guide, NOW);
    schedule.set_organization(super::Organization {
        group_preferences: [(
            groups[0].id.as_str().to_owned(),
            GroupPreferences {
                epg_offset_minutes: 45,
                ..GroupPreferences::default()
            },
        )]
        .into_iter()
        .collect(),
        ..Default::default()
    });
    assert_eq!(schedule.listing_start(0), Some(15));
    assert_eq!(schedule.listing_start(1), Some(-30));
    let shifted = schedule.program_at(0, 15);
    assert_eq!(shifted, Program { start: 15, end: 75 });
    assert_eq!(
        schedule.listing(0, shifted),
        Some(Listing::Title("Alpha News".into()))
    );
    assert_eq!(
        schedule.description(0, shifted).as_deref(),
        Some("About Alpha News.")
    );
    assert_eq!(
        schedule.stored_epg_time(0, schedule.unix(15)),
        schedule.unix(-30)
    );
    assert_eq!(
        schedule.program_at(1, 0),
        Program {
            start: -30,
            end: 30
        }
    );
}
