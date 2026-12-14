//! Opt-in playback measurements and lifecycle traces collected on the mpv control thread.

use std::ffi::c_int;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use super::ffi;
use super::handle::Mpv;
use super::worker::Note;

const INTERVAL: Duration = Duration::from_secs(1);
const LOG_TARGET: &str = "iptv_player_mpv::playback_stats";
const EVENTS_LOG_TARGET: &str = "iptv_player_mpv::playback_events";

/// Entry correlation shared by all playback lifecycle events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct EntryContext {
    pub entry: Option<i64>,
    pub current_entry: Option<i64>,
    pub spare_entry: Option<i64>,
    pub live: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SeekStatus {
    Sent,
    Queued,
    Failed,
}

impl SeekStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Queued => "queued",
            Self::Failed => "failed",
        }
    }
}

/// Low-frequency playback lifecycle events traced when diagnostics are opted in.
pub(super) enum PlaybackEvent {
    Load {
        accepted: bool,
    },
    Stop,
    OnLoadHook {
        allowed: bool,
        retired: bool,
        spare_prefetch: bool,
        started_entry: Option<i64>,
    },
    StartFile,
    SeekCmd {
        status: SeekStatus,
        seek_id: u64,
        target_ms: u64,
    },
    Seek {
        pending_seek_id: Option<u64>,
    },
    PlaybackRestart {
        completed_seek_id: Option<u64>,
        pending_seek_id: Option<u64>,
        spontaneous: bool,
    },
    SpareAppended {
        ok: bool,
        guarded: bool,
    },
    EndFile {
        reason: c_int,
        error: c_int,
        bridged: bool,
        played_ms: Option<u64>,
    },
    SpareHandoff {
        from_entry: i64,
        to_entry: i64,
        played_ms: Option<u64>,
    },
    SpareDropped {
        from_entry: i64,
        dropped_spare: i64,
        reason: c_int,
        played_ms: Option<u64>,
    },
}

pub(super) struct PlaybackStats {
    from_env: bool,
    worker: u64,
    player: u64,
    active: Option<(i64, Instant)>,
}

impl PlaybackStats {
    pub(super) fn new(player: u64) -> Self {
        static NEXT_WORKER: AtomicU64 = AtomicU64::new(1);
        Self {
            from_env: std::env::var("IPTV_RS_PLAYBACK_STATS").as_deref() == Ok("1"),
            worker: NEXT_WORKER.fetch_add(1, Ordering::Relaxed),
            player,
            active: None,
        }
    }

    pub(super) fn enabled(&self, setting: bool) -> bool {
        (setting || self.from_env) && log::log_enabled!(target: LOG_TARGET, log::Level::Info)
    }

    pub(super) fn events_enabled(&self, setting: bool) -> bool {
        (setting || self.from_env) && log::log_enabled!(target: EVENTS_LOG_TARGET, log::Level::Info)
    }

    pub(super) fn note(&mut self, note: &Note) {
        match *note {
            Note::Started(entry) => self.active = Some((entry, Instant::now() + INTERVAL)),
            Note::Ended { entry, .. } if self.active.is_some_and(|(id, _)| id == entry) => {
                self.active = None;
            }
            // The spare entry gets its own START_FILE before it plays.
            Note::Bridged(_) => self.active = None,
            _ => {}
        }
    }

    pub(super) fn timeout(&self) -> f64 {
        self.active.map_or(-1.0, |(_, next)| {
            next.saturating_duration_since(Instant::now()).as_secs_f64()
        })
    }

    pub(super) fn sample(&mut self, mpv: &Mpv) {
        if let Some(entry) = self.due(Instant::now()) {
            log::info!(target: LOG_TARGET, "{}", snapshot(mpv, self.worker, self.player, entry));
        }
    }

    pub(super) fn record_event(
        &self,
        setting: bool,
        mpv: Option<&Mpv>,
        ctx: EntryContext,
        event: PlaybackEvent,
    ) {
        if !self.events_enabled(setting) {
            return;
        }
        let timing = mpv.map(TimingSnapshot::read);
        log::info!(
            target: EVENTS_LOG_TARGET,
            "{}",
            event_record(self.worker, self.player, ctx, event, timing.as_ref())
        );
    }

    fn due(&mut self, now: Instant) -> Option<i64> {
        let (entry, next) = self.active.as_mut()?;
        if now < *next {
            return None;
        }
        *next = now + INTERVAL;
        Some(*entry)
    }
}

#[derive(Debug, Default, PartialEq)]
struct DemuxerCacheMetrics {
    cache_end: Option<f64>,
    reader_pts: Option<f64>,
    video_reader_pts: Option<f64>,
    video_cache_end: Option<f64>,
    audio_reader_pts: Option<f64>,
    audio_cache_end: Option<f64>,
    eof: Option<bool>,
    underrun: Option<bool>,
}

#[derive(Deserialize)]
struct RawDemuxerCacheState {
    #[serde(rename = "cache-end")]
    cache_end: Option<f64>,
    #[serde(rename = "reader-pts")]
    reader_pts: Option<f64>,
    eof: Option<bool>,
    underrun: Option<bool>,
    #[serde(default, rename = "ts-per-stream")]
    ts_per_stream: Vec<RawStreamTimestamps>,
}

#[derive(Deserialize)]
struct RawStreamTimestamps {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "reader-pts")]
    reader_pts: Option<f64>,
    #[serde(rename = "cache-end")]
    cache_end: Option<f64>,
}

fn finite(v: Option<f64>) -> Option<f64> {
    v.filter(|n| n.is_finite())
}

fn parse_demuxer_cache_state(raw: &str) -> DemuxerCacheMetrics {
    let Ok(parsed) = serde_json::from_str::<RawDemuxerCacheState>(raw) else {
        return DemuxerCacheMetrics::default();
    };
    let mut metrics = DemuxerCacheMetrics {
        cache_end: finite(parsed.cache_end),
        reader_pts: finite(parsed.reader_pts),
        video_reader_pts: None,
        video_cache_end: None,
        audio_reader_pts: None,
        audio_cache_end: None,
        eof: parsed.eof,
        underrun: parsed.underrun,
    };
    for stream in parsed.ts_per_stream {
        match stream.kind.as_deref() {
            Some("video") => {
                if metrics.video_reader_pts.is_none() {
                    metrics.video_reader_pts = finite(stream.reader_pts);
                }
                if metrics.video_cache_end.is_none() {
                    metrics.video_cache_end = finite(stream.cache_end);
                }
            }
            Some("audio") => {
                if metrics.audio_reader_pts.is_none() {
                    metrics.audio_reader_pts = finite(stream.reader_pts);
                }
                if metrics.audio_cache_end.is_none() {
                    metrics.audio_cache_end = finite(stream.cache_end);
                }
            }
            _ => {}
        }
    }
    metrics
}

#[derive(Debug, Default)]
struct TimingSnapshot {
    time_pos: Option<f64>,
    playback_time: Option<f64>,
    audio_pts: Option<f64>,
    avsync: Option<f64>,
    cache_seconds: Option<f64>,
    cache_end: Option<f64>,
    reader_pts: Option<f64>,
    video_reader_pts: Option<f64>,
    video_cache_end: Option<f64>,
    audio_reader_pts: Option<f64>,
    audio_cache_end: Option<f64>,
    demuxer_eof: Option<bool>,
    cache_underrun: Option<bool>,
    vo_drops: Option<i64>,
}

impl TimingSnapshot {
    fn read(mpv: &Mpv) -> Self {
        let cache = mpv
            .get(c"demuxer-cache-state")
            .map(|raw| parse_demuxer_cache_state(&raw))
            .unwrap_or_default();
        Self {
            time_pos: mpv.get_f64(c"time-pos"),
            playback_time: mpv.get_f64(c"playback-time"),
            audio_pts: mpv.get_f64(c"audio-pts"),
            avsync: mpv.get_f64(c"avsync"),
            cache_seconds: mpv.get_f64(c"demuxer-cache-duration"),
            cache_end: cache
                .cache_end
                .or_else(|| mpv.get_f64(c"demuxer-cache-time")),
            reader_pts: cache.reader_pts,
            video_reader_pts: cache.video_reader_pts,
            video_cache_end: cache.video_cache_end,
            audio_reader_pts: cache.audio_reader_pts,
            audio_cache_end: cache.audio_cache_end,
            demuxer_eof: cache.eof,
            cache_underrun: cache.underrun,
            vo_drops: mpv.get_i64(c"frame-drop-count"),
        }
    }
}

fn end_file_reason_name(reason: c_int) -> &'static str {
    match reason {
        ffi::MPV_END_FILE_REASON_EOF => "eof",
        ffi::MPV_END_FILE_REASON_STOP => "stop",
        ffi::MPV_END_FILE_REASON_QUIT => "quit",
        ffi::MPV_END_FILE_REASON_ERROR => "error",
        ffi::MPV_END_FILE_REASON_REDIRECT => "redirect",
        _ => "unknown",
    }
}

fn event_record(
    worker: u64,
    player: u64,
    ctx: EntryContext,
    event: PlaybackEvent,
    timing: Option<&TimingSnapshot>,
) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("worker".into(), json!(worker));
    obj.insert("player".into(), json!(player));
    obj.insert("entry".into(), json!(ctx.entry));
    obj.insert("current_entry".into(), json!(ctx.current_entry));
    obj.insert("spare_entry".into(), json!(ctx.spare_entry));
    obj.insert("live".into(), json!(ctx.live));

    match event {
        PlaybackEvent::Load { accepted } => {
            obj.insert("event".into(), json!("load"));
            obj.insert("accepted".into(), json!(accepted));
        }
        PlaybackEvent::Stop => {
            obj.insert("event".into(), json!("stop"));
        }
        PlaybackEvent::OnLoadHook {
            allowed,
            retired,
            spare_prefetch,
            started_entry,
        } => {
            obj.insert("event".into(), json!("on_load_hook"));
            obj.insert("allowed".into(), json!(allowed));
            obj.insert("retired".into(), json!(retired));
            obj.insert("spare_prefetch".into(), json!(spare_prefetch));
            obj.insert("started_entry".into(), json!(started_entry));
        }
        PlaybackEvent::StartFile => {
            obj.insert("event".into(), json!("start_file"));
        }
        PlaybackEvent::SeekCmd {
            status,
            seek_id,
            target_ms,
        } => {
            obj.insert("event".into(), json!("seek_cmd"));
            obj.insert("status".into(), json!(status.as_str()));
            obj.insert("seek_id".into(), json!(seek_id));
            obj.insert("target_ms".into(), json!(target_ms));
        }
        PlaybackEvent::Seek { pending_seek_id } => {
            obj.insert("event".into(), json!("seek"));
            obj.insert("pending_seek_id".into(), json!(pending_seek_id));
        }
        PlaybackEvent::PlaybackRestart {
            completed_seek_id,
            pending_seek_id,
            spontaneous,
        } => {
            obj.insert("event".into(), json!("playback_restart"));
            obj.insert("completed_seek_id".into(), json!(completed_seek_id));
            obj.insert("pending_seek_id".into(), json!(pending_seek_id));
            obj.insert("spontaneous".into(), json!(spontaneous));
        }
        PlaybackEvent::SpareAppended { ok, guarded } => {
            obj.insert("event".into(), json!("spare_appended"));
            obj.insert("ok".into(), json!(ok));
            obj.insert("guarded".into(), json!(guarded));
        }
        PlaybackEvent::EndFile {
            reason,
            error,
            bridged,
            played_ms,
        } => {
            obj.insert("event".into(), json!("end_file"));
            obj.insert("reason".into(), json!(reason));
            obj.insert("reason_name".into(), json!(end_file_reason_name(reason)));
            obj.insert("error".into(), json!(error));
            obj.insert("bridged".into(), json!(bridged));
            obj.insert("played_ms".into(), json!(played_ms));
        }
        PlaybackEvent::SpareHandoff {
            from_entry,
            to_entry,
            played_ms,
        } => {
            obj.insert("event".into(), json!("spare_handoff"));
            obj.insert("from_entry".into(), json!(from_entry));
            obj.insert("to_entry".into(), json!(to_entry));
            obj.insert("played_ms".into(), json!(played_ms));
        }
        PlaybackEvent::SpareDropped {
            from_entry,
            dropped_spare,
            reason,
            played_ms,
        } => {
            obj.insert("event".into(), json!("spare_dropped"));
            obj.insert("from_entry".into(), json!(from_entry));
            obj.insert("dropped_spare".into(), json!(dropped_spare));
            obj.insert("reason".into(), json!(reason));
            obj.insert("reason_name".into(), json!(end_file_reason_name(reason)));
            obj.insert("played_ms".into(), json!(played_ms));
        }
    }

    if let Some(t) = timing {
        obj.insert("time_pos".into(), json!(t.time_pos));
        obj.insert("playback_time".into(), json!(t.playback_time));
        obj.insert("audio_pts".into(), json!(t.audio_pts));
        obj.insert("avsync".into(), json!(t.avsync));
        obj.insert("cache_seconds".into(), json!(t.cache_seconds));
        obj.insert("cache_end".into(), json!(t.cache_end));
        obj.insert("reader_pts".into(), json!(t.reader_pts));
        obj.insert("video_reader_pts".into(), json!(t.video_reader_pts));
        obj.insert("video_cache_end".into(), json!(t.video_cache_end));
        obj.insert("audio_reader_pts".into(), json!(t.audio_reader_pts));
        obj.insert("audio_cache_end".into(), json!(t.audio_cache_end));
        obj.insert("demuxer_eof".into(), json!(t.demuxer_eof));
        obj.insert("cache_underrun".into(), json!(t.cache_underrun));
        obj.insert("vo_drops".into(), json!(t.vo_drops));
    }

    Value::Object(obj)
}

fn snapshot(mpv: &Mpv, worker: u64, player: u64, entry: i64) -> Value {
    // Numeric properties and mpv's decoder identifier are sufficient. Stream
    // paths, titles, metadata and raw mpv log text can carry credentials.
    let hwdec = mpv.get(c"hwdec-current").filter(|value| {
        !value.is_empty()
            && value.len() <= 32
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    });
    let timing = TimingSnapshot::read(mpv);
    json!({
        "worker": worker,
        "player": player,
        "entry": entry,
        "width": mpv.get_i64(c"video-params/w"),
        "height": mpv.get_i64(c"video-params/h"),
        "container_fps": mpv.get_f64(c"container-fps"),
        "estimated_video_fps": mpv.get_f64(c"estimated-vf-fps"),
        "hwdec": hwdec,
        "vo_drops": timing.vo_drops,
        "decoder_drops": mpv.get_i64(c"decoder-frame-drop-count"),
        "time_pos": timing.time_pos,
        "playback_time": timing.playback_time,
        "audio_pts": timing.audio_pts,
        "avsync": timing.avsync,
        "cache_seconds": timing.cache_seconds,
        "cache_end": timing.cache_end,
        "reader_pts": timing.reader_pts,
        "video_reader_pts": timing.video_reader_pts,
        "video_cache_end": timing.video_cache_end,
        "audio_reader_pts": timing.audio_reader_pts,
        "audio_cache_end": timing.audio_cache_end,
        "demuxer_eof": timing.demuxer_eof,
        "cache_underrun": timing.cache_underrun,
        "input_bytes_per_second": mpv.get_i64(c"cache-speed"),
        "buffering": mpv.get_flag(c"paused-for-cache"),
        "paused": mpv.get_flag(c"pause"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampler_follows_the_active_playlist_entry() {
        let mut stats = PlaybackStats {
            from_env: false,
            worker: 1,
            player: 1,
            active: None,
        };
        let start = Instant::now();
        assert_eq!(stats.timeout(), -1.0);
        stats.note(&Note::Started(10));
        let tick = stats.active.unwrap().1;
        assert_eq!(stats.due(start), None);
        assert_eq!(stats.due(tick), Some(10));
        assert_eq!(stats.due(tick), None);

        stats.note(&Note::Bridged(11));
        assert_eq!(stats.timeout(), -1.0);
        stats.note(&Note::Started(11));
        let second_tick = stats.active.unwrap().1;
        let ended = |entry| Note::Ended {
            entry,
            reason: 0,
            error: 0,
        };
        stats.note(&ended(10));
        assert_eq!(stats.due(second_tick), Some(11));
        stats.note(&ended(11));
        assert_eq!(stats.due(second_tick), None);
    }

    #[test]
    fn parses_demuxer_cache_state_numeric_fields_only() {
        let raw = r#"{
            "cache-end": 24.5,
            "reader-pts": 4.25,
            "eof": false,
            "underrun": true,
            "ts-per-stream": [
                {"type": "video", "reader-pts": 104.25, "cache-end": 124.5},
                {"type": "audio", "reader-pts": 104.2, "cache-end": 124.4}
            ],
            "unexpected-secret": "http://user:pass@private.invalid/stream"
        }"#;
        let parsed = parse_demuxer_cache_state(raw);
        assert_eq!(
            parsed,
            DemuxerCacheMetrics {
                cache_end: Some(24.5),
                reader_pts: Some(4.25),
                video_reader_pts: Some(104.25),
                video_cache_end: Some(124.5),
                audio_reader_pts: Some(104.2),
                audio_cache_end: Some(124.4),
                eof: Some(false),
                underrun: Some(true),
            }
        );
        assert_eq!(
            parse_demuxer_cache_state("not-json"),
            DemuxerCacheMetrics::default()
        );
        // Multi-stream ts-per-stream must not clobber populated cache-end with null.
        let multi = r#"{
            "ts-per-stream": [
                {"type": "audio", "reader-pts": null, "cache-end": 55.5},
                {"type": "audio", "reader-pts": 40.0, "cache-end": null}
            ]
        }"#;
        let parsed_multi = parse_demuxer_cache_state(multi);
        assert_eq!(parsed_multi.audio_reader_pts, Some(40.0));
        assert_eq!(parsed_multi.audio_cache_end, Some(55.5));
        assert_eq!(finite(Some(f64::NAN)), None);
        assert_eq!(finite(Some(f64::INFINITY)), None);
        assert_eq!(end_file_reason_name(ffi::MPV_END_FILE_REASON_EOF), "eof");
        assert_eq!(end_file_reason_name(ffi::MPV_END_FILE_REASON_STOP), "stop");
        assert_eq!(end_file_reason_name(ffi::MPV_END_FILE_REASON_QUIT), "quit");
        assert_eq!(
            end_file_reason_name(ffi::MPV_END_FILE_REASON_ERROR),
            "error"
        );
        assert_eq!(
            end_file_reason_name(ffi::MPV_END_FILE_REASON_REDIRECT),
            "redirect"
        );
        assert_eq!(end_file_reason_name(99), "unknown");
        assert_eq!(SeekStatus::Sent.as_str(), "sent");
        assert_eq!(SeekStatus::Queued.as_str(), "queued");
        assert_eq!(SeekStatus::Failed.as_str(), "failed");
    }

    #[test]
    fn event_record_correlates_entries_without_sensitive_fields() {
        let ctx = EntryContext {
            entry: Some(4),
            current_entry: Some(4),
            spare_entry: Some(5),
            live: true,
        };
        let timing = TimingSnapshot {
            time_pos: Some(12.5),
            playback_time: Some(12.5),
            audio_pts: Some(-7.5),
            avsync: Some(0.01),
            cache_seconds: Some(29.6),
            cache_end: Some(22.1),
            reader_pts: Some(-7.5),
            video_reader_pts: Some(80.5),
            video_cache_end: Some(110.1),
            audio_reader_pts: Some(80.4),
            audio_cache_end: Some(110.0),
            demuxer_eof: Some(false),
            cache_underrun: Some(false),
            vo_drops: Some(0),
        };
        let record = event_record(
            1,
            2,
            ctx,
            PlaybackEvent::PlaybackRestart {
                completed_seek_id: None,
                pending_seek_id: None,
                spontaneous: true,
            },
            Some(&timing),
        );
        assert_eq!(record["event"], "playback_restart");
        assert_eq!(record["worker"], 1);
        assert_eq!(record["player"], 2);
        assert_eq!(record["entry"], 4);
        assert_eq!(record["current_entry"], 4);
        assert_eq!(record["spare_entry"], 5);
        assert_eq!(record["live"], true);
        assert_eq!(record["spontaneous"], true);
        assert_eq!(record["cache_seconds"], 29.6);
        assert_eq!(record["reader_pts"], -7.5);
        assert_eq!(record["video_reader_pts"], 80.5);
    }

    #[test]
    fn parse_demuxer_cache_state_keeps_first_video_and_audio_and_ignores_other_types() {
        let state = parse_demuxer_cache_state(
            r#"{
                "cache-duration": 10.0,
                "cache-end": 20.0,
                "reader-pts": 10.0,
                "eof": false,
                "underrun": false,
                "ts-per-stream": [
                    {"type": "sub", "reader-pts": 1.0, "cache-end": 2.0},
                    {"type": "video", "reader-pts": 11.0, "cache-end": 21.0},
                    {"type": "video", "reader-pts": 99.0, "cache-end": 99.0},
                    {"type": "audio", "reader-pts": 12.0, "cache-end": 22.0},
                    {"type": "audio", "reader-pts": 88.0, "cache-end": 88.0}
                ]
            }"#,
        );
        assert_eq!(state.video_reader_pts, Some(11.0));
        assert_eq!(state.video_cache_end, Some(21.0));
        assert_eq!(state.audio_reader_pts, Some(12.0));
        assert_eq!(state.audio_cache_end, Some(22.0));
    }
}
