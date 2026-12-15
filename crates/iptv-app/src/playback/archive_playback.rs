//! Explicit archive choices keep their list and occurrence through authorization.
use crate::Playback;
use crate::playback::player::TuneGroup;
use iptv_core::guide::{Listing, Program, Schedule};
use iptv_guide::playback::Archive;
use iptv_presentation::lists::{ChannelList, ListId};
use std::rc::Rc;

impl Playback {
    /// Use the selected bounds for the replay timeline even when its guide cell
    /// now belongs to a different programme.
    pub(super) fn program(
        self,
        schedule: &dyn Schedule,
        channel: usize,
        now: impl FnOnce() -> i32,
    ) -> Program {
        match self {
            Playback::Live => schedule.program_at(channel, now()),
            Playback::CatchUp {
                window: Some(window),
                ..
            } => {
                let start = crate::kit::clock::minute_of(schedule, window.start);
                let end = crate::kit::clock::minute_of(schedule, window.end);
                Program {
                    start,
                    end: end.max(start.saturating_add(1)),
                }
            }
            Playback::CatchUp { start, .. } => schedule.program_at(channel, start),
        }
    }

    pub(super) fn listing(
        self,
        schedule: &dyn Schedule,
        channel: usize,
        program: Program,
    ) -> Option<Listing> {
        let Playback::CatchUp {
            window: Some(window),
            ..
        } = self
        else {
            return schedule.listing(channel, program);
        };
        iptv_guide::combined::epg_channel(schedule, channel)
            .and_then(|(epg, local)| epg.archive_listing(local, window))
            .or(Some(Listing::Gap))
    }
}

pub(crate) struct Choice {
    list: ListId,
    playing_context: bool,
    pending: crate::playback::player::PendingArchive,
    end: i64,
}

// Match the instant used by EpgSchedule::program_at. A gap or a generated
// channel has no EPG occurrence and retains its existing minute-based path.
fn listing_window(schedule: &dyn Schedule, channel: usize, start: i32) -> Option<Archive> {
    let (epg, local) = iptv_guide::combined::epg_channel(schedule, channel)?;
    epg.archive_at(
        local,
        iptv_core::guide::unix_of(schedule, start).checked_add(59)?,
    )
}

impl Choice {
    pub(super) fn window(&self) -> Option<Archive> {
        self.pending.window
    }

    fn capture(
        schedule: &dyn Schedule,
        list: ListId,
        channel: usize,
        program: Program,
        playing_context: bool,
    ) -> Option<Self> {
        Some(Self {
            list,
            playing_context,
            pending: crate::playback::player::PendingArchive::capture(
                schedule,
                channel,
                program.start,
                0,
                listing_window(schedule, channel, program.start),
            )?,
            end: iptv_core::guide::unix_of(schedule, program.end),
        })
    }

    fn remap(
        &self,
        schedule: &dyn Schedule,
        now: i32,
        playing: Option<usize>,
    ) -> Option<(usize, Program)> {
        let (channel, start) = self.pending.remap_listing(schedule)?;
        let program = schedule.program_at(channel, start);
        if (self.playing_context && playing != Some(channel))
            || listing_window(schedule, channel, start) != self.window()
            || program.start != start
            || iptv_core::guide::unix_of(schedule, program.end) != self.end
            || !program.can_replay(now, schedule.catchup_days(channel))
        {
            return None;
        }
        Some((channel, program))
    }

    pub(crate) fn resolve(&self, ui: nsh_core::prelude::Owner) -> Option<(usize, Program)> {
        let schedule = crate::wiring::runtime_owner::schedule();
        self.resolve_in(ui, &*schedule, false)
    }

    pub(crate) fn resolve_handoff(&self, ui: nsh_core::prelude::Owner) -> Option<(usize, Program)> {
        let schedule = crate::wiring::runtime_owner::schedule();
        self.resolve_in(ui, &*schedule, true)
    }

    fn resolve_current(
        &self,
        ui: nsh_core::prelude::Owner,
        ticket: u64,
    ) -> Option<(usize, Program)> {
        if !ui.is_live() || crate::root::external_player::request_untracked(ui) != ticket {
            return None;
        }
        self.resolve(ui)
    }

    fn resolve_in(
        &self,
        ui: nsh_core::prelude::Owner,
        schedule: &dyn Schedule,
        handoff: bool,
    ) -> Option<(usize, Program)> {
        if !self.playing_context && crate::root::guide::list_id_untracked(ui, schedule) != self.list
        {
            return None;
        }
        let now = crate::root::guide::focus_now_untracked(ui);
        let mut playing = crate::root::player::playing_untracked(ui);
        if handoff
            && self.playing_context
            && playing.is_none()
            && let Some(authority) = self.pending.authority()
            && crate::playback::external_player::pending_target(ui).as_ref()
                == Some(&iptv_core::parental::Target::live(
                    authority.source(),
                    authority.channel().id.as_str(),
                ))
        {
            // The authorized handoff deliberately retires native playback.
            // Only its current, same-target transfer may bridge that boundary.
            playing = self.pending.remap(schedule).map(|(channel, _)| channel);
        }
        let (channel, program) = self.remap(schedule, now, playing)?;
        if self.playing_context {
            return Some((channel, program));
        }
        let entry = self.list.resolve(schedule)?;
        // Rebuild membership from current data: the mounted list can be waiting
        // for the same catalog publication to reach its own effect.
        let members = ChannelList::build(
            entry,
            schedule,
            &crate::guide::favorites::favorite_channels(),
            &crate::guide::favorites::recent_channels(),
        );
        members.row_of(channel)?;
        Some((channel, program))
    }

    pub(crate) fn external_context(&self, ui: nsh_core::prelude::Owner) -> bool {
        let schedule = crate::wiring::runtime_owner::schedule();
        let Some(entry) = self.list.resolve(&*schedule) else {
            return false;
        };
        let Some((channel, _)) = self.resolve_in(ui, &*schedule, false) else {
            return false;
        };
        crate::root::guide::list_id_untracked(ui, &*schedule) == self.list
            && ChannelList::build(
                entry,
                &*schedule,
                &crate::guide::favorites::favorite_channels(),
                &crate::guide::favorites::recent_channels(),
            )
            .row_of(channel)
            .is_some()
    }
}

pub(crate) fn select(
    ui: nsh_core::prelude::Owner,
    list: ListId,
    channel: usize,
    program: Program,
    playing_context: bool,
) {
    let Some(choice) = Choice::capture(
        &*crate::wiring::runtime_owner::schedule(),
        list,
        channel,
        program,
        playing_context,
    )
    .map(Rc::new) else {
        return;
    };
    let Some((channel, _)) = choice.resolve(ui) else {
        return;
    };
    if !crate::playback::player::allow_guide_channel(channel) {
        return;
    }
    let missing_handler = match crate::playback::external_player::open_archive(ui, choice.clone()) {
        crate::playback::external_player::Outcome::Handled => return,
        crate::playback::external_player::Outcome::Internal => None,
        crate::playback::external_player::Outcome::MissingHandler(list) => Some(list),
    };
    // Internal fallback uses the same captured choice after PIN entry. Ui::play
    // remains the internal player operation and still applies its own gates.
    crate::playback::external_player::cancel_pending(ui);
    let ticket = crate::root::external_player::request_untracked(ui);
    crate::playback::browse_playback::hold(ui);
    let guarded = choice.clone();
    let current = move || guarded.resolve_current(ui, ticket).is_some();
    let play = move || {
        let Some((channel, program)) = choice.resolve_current(ui, ticket) else {
            return;
        };
        let Some(player) = crate::root::player::try_player(ui) else {
            return;
        };
        let main = player.main();
        let session = main.health.with_untracked(|health| health.session());
        let playback = Playback::CatchUp {
            start: program.start,
            offset: 0,
            window: choice.window(),
        };
        crate::playback::player::play(ui, channel, playback, TuneGroup::Current);
        if ui.is_live()
            && main.health.with_untracked(|health| health.session()) != session
            && crate::root::player::playing_untracked(ui) == Some(channel)
            && crate::root::player::playback_untracked(ui) == playback
        {
            crate::root::chrome::apply(
                ui,
                crate::root::chrome::ChromeCommand::ApplyMode(
                    crate::kit::mode::Action::EnterFullscreen,
                ),
            );
            crate::root::panels::show_playing(ui);
            if let Some(list) = missing_handler {
                crate::playback::external_player::missing_handler(ui, list);
            }
        }
    };
    if let Some(target) = crate::root::live_tune::live_target(ui, channel) {
        crate::wiring::navigation::request_if(ui, target, current, play);
    } else {
        // The built-in generated guide has no provider or protected target.
        play();
    }
}

/// Authorizes a Sports guide replay against the same occurrence checks as
/// an ordinary guide choice. Sports starts the internal player so its
/// confirmation card can follow the admitted replay.
pub(crate) fn authorize_sports_listing(
    ui: nsh_core::prelude::Owner,
    channel: usize,
    program: Program,
    play: impl FnOnce(usize, Program, Option<Archive>) + 'static,
) {
    let schedule = crate::wiring::runtime_owner::schedule();
    let list = crate::root::guide::list_id_untracked(ui, &*schedule);
    let Some(choice) = Choice::capture(&*schedule, list, channel, program, false).map(Rc::new)
    else {
        return;
    };
    crate::playback::external_player::cancel_pending(ui);
    let ticket = crate::root::external_player::request_untracked(ui);
    let check = Rc::clone(&choice);
    let current = move || check.resolve_current(ui, ticket).is_some();
    let play = move || {
        if let Some((channel, program)) = choice.resolve_current(ui, ticket) {
            play(channel, program, choice.window());
        }
    };
    if let Some(target) = crate::root::live_tune::live_target(ui, channel) {
        crate::wiring::navigation::request_if(ui, target, current, play);
    } else {
        play();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_epg::{
        ChannelKey, EpgRef, FeedId, GuideStore, MatchKind, ProgramData, SourceBuilder, StoreOptions,
    };
    use iptv_guide::{EpgSchedule, playback::SourceAuthority};
    use iptv_providers::{
        SecretUrl,
        model::{M3uSourceConfig, SourceConfig},
    };

    const NOW: i64 = 1_800_000_000;

    fn guide(
        reversed: bool,
        epoch: i64,
        incarnation: &str,
        end: i64,
        changed_stream: bool,
    ) -> EpgSchedule {
        with_airings(
            reversed,
            epoch,
            incarnation,
            &[(NOW - 3600, end)],
            changed_stream,
        )
    }

    fn with_airings(
        reversed: bool,
        epoch: i64,
        incarnation: &str,
        airings: &[(i64, i64)],
        changed_stream: bool,
    ) -> EpgSchedule {
        let parsed = iptv_providers::m3u::parse_m3u(concat!(
            "#EXTM3U\n",
            "#EXTINF:-1 tvg-id=\"one\" group-title=\"Generated\" catchup=\"shift\" catchup-days=\"3\",One\nhttps://example.test/one.ts\n",
            "#EXTINF:-1 tvg-id=\"two\" group-title=\"Generated\" catchup=\"shift\" catchup-days=\"3\",Two\nhttps://example.test/two.ts\n",
        ));
        let mut channels = parsed.channels.items;
        let mut builder = SourceBuilder::new(FeedId(1), 0, StoreOptions::default(), NOW);
        let mut matches = std::collections::HashMap::new();
        for (channel, epg_id) in channels.iter().zip(["one", "two"]) {
            for &(start, end) in airings {
                builder.push_data(
                    epg_id,
                    &ProgramData {
                        start,
                        stop: Some(end),
                        title: if start.div_euclid(60) == end.div_euclid(60) {
                            "Generated short"
                        } else {
                            "Generated archive"
                        },
                        ..Default::default()
                    },
                );
            }
            matches.insert(
                ChannelKey::new(channel.id.as_str()),
                vec![EpgRef {
                    source: FeedId(1),
                    epg_id: epg_id.into(),
                    kind: MatchKind::TvgId,
                }],
            );
        }
        let mut store = GuideStore::new();
        store.replace_source(builder.finish());
        store.set_matches(matches);
        if changed_stream {
            channels[0].stream = iptv_providers::model::StreamLocator::Url {
                url: "https://example.test/replacement.ts".into(),
                headers: Vec::new(),
                properties: Vec::new(),
            };
        }
        if reversed {
            channels.reverse();
        }
        EpgSchedule::from_catalog(&parsed.groups, &channels, store, epoch).with_source_authority(
            Some(std::sync::Arc::new(SourceAuthority::new(
                7,
                incarnation.into(),
                SourceConfig::M3u(M3uSourceConfig {
                    location: SecretUrl::new("https://example.test/generated.m3u"),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            ))),
        )
    }

    #[test]
    fn replay_title_uses_the_exact_airing_when_the_next_listing_owns_the_minute() {
        let start = NOW - 3600;
        let end = start + 30;
        let guide = with_airings(false, NOW, "original", &[(start, end), (end, NOW)], false);
        let playback = Playback::CatchUp {
            start: guide.minute(start),
            offset: 0,
            window: Some(Archive { start, end }),
        };
        let cell = playback.program(&guide, 0, || 0);
        assert_eq!(
            guide.listing(0, guide.program_at(0, cell.start)),
            Some(Listing::Title("Generated archive".into()))
        );
        assert_eq!(
            playback.listing(&guide, 0, cell),
            Some(Listing::Title("Generated short".into()))
        );
        let replacement = with_airings(false, NOW, "original", &[(start, NOW)], false);
        assert_eq!(playback.listing(&replacement, 0, cell), Some(Listing::Gap));
    }

    #[test]
    fn same_title_replays_keep_exact_seconds_across_reorder_and_refuse_edited_bounds() {
        let start = NOW - 3600 + 45;
        let end = start + 60;
        let airings = [(start, end), (end, NOW - 1800)];
        let before = with_airings(false, NOW, "original", &airings, false);
        let program = before.program_at(0, before.minute(start));
        let choice = Choice::capture(&before, ListId::All, 0, program, false).unwrap();
        let window = Archive { start, end };
        assert_eq!(choice.window(), Some(window));
        assert_eq!(
            before.listing(0, program),
            Some(iptv_core::guide::Listing::Title("Generated archive".into()))
        );
        let cold =
            with_airings(true, NOW, "original", &airings, false).held_only(NOW - 900, NOW + 900);
        assert!(choice.pending.remap(&cold).is_some());
        assert!(!choice.pending.confirmed(&cold, 1, NOW));
        let clock = iptv_guide::playback::Clock {
            now: NOW,
            local_offset_secs: 0,
        };
        assert!(cold.resolve_archive(1, window, 0, clock).is_none());
        let moved = with_airings(true, NOW + 86400, "original", &airings, false);
        let (row, playback) = choice.pending.remap(&moved).unwrap();
        assert_eq!(row, 1);
        assert!(choice.pending.confirmed(&moved, row, NOW));
        assert!(!choice.pending.confirmed(&moved, row, start - 1));
        assert!(
            choice
                .pending
                .confirmed(&moved, row, start + 3 * iptv_epg::DAY)
        );
        // An offset at the end cannot silently start the next occurrence.
        assert!(
            moved
                .resolve_archive(row, window, end - start, clock)
                .is_none()
        );
        assert!(
            !choice
                .pending
                .confirmed(&moved, row, start + 3 * iptv_epg::DAY + 1)
        );
        assert_eq!(
            playback,
            Playback::CatchUp {
                start: moved.minute(start),
                offset: 0,
                window: Some(window)
            }
        );
        for (window, offset) in [
            (window, 0),
            (window, 7),
            (
                Archive {
                    start: end,
                    end: NOW - 1800,
                },
                0,
            ),
        ] {
            let source = moved
                .resolve_archive(row, window, offset, clock)
                .unwrap()
                .ready()
                .unwrap();
            assert!(
                source
                    .url
                    .contains(&format!("?utc={}&", window.start + offset))
            );
        }
        // Even an edit invisible at minute granularity invalidates the old pick.
        let edited = with_airings(
            true,
            NOW,
            "original",
            &[(start, end - 1), (end, NOW - 1800)],
            false,
        );
        assert_eq!(edited.program_at(1, edited.minute(start)), program);
        assert!(choice.pending.remap(&edited).is_none());
        assert!(edited.resolve_archive(1, window, 0, clock).is_none());
        let fresh = Archive {
            start,
            end: end - 1,
        };
        assert!(
            edited
                .resolve_archive(1, fresh, 0, clock)
                .unwrap()
                .ready()
                .is_some()
        );
    }

    #[test]
    fn guide_gap_binds_the_selected_stream_while_minute_retry_follows_the_same_source() {
        let before = with_airings(false, NOW, "original", &[], false);
        let gap = before.program_at(0, -60);
        let choice = Choice::capture(&before, ListId::All, 0, gap, false).unwrap();
        assert_eq!(choice.window(), None);
        assert_eq!(choice.remap(&before, 0, None), Some((0, gap)));
        let updated = with_airings(true, NOW, "original", &[], true);
        assert_eq!(before.channel_key(0), updated.channel_key(1));
        assert!(choice.remap(&updated, 0, None).is_none());
        assert_eq!(
            choice.pending.remap(&updated),
            Some((
                1,
                Playback::CatchUp {
                    start: gap.start,
                    offset: 0,
                    window: None,
                }
            ))
        );
        let changed_config =
            updated.with_source_authority(Some(std::sync::Arc::new(SourceAuthority::new(
                7,
                "original".into(),
                SourceConfig::M3u(M3uSourceConfig {
                    location: SecretUrl::new("https://example.test/changed.m3u"),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            ))));
        assert!(choice.pending.remap(&changed_config).is_none());
    }

    #[test]
    fn archive_choice_keeps_channel_and_utc_occurrence_across_reorder_and_epoch() {
        let before = guide(false, NOW, "original", NOW - 1800, false);
        let program = before.program_at(0, before.minute(NOW - 3600));
        let choice = Choice::capture(&before, ListId::All, 0, program, false).unwrap();
        let after = guide(true, NOW + 86400, "original", NOW - 1800, false);
        let (channel, remapped) = choice.remap(&after, after.minute(NOW), None).unwrap();
        assert_eq!(channel, 1);
        assert_eq!(after.channel_key(channel), before.channel_key(0));
        assert_eq!(
            iptv_core::guide::unix_of(&after, remapped.start),
            NOW - 3600
        );
        assert_eq!(iptv_core::guide::unix_of(&after, remapped.end), NOW - 1800);
    }

    #[test]
    fn archive_choice_keeps_the_selected_group_across_row_reorder_and_rejects_its_removal() {
        use crate::root::guide::GuideCommand;
        use crate::stores::fakes::playback_controllers_tests::with_fixture;
        use iptv_presentation::guide::Focus;
        use iptv_presentation::lists::{ALL, FIRST_GROUP, Opening};

        with_fixture(|fixture| {
            let install = |schedule: Rc<EpgSchedule>, names: &[&str], entry, row| {
                let key = schedule.channel_key(row).unwrap();
                schedule.set_organization(iptv_guide::Organization::default());
                schedule.set_group_lists(
                    names
                        .iter()
                        .map(|&name| (name.into(), name.into(), vec![key.clone()]))
                        .collect(),
                );
                fixture.runtime.set_test_schedule(schedule.clone());
                fixture.guide.command(GuideCommand::RestoreCatalog {
                    list: Rc::new(ChannelList::build(entry, &*schedule, &[], &[])),
                    focus: Focus::at(schedule.minute(NOW)),
                    default_row: false,
                    opening: Opening::Settled,
                });
            };

            let before = Rc::new(guide(false, NOW, "original", NOW - 1800, false));
            install(before.clone(), &["Archive", "Other"], FIRST_GROUP, 0);
            let program = before.program_at(0, before.minute(NOW - 3600));
            let choice = Choice::capture(
                &*before,
                ListId::of(FIRST_GROUP, &*before),
                0,
                program,
                false,
            )
            .unwrap();
            assert_eq!(choice.resolve(fixture.owner), Some((0, program)));

            let reordered = Rc::new(guide(true, NOW, "original", NOW - 1800, false));
            install(reordered.clone(), &["Other", "Archive"], FIRST_GROUP + 1, 1);
            assert_eq!(choice.resolve(fixture.owner), Some((1, program)));

            // A different group occupying the same row must not inherit the
            // pending pick even when it includes the same channel and airtime.
            install(
                reordered.clone(),
                &["Other", "Replacement"],
                FIRST_GROUP + 1,
                1,
            );
            assert!(choice.resolve(fixture.owner).is_none());
            install(reordered, &["Other"], ALL, 1);
            assert!(choice.resolve(fixture.owner).is_none());
            fixture.dispose();
        });
    }

    #[test]
    fn playing_context_keeps_its_target_without_borrowing_the_browse_list() {
        let schedule = guide(false, NOW, "original", NOW - 1800, false);
        let program = schedule.program_at(0, schedule.minute(NOW - 3600));
        let choice = Choice::capture(
            &schedule,
            ListId::Group("unrelated".into()),
            0,
            program,
            true,
        )
        .unwrap();
        assert_eq!(
            choice.remap(&schedule, schedule.minute(NOW), Some(0)),
            Some((0, program))
        );
        assert!(
            choice
                .remap(&schedule, schedule.minute(NOW), Some(1))
                .is_none()
        );
        assert!(
            choice
                .remap(&schedule, schedule.minute(NOW), None)
                .is_none()
        );
    }

    #[test]
    fn archive_choice_rejects_changed_occurrence_source_channel_and_guide_offset() {
        let before = guide(false, NOW, "original", NOW - 1800, false);
        let choice = Choice::capture(
            &before,
            ListId::All,
            0,
            before.program_at(0, before.minute(NOW - 3600)),
            false,
        )
        .unwrap();
        for after in [
            guide(false, NOW, "original", NOW - 1200, false),
            guide(false, NOW, "replacement", NOW - 1800, false),
            guide(false, NOW, "original", NOW - 1800, true),
        ] {
            assert!(choice.remap(&after, after.minute(NOW), None).is_none());
        }
        assert!(
            choice
                .remap(&before, before.minute(NOW + 4 * 86400), None)
                .is_none()
        );
        before.set_organization(iptv_guide::Organization {
            group_preferences: [(
                before.group_key(0),
                iptv_core::organization::GroupPreferences {
                    epg_offset_minutes: 15,
                    ..Default::default()
                },
            )]
            .into(),
            ..Default::default()
        });
        assert!(choice.remap(&before, before.minute(NOW), None).is_none());
    }
}
