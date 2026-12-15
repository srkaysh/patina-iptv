//! Typed EPG repository for guide configuration and read models.

use super::{Services, StoreError, catalog_in};
use crate::state::Matching;
use iptv_epg::{ChannelKey, GuideStore, UnixTime};
use iptv_import::EpgSourceConfig;
use iptv_library::{Choice, Current, SourceId};
use iptv_providers::ContentId;
use iptv_providers::model::{Channel, Group};
use iptv_search::{ChannelId, ProgramIndex, ProgramIndexBuilder};
use iptv_store_sqlite::{EpgOverride, EpgWindow, GuideChannel, GuideSource, Store};
use std::future::Future;

pub(crate) struct RebuiltSchedule {
    pub groups: Vec<Group>,
    pub channels: Vec<Channel>,
    pub guide: GuideStore,
    pub now: i64,
    pub source: SourceId,
    pub resume: bool,
}

pub(crate) struct SavedChoice {
    pub rebuilt: Option<Box<RebuiltSchedule>>,
    pub needs_refresh: bool,
}

fn held_window(window: iptv_guide::pages::PagedWindow) -> EpgWindow<'static> {
    EpgWindow {
        from: window.loaded_from,
        ..EpgWindow::from(0, 0)
    }
}

fn choice_overlay(choice: &Choice) -> Option<EpgOverride> {
    match choice {
        Choice::Automatic => None,
        Choice::NoGuide => Some(EpgOverride::Disabled),
        Choice::Channel { feed, epg_channel } => {
            Some(EpgOverride::for_feed(*feed, epg_channel.clone()))
        }
    }
}

fn choice_of(overlay: Option<EpgOverride>) -> Option<Choice> {
    match overlay {
        None => Some(Choice::Automatic),
        Some(EpgOverride::Disabled) => Some(Choice::NoGuide),
        Some(value @ EpgOverride::Xmltv { .. }) => match (value.feed(), value) {
            (Some(feed), EpgOverride::Xmltv { epg_channel, .. }) => {
                Some(Choice::Channel { feed, epg_channel })
            }
            // A legacy or non-feed override is not "Automatic"; leaving
            // `choice` as `None` lets selecting "Automatic" clear it.
            _ => None,
        },
    }
}

pub(crate) struct EpgRepo {
    pub(super) services: Services,
}

impl EpgRepo {
    pub(crate) async fn guide_sources_with_legacy_configs(
        self,
        source: SourceId,
    ) -> Result<(Vec<EpgSourceConfig>, Vec<GuideSource>), StoreError> {
        self.services
            .call(move |store| {
                let stored = store.epg_guide(source)?;
                let sources = store.guide_sources(source)?;
                let fallback = if sources.is_empty() {
                    stored.map(|guide| guide.configs()).unwrap_or_default()
                } else {
                    Vec::new()
                };
                Ok((fallback, sources))
            })
            .await
    }

    pub(crate) fn listing_starts(
        self,
        source: SourceId,
        cutoff: UnixTime,
    ) -> impl Future<Output = Result<std::collections::HashMap<ChannelKey, UnixTime>, StoreError>> + use<>
    {
        self.services
            .read(move |store| store.epg_listing_starts(source, cutoff))
    }

    pub(crate) async fn clear_guides(
        self,
        sources: Vec<(SourceId, Option<String>)>,
    ) -> Result<(bool, Vec<RebuiltSchedule>), StoreError> {
        self.services
            .call(move |store| {
                let mut deleted = true;
                let mut rebuilt = Vec::new();
                for (source, expected) in sources {
                    let result = match expected.as_deref() {
                        Some(expected) => store.delete_epg_if_current(source, expected),
                        None => store.delete_epg(source),
                    };
                    match result {
                        Ok(_) => {}
                        Err(StoreError::SourceNotFound(_)) if expected.is_some() => {
                            deleted = false;
                            continue;
                        }
                        Err(error) => {
                            log::warn!("iptv data: could not delete stored guide: {error}");
                            deleted = false;
                            continue;
                        }
                    }
                    if let Ok((groups, channels)) = catalog_in(store, source) {
                        rebuilt.push(RebuiltSchedule {
                            groups,
                            channels,
                            guide: GuideStore::default(),
                            now: crate::time::now_unix(),
                            source,
                            resume: false,
                        });
                    }
                }
                Ok((deleted, rebuilt))
            })
            .await
    }

    pub(crate) async fn repair_publication(
        self,
        id: String,
        keep: u32,
    ) -> Result<Option<Box<RebuiltSchedule>>, StoreError> {
        self.services
            .call(move |store| repair_publication_in(store, &id, keep))
            .await
    }

    pub(crate) fn current(
        self,
        source: SourceId,
        key: String,
    ) -> impl Future<Output = Result<Current, StoreError>> + use<> {
        self.services.read(move |store| {
            let overlay = store
                .channel(source, &ContentId::from_stored(&key))?
                .and_then(|row| row.epg_override);
            let has_overlay = overlay.is_some();
            let choice = choice_of(overlay);
            let bound = store.epg_binding(source, &ChannelKey::new(&key))?;
            Ok(Current {
                has_legacy_override: has_overlay && choice.is_none(),
                choice,
                bound,
            })
        })
    }

    pub(crate) fn guide_channels(
        self,
        source: SourceId,
    ) -> impl Future<Output = Result<Vec<GuideChannel>, StoreError>> + use<> {
        self.services
            .read(move |store| store.guide_channels(source))
    }

    pub(crate) fn save_choice(
        self,
        source: SourceId,
        expected: Option<String>,
        key: String,
        choice: Choice,
        keep_past_days: u32,
    ) -> impl Future<Output = Result<SavedChoice, StoreError>> + use<> {
        self.services.call(move |store| {
            save_and_rebind(
                store,
                source,
                expected.as_deref(),
                &key,
                &choice,
                keep_past_days,
            )
        })
    }

    pub(crate) async fn description(
        self,
        source: SourceId,
        key: ChannelKey,
        start: UnixTime,
    ) -> Result<Option<String>, StoreError> {
        self.services
            .read(move |store| store.epg_description(source, &key, start))
            .await
    }

    pub(crate) fn page_after_writes(
        &self,
        source: SourceId,
        window: iptv_guide::pages::PagedWindow,
    ) -> impl Future<Output = Result<GuideStore, StoreError>> + use<> {
        let epg_window = held_window(window);
        self.services
            .call(move |store| store.load_epg(source, &epg_window))
    }

    pub(crate) async fn authorized_page(
        &self,
        source: SourceId,
        incarnation: Option<String>,
        request: iptv_guide::pages::PageRequest,
    ) -> Result<GuideStore, StoreError> {
        self.services
            .read(move |store| {
                store.read_snapshot(|store| {
                    let Some(incarnation) = incarnation else {
                        return Err(StoreError::Unavailable(
                            "guide page has no source authority",
                        ));
                    };
                    if store.source(source)?.is_none()
                        || !store.source_policy(source)?.enabled
                        || store.source_incarnation(source)? != incarnation
                    {
                        return Err(StoreError::Unavailable("guide page source changed"));
                    }
                    store.load_epg(
                        source,
                        &EpgWindow {
                            from: request.from,
                            to: request.to,
                            ..EpgWindow::from(0, 0)
                        },
                    )
                })
            })
            .await
    }

    pub(crate) async fn program_index(
        self,
        sources: Vec<(SourceId, String, Vec<ChannelKey>, usize)>,
        rows: usize,
        from: UnixTime,
    ) -> Result<ProgramIndex, StoreError> {
        self.services
            .read(move |store| {
                store.read_snapshot(|store| {
                    let mut builder = ProgramIndexBuilder::new(rows);
                    for (source, incarnation, keys, offset) in sources {
                        if store.source_incarnation(source)? != incarnation {
                            return Err(StoreError::Unavailable(
                                "search source changed while indexing",
                            ));
                        }
                        for (channel, key) in keys.iter().enumerate() {
                            builder.set_identity(
                                channel + offset,
                                ChannelId::in_source(source.0, incarnation.clone(), key.as_str()),
                            );
                        }
                        store.for_each_epg_title(
                            source,
                            &keys,
                            from,
                            UnixTime::MAX,
                            |channel, start, stop, title| {
                                builder.push(channel + offset, start, stop, title)
                            },
                        )?;
                    }
                    Ok(builder.finish())
                })
            })
            .await
    }
}

fn rebuild_schedule(
    store: &Store,
    source: SourceId,
    groups: Vec<Group>,
    channels: Vec<Channel>,
    keep_past_days: u32,
) -> Result<Box<RebuiltSchedule>, StoreError> {
    let now = crate::time::now_unix();
    let window = crate::paging::window(now, keep_past_days);
    let epg_window = held_window(window);
    Ok(Box::new(RebuiltSchedule {
        guide: store.load_epg(source, &epg_window)?,
        groups,
        channels,
        now,
        source,
        resume: false,
    }))
}

fn save_and_rebind(
    store: &mut Store,
    source: SourceId,
    expected: Option<&str>,
    key: &str,
    choice: &Choice,
    keep_past_days: u32,
) -> Result<SavedChoice, StoreError> {
    let content = ContentId::from_stored(key);
    let overlay = choice_overlay(choice);
    match expected {
        Some(expected) => {
            store.set_epg_override_if_current(source, expected, &content, overlay.as_ref())?
        }
        None => store.set_epg_override(source, &content, overlay.as_ref())?,
    }
    let rebound = (|| -> Result<SavedChoice, StoreError> {
        let to = match choice {
            Choice::Automatic => {
                let key = ChannelKey::new(key);
                let cleared = match expected {
                    Some(expected) => {
                        store.clear_override_epg_binding_if_current(source, expected, &key)?
                    }
                    None => store.clear_override_epg_binding(source, &key)?,
                };
                let rebuilt = if cleared {
                    let (groups, channels) = catalog_in(store, source)?;
                    Some(rebuild_schedule(
                        store,
                        source,
                        groups,
                        channels,
                        keep_past_days,
                    )?)
                } else {
                    None
                };
                return Ok(SavedChoice {
                    rebuilt,
                    needs_refresh: true,
                });
            }
            Choice::NoGuide => None,
            Choice::Channel { feed, epg_channel } => Some((*feed, epg_channel.clone())),
        };
        let (groups, channels) = catalog_in(store, source)?;
        let overrides = store
            .epg_overrides(source)?
            .into_iter()
            .map(|(id, epg)| (ChannelKey::new(id.as_str()), epg.to_override()))
            .collect();
        let matching = Matching {
            channels: &channels,
            overrides: &overrides,
        };
        let fingerprint = matching.fingerprint();
        let key = ChannelKey::new(key);
        let rebound = match expected {
            Some(expected) => store.rebind_epg_if_current(
                source,
                expected,
                &key,
                to.as_ref().map(|(feed, channel)| (*feed, channel.as_str())),
                fingerprint,
            )?,
            None => store.rebind_epg(
                source,
                &key,
                to.as_ref().map(|(feed, channel)| (*feed, channel.as_str())),
                fingerprint,
            )?,
        };
        if !rebound {
            return Ok(SavedChoice {
                rebuilt: None,
                needs_refresh: true,
            });
        }
        Ok(SavedChoice {
            rebuilt: Some(rebuild_schedule(
                store,
                source,
                groups,
                channels,
                keep_past_days,
            )?),
            needs_refresh: false,
        })
    })();
    match rebound {
        Ok(saved) => Ok(saved),
        Err(error @ StoreError::SourceNotFound(_)) if expected.is_some() => Err(error),
        Err(error) => {
            log::warn!("iptv data: guide choice saved; cached guide could not be updated: {error}");
            Ok(SavedChoice {
                rebuilt: None,
                needs_refresh: true,
            })
        }
    }
}

fn repair_publication_in(
    store: &mut Store,
    id: &str,
    keep: u32,
) -> Result<Option<Box<RebuiltSchedule>>, StoreError> {
    let Some(iptv_store_sqlite::RepairPublication {
        commit,
        choices,
        config_changed,
    }) = store.guide_repair_publication(id)?
    else {
        return Err(StoreError::Unavailable("guide repair commit is missing"));
    };
    let revisions = store.guide_revisions(commit.source)?;
    if revisions.mapping != commit.mapping_revision
        || revisions.configuration != commit.configuration_revision
    {
        return Err(StoreError::Unavailable("guide repair was superseded"));
    }
    if config_changed || choices.iter().any(|(_, choice)| choice.is_none()) {
        return Ok(None);
    }
    for (_, choice) in &choices {
        if let Some(value @ EpgOverride::Xmltv { .. }) = choice {
            let Some(feed) = value.feed() else {
                return Ok(None);
            };
            if store
                .inspection_stored_feed_incarnation(commit.source, feed)?
                .is_none()
            {
                return Ok(None);
            }
        }
    }
    let cached = store
        .epg_guide(commit.source)?
        .is_some_and(|guide| guide.replaced_at.is_some());
    let (groups, channels) = catalog_in(store, commit.source)?;
    let overrides = store
        .epg_overrides(commit.source)?
        .into_iter()
        .map(|(key, value)| (ChannelKey::new(key.as_str()), value.to_override()))
        .collect();
    let fingerprint = Matching {
        channels: &channels,
        overrides: &overrides,
    }
    .fingerprint();
    let mut all = true;
    for (channel, choice) in choices {
        let selected = match &choice {
            Some(EpgOverride::Disabled) if !cached => continue,
            Some(EpgOverride::Disabled) => None,
            Some(value @ EpgOverride::Xmltv { epg_channel, .. }) => {
                value.feed().map(|feed| (feed, epg_channel.as_str()))
            }
            None => return Ok(None),
        };
        all &= store.rebind_epg(
            commit.source,
            &ChannelKey::new(channel.as_str()),
            selected,
            fingerprint,
        )?;
    }
    if !all {
        return Ok(None);
    }
    let now = crate::time::now_unix();
    Ok(Some(Box::new(RebuiltSchedule {
        guide: store.load_epg(
            commit.source,
            &held_window(crate::paging::window(now, keep)),
        )?,
        groups,
        channels,
        now,
        source: commit.source,
        resume: false,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_store_window_reads_from_the_held_day_through_the_future() {
        let window = crate::paging::window(1_800_000_123, 7);
        assert_eq!(held_window(window).from, window.loaded_from);
        assert_eq!(held_window(window).to, UnixTime::MAX);
    }

    #[test]
    fn saved_choice_survives_a_cached_guide_read_failure() {
        use iptv_providers::{
            SecretUrl,
            model::{M3uSourceConfig, Source, SourceConfig},
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("synthetic.sqlite");
        let mut store = Store::open(&path).unwrap();
        let source = store
            .add_source(&Source {
                name: "Synthetic guide choice".into(),
                config: SourceConfig::M3u(M3uSourceConfig {
                    location: SecretUrl::new("https://synthetic.invalid/list.m3u"),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            })
            .unwrap();
        // The preference can commit even when the cached guide is unreadable.
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection.execute_batch("DROP TABLE epg_bindings").unwrap();
        let saved = save_and_rebind(
            &mut store,
            source,
            None,
            "synthetic-channel",
            &Choice::NoGuide,
            7,
        )
        .unwrap();
        assert!(saved.rebuilt.is_none());
        assert!(saved.needs_refresh);
        assert!(
            store
                .epg_overrides(source)
                .unwrap()
                .iter()
                .any(|(key, value)| key.as_str() == "synthetic-channel"
                    && *value == EpgOverride::Disabled)
        );
    }

    #[test]
    fn choices_round_trip_through_the_overlay() {
        let feed = iptv_epg::FeedId(1001);
        for choice in [
            Choice::Automatic,
            Choice::NoGuide,
            Choice::Channel {
                feed,
                epg_channel: "news.test".into(),
            },
        ] {
            assert_eq!(choice_of(choice_overlay(&choice)), Some(choice));
        }
        // A key that names no feed (not written by this app) does not masquerade
        // as Automatic, so choosing Automatic can still clear the override.
        let other = EpgOverride::Xmltv {
            epg_source: "elsewhere".into(),
            epg_channel: "x".into(),
        };
        assert_eq!(choice_of(Some(other)), None);
    }

    #[test]
    fn switching_back_to_automatic_clears_override_and_stale_override_binding() {
        use iptv_epg::{EpgRef, FeedId, MatchKind, ProgramData, StoreOptions, XmltvProgram};
        use iptv_import::{EpgImport, GuideSink};
        use iptv_providers::{
            SecretUrl,
            model::{M3uSourceConfig, Source, SourceConfig},
        };
        use iptv_store_sqlite::{EpgFeedMeta, EpgStage};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("synthetic.sqlite");
        let mut store = Store::open(&path).unwrap();
        let source = store
            .add_source(&Source {
                name: "Synthetic guide choice".into(),
                config: SourceConfig::M3u(M3uSourceConfig {
                    location: SecretUrl::new("https://synthetic.invalid/list.m3u"),
                    user_agent: None,
                    referrer: None,
                    origin: None,
                }),
            })
            .unwrap();
        let feed = FeedId(1001);
        let now = 1_800_000_000;
        let mut stage = EpgStage::create_in(dir.path()).unwrap();
        stage
            .begin_feed(feed, 1, StoreOptions::default(), now)
            .unwrap();
        let program = XmltvProgram {
            channel: "alt.epg".into(),
            start: now,
            stop: Some(now + 3600),
            title: "Synthetic Show".into(),
            ..XmltvProgram::default()
        };
        stage
            .program("alt.epg", &ProgramData::from_xmltv(&program))
            .unwrap();
        stage.finish_feed().unwrap();
        let mut import = EpgImport::default();
        import.bindings.push((
            ChannelKey::new("ch-1"),
            EpgRef {
                source: feed,
                epg_id: "alt.epg".into(),
                kind: MatchKind::Override,
            },
        ));
        store
            .replace_epg(
                source,
                &mut stage,
                &import,
                &[EpgFeedMeta {
                    config: EpgSourceConfig::new(
                        feed,
                        SecretUrl::new("https://synthetic.invalid/g.xml"),
                    ),
                    fetched_at: now,
                    etag: None,
                    last_modified: None,
                    bytes: 64,
                }],
                42,
            )
            .unwrap();
        store
            .set_epg_override(
                source,
                &ContentId::from_stored("ch-1"),
                Some(&EpgOverride::for_feed(feed, "alt.epg")),
            )
            .unwrap();

        let saved =
            save_and_rebind(&mut store, source, None, "ch-1", &Choice::Automatic, 7).unwrap();
        assert!(
            saved.rebuilt.is_some(),
            "cleared override binding must rebuild the live schedule immediately"
        );
        assert!(
            saved.needs_refresh,
            "Automatic still requests a refresh to re-match automatically"
        );
        assert!(store.epg_overrides(source).unwrap().is_empty());
        assert_eq!(
            store.epg_binding(source, &ChannelKey::new("ch-1")).unwrap(),
            None
        );
        assert_eq!(
            store.epg_guide(source).unwrap().unwrap().match_fingerprint,
            Some(42),
            "fingerprint stays stale so the next refresh still re-matches automatically"
        );
    }
}
