//! Live runtime port for [`crate::stores::guide_assign::GuideAssignStore`].
//!
//! Holds the window's `Rc<Runtime>` explicitly (no ambient `runtime()` or
//! `schedule()` calls) and imports no feature pages.

use std::rc::Rc;

use iptv_runtime::Runtime;
use iptv_runtime::data::assign;
use iptv_runtime::model::SourceId;

use crate::kit::guide_source;
use crate::stores::guide_assign::{GuideAssignPort, LoadedGuideData, ResolvedChannel};
use crate::stores::ports::BoxFuture;

pub(crate) struct LiveGuideAssignPort(Rc<Runtime>);

impl LiveGuideAssignPort {
    pub(crate) fn new(runtime: Rc<Runtime>) -> Self {
        Self(runtime)
    }
}

impl GuideAssignPort for LiveGuideAssignPort {
    fn resolve_channel(&self, channel: usize) -> Option<ResolvedChannel> {
        let schedule = self.0.schedule();
        resolve_live_channel(&*schedule, channel, |playlist| {
            self.0.playlist_incarnation(playlist)
        })
    }

    fn load(&self, playlist: SourceId, key: String) -> BoxFuture<LoadedGuideData> {
        let rt = Rc::clone(&self.0);
        Box::pin(async move {
            let channels = assign::guide_channels(&rt, playlist).await;
            if channels.is_empty() {
                return LoadedGuideData {
                    channels,
                    feeds: Vec::new(),
                    current: assign::Current::default(),
                };
            }
            let feeds = rt
                .source_lines(playlist)
                .iter()
                .map(|line| (line.source.feed, guide_source::title(&line.source)))
                .collect();
            let current = assign::current(&rt, playlist, &key).await;
            LoadedGuideData {
                channels,
                feeds,
                current,
            }
        })
    }

    fn choose(
        &self,
        playlist: SourceId,
        incarnation: Option<String>,
        key: String,
        choice: assign::Choice,
        on_done: Box<dyn FnOnce(assign::Applied)>,
    ) {
        let Some(expected) = incarnation else {
            on_done(assign::Applied::Failed);
            return;
        };
        assign::choose_if_current(&self.0, playlist, &expected, key, choice, on_done);
    }
}

fn resolve_live_channel(
    schedule: &dyn iptv_core::guide::Schedule,
    channel: usize,
    current_incarnation: impl FnOnce(SourceId) -> Option<String>,
) -> Option<ResolvedChannel> {
    let identity = iptv_guide::combined::live_identity(schedule, channel)?;
    let playlist = SourceId(identity.source);
    if current_incarnation(playlist).as_deref() != Some(identity.incarnation.as_str()) {
        return None;
    }
    Some(ResolvedChannel {
        playlist,
        incarnation: Some(identity.incarnation),
        key: identity.channel,
        name: schedule.channel_name(channel),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn choose_without_incarnation_fails_without_recapturing() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = Rc::new(Runtime::new(iptv_runtime::Ports::new(
            dir.path().to_owned(),
            |_| Ok(iptv_runtime::model::DatabaseKey::from_bytes([0x41; 32])),
        )));
        let port = LiveGuideAssignPort::new(runtime);
        let applied = Rc::new(Cell::new(None));
        let done = Rc::clone(&applied);
        port.choose(
            SourceId(1),
            None,
            "ch-1".into(),
            assign::Choice::NoGuide,
            Box::new(move |result| done.set(Some(result))),
        );
        assert_eq!(applied.get(), Some(assign::Applied::Failed));
    }

    #[test]
    fn resolve_channel_rejects_mismatched_library_snapshot() {
        let m3u = "#EXTM3U\n#EXTINF:-1 tvg-id=\"c1\",Channel 1\nhttp://s.example.test/1.m3u8\n";
        let channels = iptv_providers::m3u::parse_m3u(m3u).channels.items;
        let config =
            iptv_providers::model::SourceConfig::M3u(iptv_providers::model::M3uSourceConfig {
                location: iptv_providers::SecretUrl::new("https://synthetic.invalid/list.m3u"),
                user_agent: None,
                referrer: None,
                origin: None,
            });
        let authority = std::sync::Arc::new(iptv_guide::playback::SourceAuthority::new(
            1,
            "schedule-incarnation".to_owned(),
            config,
        ));
        let schedule = iptv_guide::EpgSchedule::from_catalog(
            &[],
            &channels,
            iptv_epg::GuideStore::default(),
            0,
        )
        .with_source_authority(Some(authority));
        assert!(resolve_live_channel(&schedule, 0, |_| None).is_none());
        assert!(
            resolve_live_channel(&schedule, 0, |_| Some("replacement-incarnation".into()))
                .is_none()
        );
        let resolved = resolve_live_channel(&schedule, 0, |_| Some("schedule-incarnation".into()))
            .expect("matching incarnation must resolve");
        assert_eq!(resolved.playlist, SourceId(1));
        assert_eq!(
            resolved.incarnation.as_deref(),
            Some("schedule-incarnation")
        );
    }
}
