//! Native on-demand transport; seeking keeps the same player and stream open.
use nsh_core::prelude::Owner;

/// VOD or a recording plays here; the player store owns the answer.
pub fn active(owner: Owner) -> bool {
    crate::root::player::is_on_demand(owner)
}

/// Whether Play means play again: the title here ran to its end, on a stream
/// the native player published. Reactive.
pub(crate) fn can_replay(owner: Owner) -> bool {
    crate::root::player::try_player(owner).is_some_and(|player| {
        active(owner) && player.main().finished.get() && player.main().native_published()
    })
}

pub(crate) fn replay_controls(owner: Owner) -> bool {
    crate::root::player::facts(owner).is_some_and(crate::stores::player::PlaybackFacts::is_replay)
}

pub fn seekable(owner: Owner) -> bool {
    let stream = crate::root::player::player(owner).main();
    let published = stream.native_published();
    let seekable = stream.timeline.with(|timeline| timeline.seekable);
    active(owner) && published && seekable
}

pub fn seek_to(ui: nsh_core::prelude::Owner, ms: u64, commit: bool) -> bool {
    let Some(native_player) = crate::root::player::try_player(ui) else {
        return false;
    };
    let stream = native_player.main();
    if !active(ui) || !stream.accepts_native(None) {
        return false;
    }
    let offset = vod_offset(native_player);
    let ended_emby = stream.finished.get_untracked()
        && native_player.vod.with_untracked(|playing| {
            playing
                .as_ref()
                .is_some_and(|(_, source)| iptv_providers::emby::is_authenticated_stream(source))
        });
    let timeline = stream.timeline.get_untracked();
    if timeline.seekable && (ms < offset || ended_emby) {
        // Keep the current timeline available until a drag commits its final target.
        if !commit {
            return false;
        }
        crate::playback::interruption::viewer_acted(ui);
        let preference = iptv_runtime::Runtime::vod_seek_reopen_preference(offset);
        let position = timeline.duration_ms.map_or(ms, |duration| ms.min(duration));
        crate::playback::player::retry_surface(ui, 0, preference, Some(position));
        return true;
    }
    let mut command = None;
    stream.timeline.update(|t| command = t.seek_to(ms));
    if let Some(command) = command {
        crate::playback::interruption::viewer_acted(ui);
        native_player.clear_ended();
        stream.seek.set(Some(iptv_player_mpv::SeekProps {
            token: stream.token.get_untracked(),
            id: command.id,
            ms: command.ms.saturating_sub(offset),
        }));
        flush(ui, native_player, Flush::Checkpoint);
        true
    } else {
        false
    }
}

pub fn step(ui: nsh_core::prelude::Owner, seconds: i32) -> bool {
    let position = crate::root::player::player(ui)
        .main()
        .timeline
        .get_untracked()
        .position_ms;
    seek_to(
        ui,
        position.saturating_add_signed(i64::from(seconds) * 1000),
        true,
    )
}
pub fn observe(
    ui: nsh_core::prelude::Owner,
    surface: usize,
    token: u64,
    seek_id: u64,
    ms: u64,
    duration_ms: Option<u64>,
    seekable: bool,
) {
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    let stream = player.stream(surface);
    if surface != 0 || !stream.accepts_native(Some(token)) || !active(ui) {
        return;
    }
    let offset = vod_offset(player);
    let position = ms.saturating_add(offset);
    let duration_ms = duration_ms.map(|ms| ms.saturating_add(offset));
    let mut accepted = false;
    stream
        .timeline
        .update(|t| accepted = t.observe(seek_id, position, duration_ms, seekable));
    if !accepted {
        return;
    }
    stream.reopen_seek.set(None);
    if let Some(resume) = stream.resume_ms.get_untracked() {
        // A current native timeline is authoritative even for an unseekable
        // stream: it started from the beginning and cannot apply the old resume.
        stream.resume_ms.set(None);
        if seekable && resume > 0 {
            seek_to(ui, resume.saturating_add(offset), true);
            return;
        }
    }
    // A source which has not yet accepted its restored position must not erase it.
    if stream.resume_ms.get_untracked().is_none() {
        flush(ui, player, Flush::Checkpoint);
    }
}
/// When to take a final playback sample and release a server session.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flush {
    Checkpoint,
    Ended,
    Close,
}

pub(crate) fn flush(owner: Owner, player: crate::playback::player::Player, action: Flush) {
    let stream = player.main();
    let ended = action == Flush::Ended || stream.finished.try_get().unwrap_or(false);
    let sample =
        if stream.accepts_native(None) && (ended || stream.resume_ms.get_untracked().is_none()) {
            let timeline = stream.timeline.get_untracked();
            let unobserved_emby = (!timeline.observed)
                .then(|| {
                    player.vod.with_untracked(|active| {
                        let (playing, source) = active.as_ref()?;
                        iptv_providers::emby::is_authenticated_stream(source)
                            .then_some(playing.progress)
                    })
                })
                .flatten();
            if ended {
                stream.resume_ms.set(None);
            }
            match unobserved_emby {
                Some(progress) if ended => Some(iptv_core::on_demand::Progress::observed(
                    progress.duration_ms.unwrap_or(progress.position_ms),
                    progress.duration_ms,
                    true,
                )),
                Some(_) => None,
                None => {
                    let tail = if player.recorded.get_untracked().is_some() {
                        iptv_core::on_demand::Tail::Recording
                    } else {
                        iptv_core::on_demand::Tail::Title
                    };
                    Some(timeline.progress(tail, ended))
                }
            }
        } else {
            None
        };
    if sample.is_some() || (action == Flush::Close && player.vod.try_get().flatten().is_some()) {
        crate::root::vod::observe(owner, player, sample, ended, action == Flush::Close);
    }
    if let Some(progress) = sample
        && let Some((job, source)) = player.recorded.get_untracked()
    {
        // This method queues the write immediately; disposal cannot lose the last point.
        crate::wiring::runtime_owner::runtime().save_recording_progress(job.id, &source, progress);
    }
}

fn vod_offset(player: crate::playback::player::Player) -> u64 {
    player.vod.with_untracked(|active| {
        active
            .as_ref()
            .map_or(0, |(_, source)| source.timeline_offset_ms)
    })
}

pub fn title(owner: Owner) -> Option<String> {
    crate::root::player::player(owner)
        .recorded
        .with(|r| r.as_ref().map(|(job, _)| job.request.title.clone()))
        .or_else(|| vod_title(owner))
}

pub(crate) fn vod_title(owner: Owner) -> Option<String> {
    crate::root::player::player(owner)
        .vod
        .with(|v| v.as_ref().map(|(p, _)| p.title.clone()))
}
