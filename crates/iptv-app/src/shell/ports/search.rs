//! Live runtime and host adapter for [`SearchPort`].

use std::collections::BTreeSet;
use std::rc::Rc;

use iptv_core::guide::Schedule;
use iptv_epg::{ChannelKey, DAY, UnixTime};
use iptv_guide::{EpgSchedule, combined::CombinedSchedule};
use iptv_library::SourceId;
use iptv_runtime::Runtime;
use iptv_search::{
    ChannelHit, ChannelId, ChannelSearchOptions, ProgramHit, ProgramIndex, ProgramSearchOptions,
};
use nsh_core::time::Instant;

use crate::stores::ports::BoxFuture;
use crate::stores::search::SearchPort;

/// Where builds before the store kept the recent searches, as plaintext.
const LEGACY_HISTORY_FILE: &str = "search-history.json";

pub(crate) struct LiveSearchPort {
    runtime: Rc<Runtime>,
}

impl LiveSearchPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self { runtime }
    }
}

fn resolve_channel(
    runtime: &Runtime,
    identity: &ChannelId,
    schedule: &dyn Schedule,
) -> Option<usize> {
    let channel = runtime.resolve_search_channel(identity, schedule)?;
    (!schedule.channel_hidden(channel)).then_some(channel)
}

impl SearchPort for LiveSearchPort {
    fn is_desktop(&self) -> bool {
        crate::host::DESKTOP
    }

    fn search_history(&self) -> Vec<String> {
        self.runtime.search_history()
    }

    fn search_history_loaded(&self) -> bool {
        self.runtime.search_history_loaded()
    }

    fn search_history_matches(&self, list: &[String]) -> bool {
        self.runtime.search_history_matches(list)
    }

    fn clear_loaded_search_history(&self) {
        self.runtime.clear_loaded_search_history();
    }

    fn install_search_history(&self, list: Vec<String>) {
        self.runtime.install_search_history(list);
    }

    fn load_search_history(&self) -> BoxFuture<Result<Vec<String>, ()>> {
        let legacy = self.runtime.data_dir().join(LEGACY_HISTORY_FILE);
        let fut = iptv_runtime::commands::load_search_history(&self.runtime, legacy);
        Box::pin(async move {
            fut.await.map_err(|error| {
                log::warn!("iptv search: cannot read the recent searches: {error}");
            })
        })
    }

    fn clear_search_history(&self) -> BoxFuture<Result<(), ()>> {
        let legacy = self.runtime.data_dir().join(LEGACY_HISTORY_FILE);
        let fut = iptv_runtime::commands::clear_search_history(&self.runtime, legacy);
        Box::pin(async move { fut.await.map_err(|_| ()) })
    }

    fn save_search_history(&self, list: Vec<String>) -> BoxFuture<Result<(), ()>> {
        let fut = iptv_runtime::commands::save_search_history(&self.runtime, list);
        Box::pin(async move {
            fut.await.map_err(|error| {
                log::warn!("iptv search: could not save the recent searches: {error}");
            })
        })
    }

    fn prepare_search_channels(&self, version: u64) {
        let schedule = self.runtime.schedule();
        self.runtime.prepare_search_channels(version, &*schedule);
    }

    fn has_program_source(&self) -> bool {
        let schedule = self.runtime.schedule();
        let any = schedule.as_any();
        any.is_some_and(|s| {
            s.downcast_ref::<EpgSchedule>().is_some()
                || s.downcast_ref::<CombinedSchedule>().is_some()
        })
    }

    fn has_program_index(&self) -> bool {
        self.runtime.has_program_index()
    }

    fn begin_program_index(&self, version: u64) -> bool {
        self.runtime.begin_program_index(version)
    }

    fn finish_program_index(&self, version: u64) -> bool {
        self.runtime.finish_program_index(version)
    }

    fn build_program_index(&self) -> BoxFuture<Result<ProgramIndex, ()>> {
        let schedule = self.runtime.schedule();
        let rows = schedule.channel_count();
        let mut sources: Vec<(SourceId, String, Vec<ChannelKey>, usize)> = Vec::new();
        if let Some(all) = schedule
            .as_any()
            .and_then(|s| s.downcast_ref::<CombinedSchedule>())
        {
            let mut offset = 0;
            for part in all.sources() {
                let keys = (0..part.schedule.channel_count())
                    .filter_map(|c| part.schedule.channel(c).map(|c| c.key.clone()))
                    .collect();
                if part.schedule.channel_count() == 0 {
                    continue;
                }
                let Some(authority) = part
                    .schedule
                    .source_authority()
                    .filter(|authority| authority.source() == part.id)
                else {
                    log::warn!("iptv search: guide titles: Search source is unavailable");
                    return Box::pin(async { Err(()) });
                };
                sources.push((
                    SourceId(part.id),
                    authority.incarnation().to_owned(),
                    keys,
                    offset,
                ));
                offset += part.schedule.channel_count();
            }
        } else if let Some(epg) = schedule
            .as_any()
            .and_then(|s| s.downcast_ref::<EpgSchedule>())
        {
            let keys: Vec<_> = (0..rows)
                .map_while(|c| epg.channel(c).map(|g| g.key.clone()))
                .collect();
            let Some(source) = self
                .runtime
                .shown_source()
                .filter(|_| epg.loaded_from().is_some())
            else {
                let mut index = ProgramIndex::build(epg.store(), &keys);
                for channel in 0..rows {
                    if let Some(identity) =
                        self.runtime.search_channel_identity(&*schedule, channel)
                    {
                        index.set_identity(channel, identity);
                    }
                }
                return Box::pin(async move { Ok(index) });
            };
            let Some(authority) = epg
                .source_authority()
                .filter(|authority| authority.source() == source.0)
            else {
                log::warn!("iptv search: guide titles: Search source is unavailable");
                return Box::pin(async { Err(()) });
            };
            sources.push((source, authority.incarnation().to_owned(), keys, 0));
        } else {
            log::warn!("iptv search: guide titles: Search guide is unavailable");
            return Box::pin(async { Err(()) });
        }
        let keep = iptv_runtime::model::MAX_STORED_GUIDE_PAST_DAYS;
        let padding = i64::from(iptv_core::organization::GROUP_EPG_OFFSET_MAX) * 60;
        let wall = crate::time::wall_unix();
        let from: UnixTime = wall
            .saturating_sub(i64::from(keep).saturating_mul(DAY))
            .saturating_sub(padding);
        let started = Instant::now();
        let read = self.runtime.read_program_index(sources, rows, from);
        Box::pin(async move {
            match read.await {
                Ok(index) => {
                    log::info!(
                        "iptv search: indexed {} programs in {} ms",
                        index.program_count(),
                        started.elapsed().as_millis()
                    );
                    Ok(index)
                }
                Err(error) => {
                    log::warn!("iptv search: guide titles: {error}");
                    Err(())
                }
            }
        })
    }

    fn install_program_index(&self, index: ProgramIndex) {
        self.runtime.install_program_index(index);
    }

    fn release_program_index(&self) {
        self.runtime.release_program_index();
    }

    fn begin_search(&self) -> u64 {
        self.runtime.begin_search()
    }

    fn search_is_current(&self, ticket: u64) -> bool {
        self.runtime.search_is_current(ticket)
    }

    fn search_channels(
        &self,
        query: &str,
        favorites: &BTreeSet<usize>,
        limit: usize,
    ) -> Vec<ChannelHit> {
        let schedule = self.runtime.schedule();
        let mut channels = self.runtime.search_channels(
            query,
            favorites,
            ChannelSearchOptions {
                favorites_first: true,
                limit,
            },
        );
        channels.retain_mut(|hit| {
            let Some(channel) = resolve_channel(&self.runtime, &hit.identity, &*schedule) else {
                return false;
            };
            hit.channel = channel;
            true
        });
        channels
    }

    fn search_programs(
        &self,
        query: &str,
        favorites: &BTreeSet<usize>,
        past_without_replay: bool,
        limit: usize,
    ) -> Vec<ProgramHit> {
        let schedule = self.runtime.schedule();
        let days = |c: usize| schedule.catchup_days(c);
        let visible = |c: usize| !schedule.channel_hidden(c);
        let opts = ProgramSearchOptions {
            visible: Some(&visible),
            include_past_without_catchup: past_without_replay,
            catchup_days: Some(&days),
            look_back: i64::from(iptv_runtime::model::MAX_STORED_GUIDE_PAST_DAYS) * 86_400,
            favorites: Some(favorites),
            favorites_first: true,
            limit,
            ..Default::default()
        };
        let wall = crate::time::wall_unix();
        let mut programs = self.runtime.search_programs(query, wall, &*schedule, opts);
        programs.retain_mut(|hit| {
            let Some(channel) = resolve_channel(&self.runtime, &hit.identity, &*schedule) else {
                return false;
            };
            hit.channel = channel;
            true
        });
        programs
    }

    fn resolve_result_channel(&self, id: &ChannelId) -> Option<usize> {
        let schedule = self.runtime.schedule();
        resolve_channel(&self.runtime, id, &*schedule)
    }

    fn program_timing(&self, channel: usize) -> (UnixTime, u8) {
        (
            crate::time::wall_unix(),
            self.runtime.schedule().catchup_days(channel),
        )
    }

    fn channel_info(&self, id: &ChannelId) -> Option<(usize, u32, String)> {
        let schedule = self.runtime.schedule();
        let c = self.runtime.resolve_search_channel(id, &*schedule)?;
        Some((c, schedule.channel_number(c), schedule.channel_name(c)))
    }

    fn channel_name(&self, channel: usize) -> String {
        self.runtime.schedule().channel_name(channel)
    }

    fn guide_epoch(&self) -> UnixTime {
        self.runtime.schedule().epoch_unix()
    }

    fn format_clock_minute(&self, minute: i32, now_minute: i32) -> String {
        let schedule = self.runtime.schedule();
        let now = iptv_core::guide::unix_of(&*schedule, now_minute);
        let unix = iptv_core::guide::unix_of(&*schedule, minute);
        iptv_presentation::clock::label(
            unix,
            now,
            crate::host::offset_minutes,
            crate::kit::i18n::clock_style(),
        )
    }
}
