//! The playback driver: resolves the playing channel to a stream (off the
//! UI thread when the provider needs a round trip), feeds it to its player
//! surface (`video.rs`), and runs the core's health machine per surface:
//! retry with backoff for live streams, stall detection, the error and
//! waiting overlays (`player_panels::status`, `multiview_view`). Also
//! previous channel, back to live, and the last channel on startup.
//!
//! Surface 0 is the persistent player of the guide's preview and full
//! screen; it plays [`Ui::playing`] as [`Ui::playback`] says. Multiview
//! (`multiview.rs`) adds surfaces 1 to [`SURFACES`] − 1, each playing its
//! [`Stream::channel`] live; every surface has its own [`Stream`]: stream,
//! retries, position, size and tracks.
//!
//! The last channel starts at a cold start as soon as the store is open,
//! before the guide is read (`resume.rs`); else (a Stalker channel) after
//! the startup refresh of a stored source shows the guide (never under the
//! first-run wizard). Each playlist has its own `last_channel-<source id>`
//! file with the channel's content key and its optional named guide group.
//! The original shared `last_channel` file remains a fallback.

use crate::kit::i18n::key;

use std::rc::Rc;
use std::time::Duration;

use iptv_core::playback::{ErrorKind, PlaySource};
use iptv_core::tracks::Tracks;
use iptv_guide::EpgSchedule;
use iptv_guide::playback::{
    Archive, ArchiveCheck, Clock, Resolution, ResolutionAuthority, Unavailable,
};
use iptv_presentation::playback::{ChannelHistory, Decision, Outcome, Reopen, Selection};
use iptv_presentation::playback_health::Health;
use iptv_presentation::playback_health::Retry;
use iptv_presentation::player_info::StreamFormat as Format;
use iptv_presentation::tracks::Choice;
use iptv_providers::emby::StreamPreference;
use nsh_core::platform::Lifecycle;
use nsh_core::prelude::*;

use crate::Playback;
use crate::kit::tune_ticket::{TuneGroup, TuneId, TuneKind, TuneRequest};
use crate::playback::seek;
use crate::root::live_tune::admit_tile;
use crate::stores::player::PlayerTuneReport;
use crate::wiring::cast_playback::CastPlayback;
use crate::wiring::runtime_owner::runtime;
use crate::wiring::viewing::live_target;
use iptv_core::guide::Schedule;
use iptv_runtime::Runtime;
use iptv_runtime::model::{
    EMBY_SIGN_IN, EMBY_UNREACHABLE, ImportErrorKind, ResolveFailure, StreamPurpose,
};

mod airing;
mod recover;
pub(crate) mod resume;
#[cfg(test)]
mod tune_reports_tests;
pub(crate) mod watch_time;

pub(crate) use airing::has_sports_publication;
use airing::{AiringPlayback, OpenIdentity, SportsAttempt};
pub(crate) use airing::{
    can_reuse_sports, mark_sports_event, sports_event_playing, sports_replay_kickoff,
};
pub(crate) use recover::sports_retry_channel;
use recover::{fail, watch_stall};
pub use recover::{failed, on_error, on_state, retry, retry_surface, surface_failed};

#[cfg(feature = "test-support")]
use crate::test_support::playback::{PlaybackContinuation, acknowledge};

/// A Sports choice records live history only when its native source plays.
struct LiveHistory {
    key: String,
    group: Option<String>,
    keep_group: bool,
}

/// Starts `channel` live or from the archive.
pub(crate) fn play(owner: Owner, channel: usize, playback: Playback, group: TuneGroup) {
    crate::root::live_tune::tune(owner, channel, playback, group);
}

#[cfg(debug_assertions)]
fn synthetic_url(schedule: &dyn Schedule, channel: usize, playback: Playback) -> Option<String> {
    use crate::host::MOCK_SERVER;
    Some(match playback {
        Playback::Live => format!("{MOCK_SERVER}/ch{}/index.m3u8", channel % 3),
        Playback::CatchUp { start, offset, .. } => {
            let p = schedule.program_at(channel, start);
            let utc = iptv_core::guide::unix_of(schedule, p.start) + i64::from(offset);
            let duration = (p.end - p.start) * 60 - offset;
            format!(
                "{MOCK_SERVER}/archive/ch{}/index.m3u8?utc={utc}&duration={duration}",
                channel % 3
            )
        }
    })
}

#[cfg(not(debug_assertions))]
fn synthetic_url(_schedule: &dyn Schedule, _channel: usize, _playback: Playback) -> Option<String> {
    None
}

/// Starts an already-admitted channel on a secondary player window's surface.
pub(crate) fn start_secondary_admitted(owner: Owner, channel: usize) {
    let Some(surface) = crate::root::player::surface(owner) else {
        return;
    };
    crate::root::player::command(owner, crate::root::player::PlayerCommand::CancelPendingZap);
    if start_surface_admitted(owner, surface, channel) {
        // Accepted: the viewer's playback now (`interruption.rs`).
        crate::root::player::command(
            owner,
            crate::root::player::PlayerCommand::StartSecondaryAdmitted,
        );
    }
}

pub(crate) fn main_session(ui: Owner) -> Option<u64> {
    surface_session(ui, 0)
}

pub(crate) fn surface_session(ui: Owner, surface: usize) -> Option<u64> {
    Some(
        crate::root::player::try_player(ui)?
            .stream(surface)
            .health
            .try_get()?
            .session(),
    )
}

/// The staged reservation may have retired an upstream input under a
/// one-stream limit. Keep the previous selection and reauthorize its transport.
pub(crate) fn restore_after_sports_stage(ui: Owner, previous: u64) {
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    let stream = player.main();
    if !stream.is_current(previous) {
        return;
    }
    if let Some(attempt) = airing::attempt(ui, stream, previous) {
        reauthorize_airing(ui, 0, attempt);
    } else {
        reauthorize(ui, 0, source_allowed(ui, player, 0));
    }
}

// Restoring a displaced transport must not earn the history entry
// reserved for an explicit Try again on a superseded channel.
fn reauthorize_airing(ui: Owner, surface: usize, attempt: SportsAttempt) {
    crate::root::player::report_to_tune(
        ui,
        PlayerTuneReport::Reopen {
            surface,
            choice: Box::new(attempt.choice),
            playback: attempt.playback,
            kind: Reopen::Reauthorize,
        },
    );
}

/// Starts an already-admitted channel on the main player surface.
pub(crate) fn start_main_admitted(
    owner: Owner,
    channel: usize,
    playback: Playback,
    group: TuneGroup,
    request: TuneRequest,
    reset_browse: impl FnOnce(),
) {
    start_main(owner, channel, playback, group, request, reset_browse, None);
}

/// The verified airing and the transport already prepared for its commit.
pub(crate) struct PreparedSports {
    pub(crate) choice: iptv_runtime::sports::SportsOption,
    pub(crate) source: PlaySource,
    pub(crate) input: PlaySource,
    pub(crate) authority: iptv_guide::playback::ResolutionAuthority,
}

/// Commits a prepared Sports airing on the existing main player.
pub(crate) fn start_sports_admitted(
    owner: Owner,
    channel: usize,
    playback: Playback,
    prepared: PreparedSports,
    request: TuneRequest,
) {
    start_main(
        owner,
        channel,
        playback,
        TuneGroup::Current,
        request,
        || {
            crate::root::guide::command(
                owner,
                crate::root::guide::GuideCommand::ResetBrowsePlayback,
            )
        },
        Some(prepared),
    );
}

/// Starts a freshly admitted Sports tile without touching the main player.
pub(crate) fn start_sports_tile(
    ui: Owner,
    surface: usize,
    channel: usize,
    prepared: PreparedSports,
) {
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    let stream = player.stream(surface);
    let now = crate::root::shared::now_ms(ui);
    let mut session = 0;
    stream
        .health
        .update(|health| session = health.start(true, now));
    stream.channel.set(Some(channel));
    let schedule = runtime().schedule();
    stream.key.set(schedule.channel_key(channel));
    stream
        .channel_target
        .set(iptv_guide::combined::capture_live(&*schedule, channel));
    stream.airing.with(|airing| airing.start(session));
    commit_sports_source(ui, player, surface, session, Playback::Live, prepared);
}

fn start_main(
    owner: Owner,
    channel: usize,
    playback: Playback,
    group: TuneGroup,
    request: TuneRequest,
    reset_browse: impl FnOnce(),
    prepared: Option<PreparedSports>,
) {
    use crate::root::player::{PlayerCommand, command};
    #[cfg(test)]
    use admitted_start_tests::{StartPhase, observe};

    let Some(player) = crate::root::player::try_player(owner) else {
        return;
    };
    crate::playback::interruption::viewer_acted(owner);
    #[cfg(test)]
    observe(owner, StartPhase::ViewerActed);
    seek::cancel(owner);
    #[cfg(test)]
    observe(owner, StartPhase::SeekCancelled);
    crate::playback::on_demand::flush(owner, player, crate::playback::on_demand::Flush::Close);
    #[cfg(test)]
    observe(owner, StartPhase::OnDemandFlushed);
    player.clear_on_demand();
    #[cfg(test)]
    observe(owner, StartPhase::OnDemandCleared);
    runtime().close_recording_playback();
    #[cfg(test)]
    observe(owner, StartPhase::RecordingClosed);
    command(owner, PlayerCommand::ClearPendingZap);
    #[cfg(test)]
    observe(owner, StartPhase::PendingZapCleared);
    reset_browse();
    #[cfg(test)]
    observe(owner, StartPhase::BrowseReset);
    command(owner, PlayerCommand::SetPlayback(playback));
    command(owner, PlayerCommand::SetPlaying(Some(channel)));
    command(owner, PlayerCommand::SetPaused(false));
    #[cfg(test)]
    observe(owner, StartPhase::ChannelPublished);
    start(&owner, channel, group, request, prepared);
    #[cfg(test)]
    observe(owner, StartPhase::PlayerStarted);
}

/// Player surfaces: the full-screen one and multiview's others.
pub const SURFACES: usize = iptv_core::multiview::MAX_SURFACES;

/// One player surface's playback (signals are `Copy`).
#[derive(Clone, Copy)]
pub struct Stream {
    pub health: Signal<Health>,
    /// What the player has open (`None` until resolved).
    pub source: Signal<Option<PlaySource>>,
    /// Bumped on every open, so a retry reopens even the same URL.
    pub token: Signal<u64>,
    publication: Signal<iptv_core::playback::Publication>,
    airing: Stored<AiringPlayback>,
    /// Captured on admission, before the first asynchronous authorization.
    /// A health retry changes the session but keeps this archive selection.
    archive: Stored<Option<PendingArchive>>,
    /// The open stream is live (not catch-up): the player bridges
    /// connections the server closes.
    pub live: Signal<bool>,
    /// The open is a retry of a stream that played: the player keeps its
    /// last frame instead of going black.
    pub reconnect: Signal<bool>,
    /// On hosts with video under the page, the `firstRender` token still
    /// showing a picture (`video::backdrop_clear`). Picture loss or error
    /// clears it.
    pub rendered: Signal<Option<u64>>,
    /// The last token whose `firstRender` was logged: one line per open,
    /// however often the player reports its first frame again.
    pub(crate) render_logged: Signal<u64>,
    /// The playing channel's key (live or catch-up): finds it again in a
    /// new schedule.
    pub key: Signal<Option<String>>,
    /// The playing channel's committed target (key + source incarnation):
    /// survives guide reorders before `follow_playing` updates the numeric row
    /// and rejects playlist replacement under the same key.
    pub channel_target: Signal<Option<iptv_core::live::ChannelTarget>>,
    /// What surfaces other than 0 play (catalog), always live; surface 0
    /// plays [`Ui::playing`].
    pub channel: Signal<Option<usize>>,
    /// The video's size, as the player reported it.
    pub size: Signal<Option<(u32, u32)>>,
    /// Where the open stream is (ms from where it was opened), as the
    /// player last reported.
    pub position_ms: Signal<u64>,
    pub timeline: Signal<iptv_presentation::on_demand::Timeline>,
    pub seek: Signal<Option<iptv_player_mpv::SeekProps>>,
    pub resume_ms: Signal<Option<u64>>,
    /// A title-relative seek awaiting the replacement stream's first position.
    pub(crate) reopen_seek: Signal<Option<(u64, iptv_providers::emby::StreamPreference)>>,
    pub finished: Signal<bool>,
    /// A retry that came due while the app was away ([`recover::resume`]).
    parked: Signal<Option<Retry>>,
    /// The runtime owning this surface's active playback transport.
    viewing_owner: Stored<std::cell::RefCell<Option<Rc<Runtime>>>>,
    /// What the open stream offers and what the viewer chose (`media.rs`).
    pub tracks: Signal<Tracks>,
    pub choice: Signal<Choice>,
    /// Frame rate and audio channels; the size is [`Stream::size`].
    pub format: Signal<Format>,
    /// The host's latest `pacing` report for the open stream (`pacing.rs`).
    pub pacing: Signal<Option<iptv_player_mpv::Pacing>>,
    /// Its `pacing` reports summed per stream session, for the log.
    pub(crate) pacing_log: Stored<crate::playback::pacing::Log>,
}

impl Stream {
    /// The native surface may have been reused before a task resumes.
    fn is_current(self, session: u64) -> bool {
        untracked(|| self.health.try_get()).is_some_and(|health| health.session() == session)
    }

    pub(crate) fn native_published(self) -> bool {
        self.publication.with(|publication| {
            publication.accepts(self.health.with(|health| health.session()), None)
        })
    }
    pub(crate) fn accepts_native(self, token: Option<u64>) -> bool {
        untracked(|| {
            let Some(publication) = self.publication.try_get() else {
                return false;
            };
            let Some(health) = self.health.try_get() else {
                return false;
            };
            publication.accepts(health.session(), token)
        })
    }
    fn new() -> Self {
        Stream {
            health: signal(Health::default()),
            source: signal(None),
            token: signal(0),
            publication: signal(Default::default()),
            airing: stored(AiringPlayback::default()),
            archive: stored(None),
            live: signal(true),
            reconnect: signal(false),
            rendered: signal(None),
            render_logged: signal(0),
            key: signal(None),
            channel_target: signal(None),
            channel: signal(None),
            size: signal(None),
            position_ms: signal(0),
            timeline: signal(Default::default()),
            seek: signal(None),
            resume_ms: signal(None),
            reopen_seek: signal(None),
            finished: signal(false),
            parked: signal(None),
            viewing_owner: stored(std::cell::RefCell::new(None)),
            tracks: signal(Tracks::default()),
            choice: signal(Choice::default()),
            format: signal(Format::default()),
            pacing: signal(None),
            pacing_log: stored(Default::default()),
        }
    }
}

/// Playback state beside [`Ui`]'s `playing`/`playback` (signals are `Copy`).
#[derive(Clone, Copy)]
pub struct Player {
    pub vod: Signal<Option<(iptv_core::vod::Playing, PlaySource)>>,
    pub recorded: Signal<Option<(iptv_core::recording::Job, PlaySource)>>,
    /// By surface; 0 is the full-screen player.
    pub streams: [Stream; SURFACES],
    history: Signal<ChannelHistory>,
    selection: Stored<Selection<TuneId, LiveHistory>>,
    watching: Stored<Option<watch_time::Session>>,
    /// The last channel still starts on its own until something plays.
    resume: Signal<Resume>,
    /// Channel shown on the startup player until the first picture arrives.
    startup_channel: Signal<Option<String>>,
    /// What surface 0 plays before the guide arrived (`resume.rs`).
    early: Signal<Option<resume::Early>>,
    /// The app's owner: retry and stall timers outlive the effect or
    /// handler that armed them.
    owner: Owner,
}

#[derive(Clone, Copy, PartialEq)]
enum Resume {
    Available,
    Pending,
    Finished,
}

/// Playback entry points with only a window handle capture the window's
/// cast store once, including across external handoff checks. Only the main
/// window has one: a player window keeps local transport.
pub(crate) fn cast_playback(ui: Owner) -> CastPlayback {
    crate::root::cast::store(ui)
        .map(|store| CastPlayback::new(store.owner, store))
        .unwrap_or_default()
}

impl Player {
    pub(super) fn clear_ended(self) {
        let stream = self.main();
        if stream.finished.get_untracked() {
            stream.finished.set(false);
        }
        if self
            .vod
            .with_untracked(|playing| playing.as_ref().is_some_and(|(p, _)| p.ended))
        {
            self.vod.update(|playing| {
                if let Some((playing, _)) = playing {
                    playing.ended = false;
                }
            });
        }
    }

    pub fn new() -> Self {
        let streams: [Stream; SURFACES] = std::array::from_fn(|_| Stream::new());
        Self {
            recorded: signal(None),
            vod: signal(None),
            streams,
            history: signal(ChannelHistory::default()),
            selection: stored(Selection::default()),
            watching: stored(None),
            resume: signal(Resume::Available),
            startup_channel: signal(None),
            early: signal(None),
            owner: Owner::current(),
        }
    }

    /// A fresh window presentation controlling an existing persistent surface.
    /// Only native streams and their task owner cross the window boundary;
    /// on-demand targets, history and startup-resume state remain independent.
    pub(crate) fn for_window(self, surface: usize) -> Self {
        let mut streams = self.streams;
        streams[0] = self.stream(surface);
        Self {
            vod: signal(None),
            recorded: signal(None),
            streams,
            history: signal(ChannelHistory::default()),
            selection: stored(Selection::default()),
            watching: stored(None),
            resume: signal(Resume::Finished),
            startup_channel: signal(None),
            early: signal(None),
            owner: self.owner,
        }
    }

    pub(crate) fn wants_resume(self) -> bool {
        self.resume.get_untracked() == Resume::Available
    }

    pub(crate) fn request_resume(self) -> bool {
        if !self.wants_resume() {
            return false;
        }
        self.resume.set(Resume::Pending);
        true
    }

    pub(crate) fn resume_pending(self) -> bool {
        self.resume.get_untracked() == Resume::Pending
    }

    pub(crate) fn startup_channel(self) -> Option<String> {
        self.startup_channel.get()
    }

    pub(crate) fn channel_before_guide(self) -> Option<String> {
        self.startup_channel().or_else(|| {
            self.early
                .with(|early| early.as_ref().map(|c| c.name.clone()))
        })
    }

    pub(crate) fn set_startup_channel(self, name: String) {
        self.startup_channel.set(Some(name));
    }

    pub(crate) fn finish_startup(self) {
        self.startup_channel.set(None);
    }

    pub(crate) fn cancel_resume(self) -> bool {
        self.resume.set(Resume::Finished);
        self.startup_channel.with_untracked(Option::is_some)
    }

    pub(crate) fn request_selection(self, id: TuneId) -> Option<Outcome<TuneId>> {
        self.selection.with(|selection| selection.request(id))
    }

    pub(crate) fn supersede_selection(self) -> Option<Outcome<TuneId>> {
        self.selection.with(Selection::supersede)
    }

    pub(crate) fn cancel_selection(self, id: TuneId) -> Option<Outcome<TuneId>> {
        self.selection.with(|selection| selection.cancel(id))
    }

    /// Explicit reopenings continue the same selection and its Sports replay.
    /// A new guide selection of the same archive must never inherit it.
    fn rebind_selection(self, ui: Owner, previous: u64, session: u64, kind: Reopen) {
        self.selection
            .with(|selection| selection.rebind(previous, session, kind));
        crate::root::sports_watch::rebind_replay(ui, previous, session);
    }

    fn stop_selection(self, ui: Owner) {
        let outcome = self.selection.with(Selection::stop);
        crate::root::player::report_to_tune(ui, PlayerTuneReport::Outcome(outcome));
    }

    pub(crate) fn reuse_selection(self, ui: Owner, id: TuneId, admitted: impl FnOnce()) -> bool {
        let session = self.main().health.with_untracked(Health::session);
        let decision = self
            .selection
            .with(|selection| selection.reuse(id, session));
        if decision.outcome != Some(Outcome::Reused(id)) {
            return false;
        }
        admitted();
        self.apply_selection(ui, decision);
        true
    }

    pub(crate) fn waiting_for_admission(self) -> bool {
        self.selection
            .with(|selection| selection.waiting().is_some())
    }

    pub(crate) fn abandoned(self, session: u64) -> bool {
        self.selection
            .with(|selection| selection.abandoned(session))
    }

    pub(crate) fn starting_selection(self) -> Option<TuneId> {
        self.selection.with(|selection| selection.starting())
    }

    fn apply_selection(self, ui: Owner, decision: Decision<TuneId, LiveHistory>) {
        if let Some(history) = decision.history
            && self
                .main()
                .key
                .with_untracked(|key| key.as_ref() == Some(&history.key))
        {
            self.record_live_history(ui, history);
        }
        crate::root::player::report_to_tune(ui, PlayerTuneReport::Outcome(decision.outcome));
    }

    // Health accepts or rejects the event first, including failures from
    // source resolution. Release all borrows before applying effects.
    fn update_health(
        self,
        ui: Owner,
        surface: usize,
        update: impl FnOnce(&mut Health) -> Option<Retry>,
    ) -> Option<Retry> {
        let mut retry = None;
        let mut decision = None;
        self.stream(surface).health.update(|health| {
            retry = update(health);
            if surface == 0 {
                decision = Some(
                    self.selection
                        .with(|selection| selection.observe(health.session(), health.phase())),
                );
            }
        });
        if let Some(decision) = decision {
            self.apply_selection(ui, decision);
        }
        retry
    }

    // Invalidate pre-admission work too. An old PIN or evidence reply
    // must not start a channel over a recording or a different playlist.
    fn leave_selection(self, ui: Owner) {
        self.leave_live(ui, 0);
    }

    /// `surface` leaves live play. One order for every way out: the tune
    /// retires first (its staged choice and parked resume go with it), then
    /// the main selection ends and its outcome is delivered, so nothing the
    /// outcome triggers can restore over the content being left.
    fn leave_live(self, ui: Owner, surface: usize) {
        crate::root::player::report_to_tune(ui, PlayerTuneReport::LeftLive { surface });
        if surface == 0 {
            self.stop_selection(ui);
        }
    }

    /// Leaves the current content (live, a replay, another movie or
    /// recording) before an on-demand start publishes its own. `to` keeps
    /// each kind's steps where they ran before this was one operation;
    /// the differences are pinned by
    /// `on_demand_starts_leave_the_current_content_in_a_fixed_order`.
    fn depart_for_on_demand(self, ui: Owner, to: OnDemandStart) {
        if to == OnDemandStart::Vod {
            crate::playback::interruption::viewer_acted(ui);
            #[cfg(test)]
            admitted_start_tests::observe(ui, admitted_start_tests::StartPhase::ViewerActed);
        }
        crate::playback::seek::cancel(ui);
        #[cfg(test)]
        admitted_start_tests::observe(ui, admitted_start_tests::StartPhase::SeekCancelled);
        crate::playback::on_demand::flush(ui, self, crate::playback::on_demand::Flush::Close);
        #[cfg(test)]
        admitted_start_tests::observe(ui, admitted_start_tests::StartPhase::OnDemandFlushed);
        if to == OnDemandStart::Recording {
            self.vod.set(None);
            #[cfg(test)]
            admitted_start_tests::observe(ui, admitted_start_tests::StartPhase::OnDemandCleared);
        }
        crate::playback::multiview::close(ui);
        #[cfg(test)]
        admitted_start_tests::observe(ui, admitted_start_tests::StartPhase::MultiviewClosed);
        cancel_resolve(0);
        #[cfg(test)]
        admitted_start_tests::observe(ui, admitted_start_tests::StartPhase::ResolveCancelled);
        if to == OnDemandStart::Vod {
            // A recording start replaces the playing recording instead.
            crate::wiring::runtime_owner::runtime().close_recording_playback();
            #[cfg(test)]
            admitted_start_tests::observe(ui, admitted_start_tests::StartPhase::RecordingClosed);
        }
        self.leave_live_for_on_demand(ui);
        #[cfg(test)]
        admitted_start_tests::observe(ui, admitted_start_tests::StartPhase::LeftLive);
    }

    fn leave_live_for_on_demand(self, ui: Owner) {
        crate::root::player::command(ui, crate::root::player::PlayerCommand::CancelPendingZap);
        crate::root::guide::command(ui, crate::root::guide::GuideCommand::ResetBrowsePlayback);
        self.leave_selection(ui);
        self.manual_tune();
        crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPlaying(None));
        let stream = self.main();
        stream.archive.replace(None);
        stream.key.set(None);
        stream.channel_target.set(None);
        crate::root::player::command(
            ui,
            crate::root::player::PlayerCommand::SetPlayback(Playback::Live),
        );
    }

    fn manual_tune(self) {
        self.main().reopen_seek.set(None);
        self.resume.set(Resume::Finished);
        self.early.set(None);
        self.finish_startup();
    }

    fn clear_on_demand(&self) {
        self.vod.set(None);
        self.recorded.set(None);
    }

    /// Update Previous without writing to the store. Startup adoption already
    /// has a saved channel and must not overwrite a newer one.
    fn remember_live_channel(self, key: &str) -> bool {
        let changed = self.history.with_untracked(|h| h.current() != Some(key));
        self.history.update(|h| h.played(key));
        changed
    }

    fn record_live_history(self, ui: Owner, history: LiveHistory) {
        let LiveHistory {
            key,
            group,
            keep_group,
        } = history;
        let changed = self.remember_live_channel(&key);
        if changed || !keep_group {
            let group = group.as_deref();
            let runtime = crate::wiring::runtime_owner::runtime();
            if crate::wiring::data::combined::active(&runtime) {
                if let Some((source, local)) = crate::wiring::data::combined::owner(&runtime, &key)
                {
                    let local_group = group
                        .and_then(iptv_guide::combined::split_key)
                        .filter(|(group_source, _)| *group_source == source.0)
                        .map(|(_, group)| group);
                    save_last_channel(Some(source), &local, local_group);
                }
                runtime.save_combined_last_watched(&key, group);
            } else {
                save_last_channel(
                    crate::root::shared::library_shown_untracked(ui),
                    &key,
                    group,
                );
            }
        }
        if changed {
            crate::guide::favorites::played(&key);
            crate::root::shared::apply(ui, crate::root::shared::SharedCommand::BumpListVersion);
        }
    }

    fn clear_live_history(self) {
        self.history.set(ChannelHistory::default());
    }

    /// Settings clears Previous and unsaved watch time. The current stream
    /// and any tune awaiting admission or Ready still belong to this source.
    pub(crate) fn reset_watch_history(self) {
        self.watching.with(|watching| {
            if let Some(session) = watching {
                session.reset();
            }
        });
        self.clear_live_history();
    }

    fn forget_live_channels(self) {
        self.main().key.set(None);
        self.main().channel_target.set(None);
        self.clear_live_history();
    }

    /// The full-screen player's (surface 0).
    pub fn main(&self) -> Stream {
        self.streams[0]
    }

    pub fn stream(&self, surface: usize) -> Stream {
        self.streams[surface.min(SURFACES - 1)]
    }
}

/// What `surface` plays: surface 0 the playing channel as `playback`
/// says, the others their channel live.
pub fn target(owner: Owner, surface: usize) -> Option<(usize, Playback)> {
    if surface == 0 {
        Some((
            crate::root::player::playing_untracked(owner)?,
            crate::root::player::playback_untracked(owner),
        ))
    } else {
        let channel = crate::root::player::try_player(owner)?
            .stream(surface)
            .channel
            .get_untracked()?;
        Some((channel, Playback::Live))
    }
}

/// `f` after `delay`, under the app's owner.
fn later(owner: Owner, delay: Duration, f: impl FnOnce() + 'static) {
    let Some(player) = crate::root::player::try_player(owner) else {
        return;
    };
    player.owner.run(|| {
        let _task = set_timeout(delay, move || {
            if owner.is_live() {
                f();
            }
        });
    });
}

/// The viewer's clock, with the local UTC offset at `at` (the program's
/// start for catch-up: date placeholders describe that instant).
fn clock(at: Option<i64>) -> Clock {
    let now = crate::kit::clock::wall_unix();
    iptv_runtime::time::playback_clock(now, at)
}

/// Identity and UTC survive a catalog reorder or a different guide epoch.
#[derive(Clone)]
pub(crate) struct PendingArchive {
    key: String,
    at: i64,
    offset: i32,
    pub(super) window: Option<Archive>,
    authority: Option<ResolutionAuthority>,
    guide_offset: i32,
}
impl PendingArchive {
    fn selected(schedule: &dyn Schedule, channel: usize, playback: Playback) -> Option<Self> {
        let Playback::CatchUp {
            start,
            offset,
            window,
        } = playback
        else {
            return None;
        };
        Self::capture(schedule, channel, start, offset, window)
    }

    pub(crate) fn capture(
        schedule: &dyn Schedule,
        channel: usize,
        start: i32,
        offset: i32,
        window: Option<Archive>,
    ) -> Option<Self> {
        Some(Self {
            key: schedule.channel_key(channel)?,
            at: window.map_or_else(|| iptv_core::guide::unix_of(schedule, start), |w| w.start),
            offset,
            window,
            authority: resolution_authority(schedule, channel),
            guide_offset: guide_offset(schedule, channel),
        })
    }

    /// A provisional remap can wait for a missing page. Admission and
    /// publication both require a loaded, still replayable occurrence.
    pub(crate) fn confirmed(&self, schedule: &dyn Schedule, channel: usize, now: i64) -> bool {
        let Some(window) = self.window else {
            return false;
        };
        let Some((epg, local)) = iptv_guide::combined::epg_channel(schedule, channel) else {
            return false;
        };
        let days = schedule.catchup_days(channel);
        days > 0
            && window.start <= now
            && window.start >= now.saturating_sub(i64::from(days) * iptv_epg::DAY)
            && epg.matches_archive(local, window, ArchiveCheck::RequireOccurrence)
    }

    pub(super) fn authority(&self) -> Option<&ResolutionAuthority> {
        self.authority.as_ref()
    }

    /// An explicit menu choice binds the full channel even for a guide gap.
    pub(super) fn remap_listing(&self, schedule: &dyn Schedule) -> Option<(usize, i32)> {
        self.locate(schedule, true)
    }

    pub(crate) fn remap(&self, schedule: &dyn Schedule) -> Option<(usize, Playback)> {
        let (channel, start) = self.locate(schedule, self.window.is_some())?;
        Some((
            channel,
            Playback::CatchUp {
                start,
                offset: self.offset,
                window: self.window,
            },
        ))
    }

    fn locate(&self, schedule: &dyn Schedule, require_same_channel: bool) -> Option<(usize, i32)> {
        let channel = schedule.find_channel(&self.key)?;
        if guide_offset(schedule, channel) != self.guide_offset {
            return None;
        }
        let authority = resolution_authority(schedule, channel);
        let matches = match (&self.authority, &authority) {
            (Some(before), Some(after)) if !require_same_channel => before.same_source(after),
            _ => authority == self.authority,
        };
        if !matches {
            return None;
        }
        if let Some(window) = self.window {
            let (epg, local) = iptv_guide::combined::epg_channel(schedule, channel)?;
            if !epg.matches_archive(local, window, ArchiveCheck::AllowPendingPage) {
                return None;
            }
        }
        let seconds = self.at.checked_sub(schedule.epoch_unix())?;
        if self.window.is_none() && seconds.rem_euclid(60) != 0 {
            return None;
        }
        let start = i32::try_from(seconds.div_euclid(60)).ok()?;
        Some((channel, start))
    }
}

impl Stream {
    /// A seek or reconnect can beat the deferred guide row update. Only the
    /// elapsed offset may change, never the selected airing or its authority.
    fn replay(self, playback: Playback) -> Option<PendingArchive> {
        let Playback::CatchUp { offset, window, .. } = playback else {
            return None;
        };
        let mut choice = self.archive.get()?;
        if self.key.get_untracked().as_ref() != Some(&choice.key) || choice.window != window {
            return None;
        }
        choice.offset = offset;
        Some(choice)
    }

    pub(super) fn seek_target(
        self,
        schedule: &dyn Schedule,
        playback: Playback,
        offset: i32,
    ) -> Option<(usize, Playback)> {
        let mut choice = self.replay(playback)?;
        choice.offset = offset;
        choice.remap(schedule)
    }
}

pub(crate) fn guide_offset(schedule: &dyn Schedule, channel: usize) -> i32 {
    iptv_guide::combined::epg_channel(schedule, channel)
        .map_or(0, |(epg, channel)| epg.epg_offset_minutes(channel))
}

/// Old archive start positions cannot address a different listing after a
/// clock correction, including on seek and health retries.
pub(crate) fn stop_archive_after_clock_edit(
    ui: nsh_core::prelude::Owner,
    before: &dyn Schedule,
    after: &dyn Schedule,
) {
    if !matches!(
        crate::root::player::playback_untracked(ui),
        Playback::CatchUp { .. }
    ) {
        return;
    }
    let Some(key) = crate::root::player::player(ui).main().key.get_untracked() else {
        return;
    };
    if let (Some(old), Some(new)) = (before.find_channel(&key), after.find_channel(&key))
        && guide_offset(before, old) != guide_offset(after, new)
    {
        crate::playback::player_keys::stopped(ui);
    }
}

fn real_schedule(s: &Rc<dyn Schedule>) -> Option<&EpgSchedule> {
    s.as_any()?.downcast_ref::<EpgSchedule>()
}

/// Called by [`Ui::play`] after it set `channel` playing and the playback:
/// opens the stream with a fresh health session.
fn start(
    ui: &Owner,
    channel: usize,
    group: TuneGroup,
    request: TuneRequest,
    prepared: Option<PreparedSports>,
) {
    let ui = *ui;
    let playback = crate::root::player::playback_untracked(ui);
    let live = playback == Playback::Live;
    let now = crate::root::shared::now_ms(ui);
    let mut session = 0;
    let player = crate::root::player::player(ui);
    let main = player.main();
    let previous = main.health.with_untracked(Health::session);
    main.health.update(|h| session = h.start(live, now));
    main.airing.with(|airing| airing.start(session));
    player.manual_tune();
    let schedule = crate::wiring::runtime_owner::schedule();
    let key = schedule.channel_key(channel);
    main.archive
        .replace(PendingArchive::selected(&*schedule, channel, playback));
    main.key.set(key.clone());
    main.channel_target
        .set(iptv_guide::combined::capture_live(&*schedule, channel));
    match request.kind {
        TuneKind::Select(timing) => {
            let history = key
                .filter(|_| live)
                .map(|key| live_history(ui, channel, group, key));
            let decision = player
                .selection
                .with(|selection| selection.bind(request.id, session, timing, history));
            player.apply_selection(ui, decision);
            if !live && player.starting_selection() == Some(request.id) {
                crate::root::sports_watch::bind_replay(ui, request.id);
            }
        }
        TuneKind::Reopen(kind) => {
            player.rebind_selection(ui, previous, session, kind);
        }
    }
    if let Some(prepared) = prepared {
        commit_sports_source(ui, player, 0, session, playback, prepared);
    } else {
        open(ui, 0, session, Default::default(), None);
    }
}

fn live_history(ui: Owner, channel: usize, group: TuneGroup, key: String) -> LiveHistory {
    let keep_group = matches!(group, TuneGroup::Continue);
    let group = match group {
        TuneGroup::Saved(group) => group,
        TuneGroup::Current | TuneGroup::Zap | TuneGroup::Continue => {
            use iptv_presentation::lists::Entry;

            let view = untracked(|| crate::guide::lists::view(ui));
            let catalog = &**view.catalog();
            let group = if view.list().row_of(channel).is_some() {
                match Entry::at(view.list().entry()) {
                    Entry::Group(group) => Some(group),
                    _ => None,
                }
            } else if matches!(group, TuneGroup::Zap) {
                iptv_core::lists::group_of(catalog, channel)
            } else {
                None
            };
            group.map(|index| catalog.group_key(index))
        }
    };
    LiveHistory {
        key,
        group,
        keep_group,
    }
}

fn commit_sports_source(
    ui: Owner,
    player: Player,
    surface: usize,
    session: u64,
    playback: Playback,
    prepared: PreparedSports,
) {
    let stream = player.stream(surface);
    let identity = OpenIdentity::new(prepared.authority, prepared.input);
    stream.airing.with(|airing| {
        airing.set_event(SportsAttempt::new(prepared.choice, playback));
    });
    stream
        .viewing_owner
        .with(|slot| *slot.borrow_mut() = Some(runtime()));
    stream.resume_ms.set(None);
    publish_source(
        ui,
        player,
        surface,
        session,
        prepared.source,
        Some(identity),
    );
}

/// An explicit Play or Pause is idempotent on every host. The play bar uses
/// toggle_pause; dedicated media keys use this same local/remote dispatch.
pub(crate) fn set_paused(ui: Owner, paused: bool) {
    apply_pause(ui, Some(paused));
}

pub fn toggle_pause(ui: Owner) {
    apply_pause(ui, None);
}

fn apply_pause(ui: Owner, requested: Option<bool>) {
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    let cast = cast_playback(ui);
    let local_paused = || crate::root::player::paused_untracked(ui);
    let can_replay = || {
        crate::playback::on_demand::active(ui)
            && player.main().finished.get_untracked()
            && player.main().accepts_native(None)
    };
    crate::playback::interruption::viewer_acted(ui);
    let Some(paused) = cast.route_pause(requested, local_paused, can_replay) else {
        return;
    };
    if !paused && can_replay() {
        crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPaused(false));
        retry_surface(ui, 0, Default::default(), None);
    } else if local_paused() != paused {
        crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPaused(paused));
        crate::playback::on_demand::flush(
            ui,
            player,
            crate::playback::on_demand::Flush::Checkpoint,
        );
    }
}

/// Applies the guide's user-controlled playback block before any PIN check.
pub fn allow_guide_channel(channel: usize) -> bool {
    use iptv_core::guide::{PlaybackBlockReason, PlaybackEligibility};
    match crate::wiring::runtime_owner::schedule().playback_eligibility(channel) {
        PlaybackEligibility::Allowed => true,
        PlaybackEligibility::Blocked(PlaybackBlockReason::Channel) => {
            crate::kit::toast::notify(crate::kit::i18n::tr("Unblock this channel to play it."));
            false
        }
        PlaybackEligibility::Blocked(PlaybackBlockReason::Group) => {
            crate::kit::toast::notify(crate::kit::i18n::tr(
                "Unblock the group to play this channel.",
            ));
            false
        }
    }
}

/// Applies newly published guide blocks to live and catch-up sessions.
pub(crate) fn enforce_guide_blocks(ui: nsh_core::prelude::Owner, schedule: &dyn Schedule) {
    if let Some(early) = resume::source(ui)
        && early_guide_blocked(&early)
    {
        // An early stream is surface 0's startup stop (`stop_surface`):
        // the whole stop-to-Guide sequence.
        crate::playback::player_keys::stopped(ui);
    }
    let mut stopped = false;
    for surface in 0..SURFACES {
        let channel = crate::root::player::player(ui)
            .stream(surface)
            .key
            .get_untracked()
            .and_then(|key| schedule.find_channel(&key));
        if channel.is_some_and(|channel| !schedule.playback_eligibility(channel).is_allowed()) {
            stop_surface(ui, surface);
            stopped = true;
        }
    }
    if stopped {
        crate::playback::multiview::follow(ui);
    }
}

fn early_guide_blocked(early: &resume::Early) -> bool {
    let owner = crate::wiring::runtime_owner::runtime();
    let schedule = crate::wiring::runtime_owner::schedule();
    let key = if crate::wiring::data::combined::active(&owner) {
        if !iptv_runtime::data::combined_includes(&owner, iptv_library::SourceId(early.source_id)) {
            return true;
        }
        iptv_guide::combined::qualified_key(early.source_id, &early.key)
    } else if owner
        .shown_source()
        .is_some_and(|source| source.0 == early.source_id)
    {
        early.key.clone()
    } else {
        return false;
    };
    schedule
        .find_channel(&key)
        .is_some_and(|channel| !schedule.playback_eligibility(channel).is_allowed())
}

/// Surface `surface` (not 0) plays `channel` live, with a fresh health
/// session; the channel history is the full-screen player's only.
/// Returns false when the provider connection cannot be reserved.
pub fn start_surface(ui: nsh_core::prelude::Owner, surface: usize, channel: usize) -> bool {
    start_surface_with_grant(ui, surface, channel, None)
}

pub(crate) fn start_surface_with_grant(
    ui: nsh_core::prelude::Owner,
    surface: usize,
    channel: usize,
    grant: Option<iptv_runtime::parental::VerifiedGrant>,
) -> bool {
    let Some(player) = crate::root::player::try_player(ui) else {
        return false;
    };
    if surface == 0 {
        crate::root::live_tune::tune_with_grant(
            ui,
            channel,
            Playback::Live,
            grant,
            TuneGroup::Current,
            true,
        );
        return crate::root::player::playing_untracked(ui) == Some(channel);
    }
    let admission = if allow_guide_channel(channel) {
        admit_tile(ui, surface, channel, grant)
    } else {
        crate::root::live_tune::PlayAdmission::Rejected
    };
    match admission {
        crate::root::live_tune::PlayAdmission::Admitted => {
            start_surface_admitted(ui, surface, channel)
        }
        crate::root::live_tune::PlayAdmission::Pending => true,
        crate::root::live_tune::PlayAdmission::Rejected => {
            let previous = player.stream(surface).channel.get_untracked();
            crate::root::multiview::command(
                ui,
                crate::root::multiview::MultiviewCommand::RollbackSurface { surface, previous },
            );
            false
        }
    }
}

fn start_surface_admitted(ui: nsh_core::prelude::Owner, surface: usize, channel: usize) -> bool {
    let Some(player) = crate::root::player::try_player(ui) else {
        return false;
    };
    let stream = player.stream(surface);
    let now = crate::root::shared::now_ms(ui);
    let mut session = 0;
    stream.health.update(|h| session = h.start(true, now));
    stream.channel.set(Some(channel));
    stream
        .key
        .set(crate::wiring::runtime_owner::schedule().channel_key(channel));
    log::info!("iptv player {surface}: starting");
    open(ui, surface, session, Default::default(), None);
    true
}

/// Nothing plays: the player closes.
pub fn stop(ui: nsh_core::prelude::Owner) {
    stop_current(ui, None);
}

pub(crate) fn stop_for_handoff(ui: nsh_core::prelude::Owner, target: &iptv_core::parental::Target) {
    stop_current(ui, Some(target));
}

fn stop_current(ui: nsh_core::prelude::Owner, handoff: Option<&iptv_core::parental::Target>) {
    let Some(native_player) = crate::root::player::try_player(ui) else {
        return;
    };
    native_player.leave_live(ui, 0);
    crate::playback::seek::cancel(ui);
    native_player.resume.set(Resume::Finished);
    native_player.early.set(None);
    crate::root::player::command(ui, crate::root::player::PlayerCommand::CancelPendingZap);
    crate::root::guide::command(ui, crate::root::guide::GuideCommand::ResetBrowsePlayback);
    crate::playback::on_demand::flush(ui, native_player, crate::playback::on_demand::Flush::Close);
    if let Some(target) = handoff {
        crate::wiring::runtime_owner::runtime().parental_content_transferred(target);
    } else {
        cast_playback(ui).clear_interruption();
        crate::wiring::runtime_owner::runtime().parental_content_closed();
    }
    native_player.vod.set(None);
    native_player.recorded.set(None);
    crate::wiring::runtime_owner::runtime().close_recording_playback();
    close(ui, native_player, 0);
}

pub fn play_recording(
    ui: nsh_core::prelude::Owner,
    job: iptv_core::recording::Job,
    source: PlaySource,
    resume_ms: u64,
) {
    let Some(native_player) = crate::root::player::try_player(ui) else {
        return;
    };
    if cast_playback(ui).refuse_local_playback() {
        return;
    }
    native_player.depart_for_on_demand(ui, OnDemandStart::Recording);
    native_player.recorded.set(Some((job, source.clone())));
    crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPaused(false));
    #[cfg(test)]
    admitted_start_tests::observe(ui, admitted_start_tests::StartPhase::ChannelPublished);
    release_viewing(0);
    #[cfg(test)]
    admitted_start_tests::observe(ui, admitted_start_tests::StartPhase::ViewingReleased);
    let mut session = 0;
    let stream = native_player.main();
    stream
        .health
        .update(|h| session = h.start(false, crate::root::shared::now_ms(ui)));
    load(ui, 0, session, source);
    crate::root::chrome::apply(
        ui,
        crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
    );
    // load() resets resume for the new session before preparing its source.
    if stream.is_current(session) {
        stream.resume_ms.set(Some(resume_ms));
    }
}

/// Which on-demand start is leaving the current content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OnDemandStart {
    Recording,
    Vod,
}

/// Plays a movie or an episode on surface 0: full screen, or (`full_screen`
/// false) where the screen shows the player now, the preview behind a
/// series' details for its next episode (#187).
pub fn play_vod(
    ui: nsh_core::prelude::Owner,
    playing: iptv_core::vod::Playing,
    source: PlaySource,
    full_screen: bool,
) {
    let Some(native_player) = crate::root::player::try_player(ui) else {
        return;
    };
    if cast_playback(ui).refuse_local_playback() {
        return;
    }
    // Pure: computed before departing, which reads nothing it uses.
    let resume = playing
        .progress
        .resume_ms()
        .saturating_sub(source.timeline_offset_ms);
    native_player.depart_for_on_demand(ui, OnDemandStart::Vod);
    native_player.recorded.set(None);
    native_player.vod.set(Some((playing, source.clone())));
    crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPaused(false));
    #[cfg(test)]
    admitted_start_tests::observe(ui, admitted_start_tests::StartPhase::ChannelPublished);
    let mut session = 0;
    native_player
        .main()
        .health
        .update(|h| session = h.start(false, crate::root::shared::now_ms(ui)));
    load(ui, 0, session, source);
    if resume > 0 {
        native_player.main().resume_ms.set(Some(resume));
    }
    if full_screen {
        crate::root::chrome::apply(
            ui,
            crate::root::chrome::ChromeCommand::ApplyMode(
                crate::kit::mode::Action::EnterFullscreen,
            ),
        );
    }
}

/// Surface `surface` plays nothing (surface 0 keeps its channel's key;
/// [`stop`] is its own).
pub fn stop_surface(ui: nsh_core::prelude::Owner, surface: usize) {
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    if surface == 0 {
        if player.startup_channel.with_untracked(Option::is_some)
            || player.early.with_untracked(Option::is_some)
        {
            crate::playback::player_keys::stopped(ui);
        } else {
            crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPlaying(None));
            stop(ui);
        }
        return;
    }
    let stream = player.stream(surface);
    stream.channel.set(None);
    stream.key.set(None);
    stream.channel_target.set(None);
    close(ui, player, surface);
    // A player window's stream ended (Stop, a refused or locked channel):
    // the window stays, playing nothing.
    if let Some(id) = crate::playback::player_windows::session_on(ui, surface) {
        crate::root::player_windows::command(
            ui,
            crate::root::player_windows::WindowCommand::Stop(id),
        );
    }
}

pub(super) fn begin_recovery(surface: usize) {
    crate::wiring::runtime_owner::runtime().begin_viewing_recovery(surface);
}

fn release_viewing(surface: usize) {
    crate::wiring::runtime_owner::runtime().release_viewing(surface);
}

fn close(owner: Owner, player: Player, surface: usize) {
    if !owner.is_live() {
        return;
    }
    player.leave_live(owner, surface);
    if surface == 0 {
        player.finish_startup();
    }
    release_viewing(surface);
    cancel_resolve(surface);
    let stream = player.stream(surface);
    stream.publication.update(|publication| publication.clear());
    stream.health.update(Health::stop);
    stream.airing.with(AiringPlayback::clear);
    stream.archive.replace(None);
    stream.parked.set(None);
    stream.source.set(None);
    stream.timeline.set(Default::default());
    stream.seek.set(None);
    stream.resume_ms.set(None);
    stream.reopen_seek.set(None);
    crate::playback::media::reset(stream, surface);
}

/// Resume through fresh authorization, separate from transport recovery/backoff.
pub(crate) fn reauthorize(ui: nsh_core::prelude::Owner, surface: usize, allowed: bool) {
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    let stream = player.stream(surface);
    if !allowed {
        stop_surface(ui, surface);
        // Said in the window whose stream stopped.
        crate::kit::toast::notify_on(
            surface,
            crate::kit::i18n::tr("Provider connection reserved for recording"),
        );
        return;
    }
    let previous = stream.health.with_untracked(Health::session);
    if surface == 0 && crate::root::player::main_choice_waiting(ui) {
        crate::root::player::report_to_tune(
            ui,
            PlayerTuneReport::MainDisplaced { session: previous },
        );
        return;
    }
    if let Some(attempt) = airing::attempt(ui, stream, previous) {
        reauthorize_airing(ui, surface, attempt);
        return;
    }
    let mut session = None;
    stream
        .health
        .update(|health| session = health.reauthorize(crate::root::shared::now_ms(ui)));
    if let Some(session) = session {
        stream.parked.set(None);
        if surface == 0 {
            player.rebind_selection(ui, previous, session, Reopen::Reauthorize);
            recover::resume_position(ui);
        }
        #[cfg(feature = "test-support")]
        let _prep_hint = iptv_runtime::Runtime::source_preparation_hint(surface, "reauthorize");
        open(ui, surface, session, Default::default(), None);
    }
}

fn vod_reopen_position(
    finished: bool,
    pending_seek: Option<u64>,
    timeline: iptv_presentation::on_demand::Timeline,
    source: &PlaySource,
    checkpoint_ms: u64,
) -> u64 {
    if finished {
        0
    } else if let Some(seek) = pending_seek {
        seek.saturating_add(source.timeline_offset_ms)
    } else if !timeline.observed && iptv_providers::emby::is_authenticated_stream(source) {
        // A replacement stream may be requested before the first native sample.
        checkpoint_ms
    } else {
        timeline.position_ms
    }
}

/// The subject of one asynchronous parental check. A matching row number
/// cannot prove that the channel is still the one that passed the check.
enum OpenTarget {
    Live {
        key: String,
        authority: Option<iptv_guide::playback::ResolutionAuthority>,
    },
    Archive(PendingArchive),
}

impl OpenTarget {
    fn capture(stream: Stream, schedule: &dyn Schedule, playback: Playback) -> Option<Self> {
        match playback {
            Playback::Live => {
                let key = stream.key.get_untracked()?;
                let row = schedule.find_channel(&key)?;
                Some(Self::Live {
                    key,
                    authority: resolution_authority(schedule, row),
                })
            }
            Playback::CatchUp { .. } => Some(Self::Archive(stream.replay(playback)?)),
        }
    }

    fn remap(&self, schedule: &dyn Schedule) -> Option<(usize, Playback)> {
        match self {
            Self::Live { key, authority } => {
                let channel = schedule.find_channel(key)?;
                (resolution_authority(schedule, channel).as_ref() == authority.as_ref())
                    .then_some((channel, Playback::Live))
            }
            Self::Archive(choice) => choice.remap(schedule),
        }
    }
}

/// Resolves what `surface` plays and hands the stream to its player.
fn open(
    ui: Owner,
    surface: usize,
    session: u64,
    preference: StreamPreference,
    seek_position: Option<u64>,
) {
    let Some(native_player) = crate::root::player::try_player(ui) else {
        return;
    };
    let stream = native_player.stream(surface);
    if !ui.is_live() || !stream.is_current(session) {
        return;
    }
    #[cfg(feature = "test-support")]
    iptv_runtime::Runtime::bind_source_preparation_session(surface, session);
    stream.publication.update(|publication| publication.clear());
    if surface == 0
        && let Some((playing, source)) = native_player.vod.get_untracked()
    {
        if let Some(position) = seek_position.or_else(|| {
            // A decoder fallback may arrive before the replacement reports a position.
            let (position, existing_preference) = stream.reopen_seek.get_untracked()?;
            (preference == StreamPreference::Transcode && existing_preference != preference)
                .then_some(position)
        }) {
            stream.reopen_seek.set(Some((position, preference)));
        }
        let (position, preference) = stream.reopen_seek.get_untracked().unwrap_or_else(|| {
            (
                vod_reopen_position(
                    stream.finished.get_untracked(),
                    stream.resume_ms.get_untracked(),
                    stream.timeline.get_untracked(),
                    &source,
                    playing.progress.position_ms,
                ),
                preference,
            )
        });
        // Read the ended position first so Play restarts at zero. Invalidate
        // pending autoplay before yielding to the provider for a new URL.
        native_player.clear_ended();
        let key = playing.key.clone();
        crate::wiring::tasks::spawn_in_app(async move {
            let owner = crate::wiring::runtime_owner::runtime();
            let resolved = owner
                .vod_reopen(playing.details, key.clone(), position, preference)
                .await;
            if !ui.is_live()
                || !stream.is_current(session)
                || !native_player
                    .vod
                    .with_untracked(|p| p.as_ref().is_some_and(|(p, _)| p.key == key))
            {
                return;
            }
            match resolved {
                Ok((mut playing, source))
                    if owner.reserve_viewing(0, iptv_library::SourceId(key.source)) =>
                {
                    crate::playback::on_demand::flush(
                        ui,
                        native_player,
                        crate::playback::on_demand::Flush::Close,
                    );
                    let position = if source.timeline_offset_ms > 0 {
                        playing.progress.position_ms
                    } else {
                        position
                    };
                    let seek = position.saturating_sub(source.timeline_offset_ms);
                    playing.progress.position_ms = position;
                    native_player.vod.set(Some((playing, source.clone())));
                    load(ui, 0, session, source);
                    if seek > 0 {
                        stream.resume_ms.set(Some(seek));
                    }
                }
                Ok(_) => fail(
                    ui,
                    0,
                    session,
                    ErrorKind::Http(429),
                    crate::kit::i18n::tr("Provider connection reserved for recording").into(),
                ),
                Err(error) => {
                    let allowed = native_player.vod.with_untracked(|p| {
                        p.as_ref().is_some_and(|(p, _)| {
                            owner.parental_allowed(&Runtime::vod_target(&p.key))
                                && p.parent.as_ref().is_none_or(|key| {
                                    owner.parental_allowed(&Runtime::vod_target(key))
                                })
                        })
                    });
                    if allowed {
                        let message = match error.unavailable_reason() {
                            Some(message @ (EMBY_SIGN_IN | EMBY_UNREACHABLE)) => message,
                            _ => crate::kit::i18n::tr("On-demand playback unavailable"),
                        };
                        fail(ui, 0, session, ErrorKind::Resolve, message.into());
                    } else {
                        stop_surface(ui, 0);
                    }
                }
            }
        });
        return;
    }

    let Some((_, playback)) = target(ui, surface) else {
        open_allowed(ui, native_player, surface, session);
        return;
    };
    // Never authorize the row that happens to occupy the old position.
    let schedule = crate::wiring::runtime_owner::schedule();
    let Some(choice) = OpenTarget::capture(stream, &*schedule, playback) else {
        // An empty guide has no channel to authorize. Keep the ordinary
        // unavailable-channel failure path until a catalog arrives.
        fail(
            ui,
            surface,
            session,
            ErrorKind::Unavailable,
            key("no channel").into(),
        );
        return;
    };
    let Some((channel, playback)) = choice.remap(&*schedule) else {
        stop_surface(ui, surface);
        return;
    };
    if target(ui, surface) != Some((channel, playback)) {
        apply_open_target(ui, stream, surface, channel, playback);
    }
    if let Some(subject) = live_target(ui, channel) {
        let continuation = async move {
            let owner = crate::wiring::runtime_owner::runtime();
            let allowed = owner
                .live_channel_allowed(iptv_library::SourceId(subject.source), subject.id.clone())
                .await
                .unwrap_or(false);
            #[cfg(feature = "test-support")]
            owner
                .wait_boundary_delay("store_results", "live_authorization")
                .await;
            if !ui.is_live() || !stream.is_current(session) {
                return;
            }
            if allowed
                && let Some((channel, playback)) = choice.remap(&*owner.schedule())
                && live_target(ui, channel).as_ref() == Some(&subject)
            {
                if target(ui, surface) != Some((channel, playback)) {
                    apply_open_target(ui, stream, surface, channel, playback);
                }
                open_allowed(ui, native_player, surface, session);
            } else {
                stop_surface(ui, surface);
            }
        };
        #[cfg(feature = "test-support")]
        let continuation = acknowledge(
            surface,
            PlaybackContinuation::LiveAuthorization,
            continuation,
        );
        crate::wiring::tasks::spawn_in_app(continuation);
    } else {
        open_allowed(ui, native_player, surface, session);
    }
}
fn open_recorded(ui: Owner, player: Player, surface: usize, session: u64) -> bool {
    if surface != 0 {
        return false;
    }
    let Some((job, source)) = player.recorded.get_untracked() else {
        return false;
    };
    let main = player.main();
    let position = if main.finished.get_untracked() {
        0
    } else {
        main.resume_ms
            .get_untracked()
            .unwrap_or_else(|| main.timeline.get_untracked().position_ms)
    };
    let owner = crate::wiring::runtime_owner::runtime();
    crate::wiring::tasks::spawn_in_app(async move {
        let target = iptv_core::parental::Target::live(job.request.source, job.request.channel);
        let allowed = owner.parental_check(&target).await.is_ok();
        if !ui.is_live() || !main.is_current(session) {
            return;
        }
        if allowed {
            load(ui, surface, session, source);
            main.resume_ms.set(Some(position));
        } else {
            stop(ui);
        }
    });
    true
}

fn open_early_resume(ui: Owner, player: Player, surface: usize, session: u64) {
    let Some(early) = resume::source(ui).filter(|_| surface == 0) else {
        close(ui, player, surface);
        return;
    };
    let main = player.main();
    crate::wiring::tasks::spawn_in_app(async move {
        let owner = crate::wiring::runtime_owner::runtime();
        let source = iptv_library::SourceId(early.source_id);
        let channel = iptv_providers::ContentId::from_stored(early.key.clone());
        let row = iptv_runtime::commands::channel(&owner, source, channel).await;
        if !ui.is_live() || !main.is_current(session) {
            return;
        }
        match row {
            Ok(Some(row)) if !row.blocked => {}
            Ok(_) => {
                crate::playback::player_keys::stopped(ui);
                return;
            }
            Err(_) => {
                fail(
                    ui,
                    surface,
                    session,
                    ErrorKind::Other,
                    crate::kit::i18n::tr("Playlist unavailable").into(),
                );
                return;
            }
        }
        if owner.reserve_live_viewing(0, source, &early.key) {
            load_authorized(ui, 0, session, early.source, Some(early.authority));
        } else {
            fail(
                ui,
                0,
                session,
                ErrorKind::Http(429),
                crate::kit::i18n::tr("Provider connection reserved for recording").into(),
            );
        }
    });
}

fn open_allowed(ui: Owner, player: Player, surface: usize, session: u64) {
    let stream = player.stream(surface);
    if open_recorded(ui, player, surface, session) {
        return;
    }
    // What the surface asked for before is no longer wanted.
    cancel_resolve(surface);
    let Some((channel, playback)) = target(ui, surface) else {
        open_early_resume(ui, player, surface, session);
        return;
    };
    if !crate::wiring::viewing::try_reserve_viewing(
        surface,
        channel,
        matches!(playback, Playback::Live),
    ) {
        fail(
            ui,
            surface,
            session,
            ErrorKind::Http(429),
            crate::kit::i18n::tr("Provider connection reserved for recording").into(),
        );
        return;
    }
    let schedule = crate::wiring::runtime_owner::schedule();
    // An older day's program: capture semantic identity and UTC before
    // waiting. A catalog replacement can synchronously complete this waiter before
    // the deferred follow_playing effect has remapped the numeric row.
    if let Playback::CatchUp { start, window, .. } = playback {
        let request = ArchivePageRequest {
            window: ui,
            stream,
            surface,
            session,
            playback,
            pending: stream.replay(playback),
        };
        if !crate::wiring::data::pages::ready(
            &crate::wiring::runtime_owner::runtime(),
            &schedule,
            channel,
            window.map_or_else(|| iptv_core::guide::unix_of(&*schedule, start), |w| w.start),
            move |result| request.complete(result),
        ) {
            return;
        }
    }
    let combined = schedule
        .as_any()
        .and_then(|s| s.downcast_ref::<iptv_guide::combined::CombinedSchedule>());
    if real_schedule(&schedule).is_none() && combined.is_none() {
        // The synthetic guide plays the local test streams (debug builds).
        match synthetic_url(&*schedule, channel, playback) {
            Some(url) => load(ui, surface, session, PlaySource::new(url)),
            None => fail(
                ui,
                surface,
                session,
                ErrorKind::Unavailable,
                key("no stream").into(),
            ),
        }
        return;
    };
    let Some(resolution) = guide_stream_resolution(&*schedule, channel, playback) else {
        fail(
            ui,
            surface,
            session,
            ErrorKind::Unavailable,
            crate::kit::i18n::tr("Guide time changed. Choose the program again.").into(),
        );
        return;
    };
    let authority = resolution_authority(&*schedule, channel);
    match resolution {
        Resolution::Play(source) => load_authorized(ui, surface, session, source, authority),
        resolution @ Resolution::StalkerLink(_) => resolve_link(
            ui,
            surface,
            session,
            resolution,
            schedule.clone(),
            authority,
        ),
        Resolution::Unavailable(why) => {
            let detail = match why {
                Unavailable::NoChannel => key("no channel").to_owned(),
                Unavailable::NeedsAccount => key("no account").to_owned(),
                Unavailable::NoArchive(e) => format!("{e:?}"),
            };
            fail(ui, surface, session, ErrorKind::Unavailable, detail);
        }
    }
}

/// Resolve a guide selection using the member schedule's own channel.
/// Exact listings must still match after a PIN or page wait.
pub(crate) fn guide_stream_resolution(
    schedule: &dyn Schedule,
    channel: usize,
    playback: Playback,
) -> Option<Resolution> {
    let (epg, local) = iptv_guide::combined::epg_channel(schedule, channel)?;
    let (archive, offset) = match playback {
        Playback::Live => (None, 0),
        Playback::CatchUp {
            window: Some(window),
            offset,
            ..
        } => {
            return epg.resolve_archive(
                local,
                window,
                i64::from(offset),
                clock(Some(window.start)),
            );
        }
        Playback::CatchUp {
            start,
            offset,
            window: None,
        } => (Some(schedule.program_at(channel, start)), offset),
    };
    // CombinedSchedule converts its projected program to the member's guide
    // epoch. Both a direct source and a portal request use the same resolver.
    let clock = clock(archive.map(|p| iptv_core::guide::unix_of(schedule, p.start)));
    if let Some(combined) = schedule
        .as_any()
        .and_then(|schedule| schedule.downcast_ref::<iptv_guide::combined::CombinedSchedule>())
    {
        Some(combined.resolve_from(channel, archive, i64::from(offset), clock))
    } else {
        Some(epg.resolve_from(local, archive, i64::from(offset), clock))
    }
}

struct ArchivePageRequest {
    window: Owner,
    stream: Stream,
    surface: usize,
    session: u64,
    playback: Playback,
    pending: Option<PendingArchive>,
}

impl ArchivePageRequest {
    fn complete(self, result: Result<(), iptv_runtime::data::pages::PageReadError>) {
        let Self {
            window: ui,
            stream,
            surface,
            session,
            playback,
            pending,
        } = self;
        if !ui.is_live()
            || !stream.is_current(session)
            || (surface == 0 && crate::root::player::playback_untracked(ui) != playback)
        {
            return;
        }
        let target = result.ok().and_then(|()| {
            pending.and_then(|pending| pending.remap(&*crate::wiring::runtime_owner::schedule()))
        });
        if let Some((channel, playback)) = target {
            apply_open_target(ui, stream, surface, channel, playback);
            open(ui, surface, session, Default::default(), None);
        } else {
            fail(
                ui,
                surface,
                session,
                ErrorKind::Unavailable,
                crate::kit::i18n::tr("Program guide could not be loaded").into(),
            );
        }
    }
}

fn apply_open_target(
    ui: Owner,
    stream: Stream,
    surface: usize,
    channel: usize,
    playback: Playback,
) {
    batch(|| {
        if surface == 0 {
            crate::root::player::command(
                ui,
                crate::root::player::PlayerCommand::SetPlaying(Some(channel)),
            );
            crate::root::player::command(
                ui,
                crate::root::player::PlayerCommand::SetPlayback(playback),
            );
        } else {
            stream.channel.set(Some(channel));
        }
    });
}

fn source_allowed(ui: Owner, player: Player, surface: usize) -> bool {
    let owner = crate::wiring::runtime_owner::runtime();
    if surface == 0
        && let Some((playing, _)) = player.vod.get_untracked()
    {
        owner.parental_allowed(&Runtime::vod_target(&playing.key))
            && playing
                .parent
                .as_ref()
                .is_none_or(|p| owner.parental_allowed(&Runtime::vod_target(p)))
    } else if surface == 0
        && let Some((job, _)) = player.recorded.get_untracked()
    {
        owner.parental_allowed(&iptv_core::parental::Target::live(
            job.request.source,
            job.request.channel,
        ))
    } else if let Some((channel, _)) = target(ui, surface) {
        crate::wiring::runtime_owner::schedule()
            .playback_eligibility(channel)
            .is_allowed()
            && live_target(ui, channel).is_none_or(|t| owner.parental_allowed(&t))
    } else if let Some(early) = resume::source(ui) {
        !early_guide_blocked(&early)
            && owner.parental_allowed(&iptv_core::parental::Target::live(
                early.source_id,
                early.key,
            ))
    } else {
        true
    }
}

/// Admission refused the stream for the playlist's streams at once (other
/// streams, recordings or a cast hold them). The channel resolved; its
/// address is present.
fn fail_capacity(
    ui: nsh_core::prelude::Owner,
    player: Player,
    surface: usize,
    session: u64,
    error: &iptv_runtime::Error,
) -> bool {
    if !error.provider_capacity() {
        return false;
    }
    let stream = player.stream(surface);
    if !ui.is_live() || !stream.is_current(session) {
        return true;
    }
    // A player window's stream past the playlist's streams at once: retrying
    // Patina's own refusal only reconnects forever. Say so, as the check
    // before playing does, and leave the window on its guide.
    if surface != 0 && crate::playback::player_windows::mounted(ui, surface) {
        // Said in that window, wherever the viewer is now.
        crate::kit::toast::notify_on(
            surface,
            crate::kit::i18n::tr(
                "No provider connection available; stop another stream or check Streams at once",
            ),
        );
        stop_surface(ui, surface);
        return true;
    }
    // Patina's own refusal: a card that says so and does not retry (#482).
    // The viewer stops another stream or raises Streams at once, then
    // tries again.
    fail(
        ui,
        surface,
        session,
        ErrorKind::StreamLimit,
        crate::kit::i18n::tr("No provider connection available; check Streams at once").into(),
    );
    true
}

fn resolution_authority(
    schedule: &dyn Schedule,
    channel: usize,
) -> Option<iptv_guide::playback::ResolutionAuthority> {
    Runtime::playback_authority(schedule, channel)
}

fn load(ui: nsh_core::prelude::Owner, surface: usize, session: u64, source: PlaySource) {
    let authority = target(ui, surface)
        .and_then(|(channel, _)| {
            resolution_authority(&*crate::wiring::runtime_owner::schedule(), channel)
        })
        .or_else(|| resume::source(ui).map(|early| early.authority));
    load_authorized(ui, surface, session, source, authority);
}

fn load_authorized(
    ui: nsh_core::prelude::Owner,
    surface: usize,
    session: u64,
    mut source: PlaySource,
    authority: Option<iptv_guide::playback::ResolutionAuthority>,
) {
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    let stream = player.stream(surface);
    if !ui.is_live() || !stream.is_current(session) {
        return;
    }
    let may_probe = stream
        .publication
        .with_untracked(|publication| publication.may_probe_replacement());
    stream.publication.update(|publication| publication.clear());
    // Recheck timed grants after asynchronous resolution, before the decoder
    // sees a stream. The runtime already checked current durable membership.
    let owner = crate::wiring::runtime_owner::runtime();
    let allowed = source_allowed(ui, player, surface);
    if !allowed {
        stop_surface(ui, surface);
        return;
    }

    stream
        .viewing_owner
        .with(|slot| *slot.borrow_mut() = Some(Rc::clone(&owner)));
    owner.apply_user_agent(&mut source.headers);
    source.allow_https_downgrade = owner.allows_https_downgrade();
    let open_identity = authority
        .as_ref()
        .filter(|_| surface == 0)
        .map(|authority| OpenIdentity::new(authority.clone(), source.clone()));
    // Callers set a resume request immediately after load(). Preparation may
    // finish later, so clear the previous session before that request is set.
    stream.resume_ms.set(None);
    let identity = if stream.health.with_untracked(|h| h.live()) {
        target(ui, surface)
            .and_then(|(channel, _)| {
                crate::wiring::runtime_owner::schedule()
                    .channel_key(channel)
                    .and_then(|key| crate::wiring::data::combined::owner(&owner, &key))
            })
            .or_else(|| {
                resume::source(ui).map(|early| (iptv_library::SourceId(early.source_id), early.key))
            })
    } else {
        None
    };
    if let Some((source_id, channel)) = identity.clone().filter(|_| may_probe) {
        let Some(authority) = authority else {
            fail(
                ui,
                surface,
                session,
                ErrorKind::Unavailable,
                crate::kit::i18n::tr("Channel unavailable").into(),
            );
            return;
        };
        #[cfg(feature = "test-support")]
        iptv_runtime::Runtime::stage_source_preparation_phase(
            surface,
            session,
            if surface > 0 {
                "multiview_tile"
            } else {
                "live"
            },
        );
        let prepared = owner.prepare_live_source(surface, source_id, channel, source, authority);
        let continuation = async move {
            let result = prepared.await;
            if !ui.is_live() || !stream.is_current(session) {
                return;
            }
            match result {
                Ok(source) => publish_source(ui, player, surface, session, source, open_identity),
                Err(error) => {
                    if !fail_capacity(ui, player, surface, session, &error) {
                        fail(
                            ui,
                            surface,
                            session,
                            ErrorKind::Unavailable,
                            crate::kit::i18n::tr("Channel unavailable").into(),
                        );
                    }
                }
            }
        };
        #[cfg(feature = "test-support")]
        let continuation =
            acknowledge(surface, PlaybackContinuation::LivePreparation, continuation);
        crate::wiring::tasks::spawn_in_app(continuation);
    } else {
        let vod_authority = if surface == 0
            && let Some((playing, _)) = player.vod.get_untracked()
        {
            match owner.vod_publication_authority(&playing) {
                Ok(authority) => Some(owner.validate_vod_publication(authority)),
                Err(_) => {
                    stop_surface(ui, surface);
                    return;
                }
            }
        } else {
            None
        };
        let provider = identity.or_else(|| {
            if surface == 0
                && let Some((playing, _)) = player.vod.get_untracked()
            {
                Some((
                    iptv_library::SourceId(playing.key.source),
                    format!("vod:{:?}:{}", playing.key.kind, playing.key.id),
                ))
            } else if player.recorded.with_untracked(Option::is_none) {
                target(ui, surface)
                    .and_then(|(channel, _)| {
                        crate::wiring::runtime_owner::schedule().channel_key(channel)
                    })
                    .and_then(|key| crate::wiring::data::combined::owner(&owner, &key))
            } else {
                None
            }
        });
        #[cfg(feature = "test-support")]
        iptv_runtime::Runtime::stage_source_preparation_phase(
            surface,
            session,
            if surface > 0 {
                "multiview_tile"
            } else {
                "independent"
            },
        );
        // The guide can change while the relay prepares this exact replay.
        // Keep its original authority even when a replacement reuses the key.
        let replay = match target(ui, surface) {
            Some((
                _,
                playback @ Playback::CatchUp {
                    window: Some(_), ..
                },
            )) => {
                let Some(pending) = stream.replay(playback) else {
                    stop_surface(ui, surface);
                    return;
                };
                Some(pending)
            }
            _ => None,
        };
        let prepared = owner.prepare_independent_source(surface, provider, source, authority);
        let continuation = async move {
            let result = prepared.await;
            #[cfg(feature = "test-support")]
            owner
                .wait_boundary_hold("playback_continuation", "independent_preparation")
                .await;
            if !ui.is_live() || !stream.is_current(session) {
                return;
            }
            let source = match result {
                Ok(source) => source,
                Err(error) => {
                    if !fail_capacity(ui, player, surface, session, &error) {
                        stop_surface(ui, surface);
                    }
                    return;
                }
            };
            if let Some(authority) = vod_authority {
                let authorized = authority.await;
                if !ui.is_live() || !stream.is_current(session) {
                    return;
                }
                if !authorized {
                    stop_surface(ui, surface);
                    return;
                }
            }
            if let Some(pending) = replay {
                let schedule = owner.schedule();
                let Some((channel, playback)) = pending.remap(&*schedule).filter(|(row, _)| {
                    pending.confirmed(&*schedule, *row, crate::kit::clock::wall_unix())
                }) else {
                    stop_surface(ui, surface);
                    crate::kit::toast::notify(crate::kit::i18n::tr(
                        "Guide time changed. Choose the program again.",
                    ));
                    return;
                };
                if target(ui, surface) != Some((channel, playback)) {
                    apply_open_target(ui, stream, surface, channel, playback);
                }
            }
            publish_source(ui, player, surface, session, source, open_identity);
        };
        #[cfg(feature = "test-support")]
        let continuation = acknowledge(
            surface,
            PlaybackContinuation::IndependentPreparation,
            continuation,
        );
        crate::wiring::tasks::spawn_in_app(continuation);
    }
}

fn publish_source(
    ui: Owner,
    player: Player,
    surface: usize,
    session: u64,
    source: PlaySource,
    identity: Option<OpenIdentity>,
) {
    let stream = player.stream(surface);
    if !ui.is_live() || !stream.is_current(session) {
        log::debug!(target: "iptv_app::source_publication", "prepared source superseded");
        return;
    }
    if !source_allowed(ui, player, surface) {
        log::debug!(target: "iptv_app::source_publication", "prepared source denied");
        stop_surface(ui, surface);
        return;
    }
    let (live, reconnect) = stream
        .health
        .with_untracked(|h| (h.live(), h.reconnecting()));
    if surface == 0 {
        crate::kit::startup::mark("player opened");
    }
    // The token this open publishes: its `firstRender` line names it.
    let token = stream.token.get_untracked() + 1;
    log::info!(
        "iptv player {surface} open: session {session}, token {token}, {} header(s){}",
        source.headers.len(),
        if reconnect { ", reconnecting" } else { "" }
    );
    let ownership = if surface == 0 && player.recorded.with_untracked(Option::is_some) {
        iptv_core::playback::SourceOwnership::Local
    } else if crate::wiring::runtime_owner::runtime().owns_viewing_source(surface, &source) {
        iptv_core::playback::SourceOwnership::RuntimeProvider
    } else {
        iptv_core::playback::SourceOwnership::NativeProvider
    };
    if !ui.is_live() || !stream.is_current(session) {
        return;
    }
    // One write for the player: the `source` prop must never see the new
    // token with the old url (a host would open the old stream again
    // first, as leaving multiview did).
    batch(|| {
        stream.live.set(live);
        stream.reconnect.set(reconnect);
        stream.token.set(token);
        stream
            .publication
            .update(|publication| publication.publish(session, token, ownership));
        stream.position_ms.set(0);
        stream.finished.set(false);
        stream.timeline.set(Default::default());
        stream.seek.set(None);
        // A new stream: its own tracks, from the default choices.
        crate::playback::media::reset(stream, surface);
        stream.source.set(Some(source));
        stream
            .airing
            .with(|airing| airing.published(session, identity));
    });
    log::debug!(target: "iptv_app::source_publication", "published source to player");
    let now = crate::root::shared::now_ms(ui);
    stream.health.update(|h| h.resolved(now));
    if surface == 0 && crate::host::is_tui_mode() {
        player.finish_startup();
    }
    watch_stall(ui, surface);
}

/// Cancels `surface`'s link request in flight, if any: the viewer zapped,
/// the surface reopens or plays nothing.
fn cancel_resolve(surface: usize) {
    crate::wiring::runtime_owner::runtime()
        .cancel_stream_resolution(StreamPurpose::Surface(surface));
}

fn resolve_failure(failure: ResolveFailure) -> (ErrorKind, String) {
    match failure {
        ResolveFailure::Network => (ErrorKind::Network, crate::kit::i18n::tr("Network").into()),
        ResolveFailure::TimedOut => (
            ErrorKind::Network,
            crate::kit::i18n::tr("The request timed out").into(),
        ),
        ResolveFailure::Portal(ImportErrorKind::AuthFailed) => (
            ErrorKind::Account,
            crate::kit::i18n::tr("Portal authentication unavailable").into(),
        ),
        ResolveFailure::Portal(_) => (ErrorKind::Resolve, crate::kit::i18n::tr("Portal").into()),
        ResolveFailure::Unavailable | ResolveFailure::Cancelled => (
            ErrorKind::Unavailable,
            crate::kit::i18n::tr("Channel unavailable").into(),
        ),
    }
}

/// Resolves a Stalker stream on the runtime's network executor; the result
/// comes back to the UI thread. Opening anything else on the surface, or
/// closing it, cancels the request (`cancel_resolve`).
fn resolve_link(
    ui: nsh_core::prelude::Owner,
    surface: usize,
    session: u64,
    resolution: Resolution,
    schedule: Rc<dyn Schedule>,
    authority: Option<iptv_guide::playback::ResolutionAuthority>,
) {
    let Some(player) = crate::root::player::try_player(ui) else {
        return;
    };
    let stream = player.stream(surface);
    let context =
        target(ui, surface).and_then(|(channel, _)| Runtime::playback_context(&*schedule, channel));
    let owner = crate::wiring::runtime_owner::runtime();
    let request = owner.resolve_stream(StreamPurpose::Surface(surface), resolution, context);
    let _task = player.owner.run(|| {
        spawn(crate::wiring::runtime_owner::in_runtime(async move {
            let resolved = request.await;
            if !ui.is_live() || !stream.is_current(session) {
                return;
            }
            match resolved {
                Ok(source) => load_authorized(ui, surface, session, source, authority),
                Err(ResolveFailure::Cancelled) => {}
                Err(failure) => {
                    let (kind, detail) = resolve_failure(failure);
                    fail(ui, surface, session, kind, detail);
                }
            }
        }))
    });
}

impl Player {
    /// While a live start is provisional, Previous means the last channel
    /// that earned history. Otherwise use the one before it.
    pub(crate) fn previous_key(self) -> Option<String> {
        self.history.with(|history| {
            let current = history.current();
            let provisional = self.selection.with(|selection| {
                selection
                    .provisional()
                    .is_some_and(|pending| Some(pending.key.as_str()) != current)
            });
            if provisional {
                current
            } else {
                history.previous()
            }
            .map(str::to_owned)
        })
    }
}

/// From catch-up back to the live stream of the playing channel.
pub fn go_live(ui: nsh_core::prelude::Owner) {
    if let (Some(channel), Playback::CatchUp { .. }) = (
        crate::root::player::playing_untracked(ui),
        crate::root::player::playback_untracked(ui),
    ) {
        crate::playback::player::play(ui, channel, Playback::Live, TuneGroup::Continue);
        crate::root::panels::present_started(ui, crate::root::panels::Started::InPlace);
    }
}

/// Why playback no longer belongs to the shown playlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceLeft {
    /// Another playlist's data is shown (`data.rs`).
    Replaced,
    /// The playlist was deleted.
    Removed(iptv_runtime::model::SourceId),
}

/// The one entry for a playlist that playback must leave: replaced by
/// another, or removed. Each case runs its own steps in its own order
/// (below); the runtime events call only this.
pub fn source_left(ui: Owner, left: SourceLeft) {
    match left {
        SourceLeft::Replaced => replaced(ui),
        SourceLeft::Removed(source) => removed(ui, source),
    }
}

/// Retire playback independent of the guide and forget the deleted source's last channel.
fn removed(ui: Owner, source: iptv_runtime::model::SourceId) {
    if let Some(player) = crate::root::player::try_player(ui)
        && (player.vod.with_untracked(|vod| {
            vod.as_ref()
                .is_some_and(|(playing, _)| playing.key.source == source.0)
        }) || player.early.with_untracked(|early| {
            early
                .as_ref()
                .is_some_and(|playing| playing.source_id == source.0)
        }))
    {
        crate::playback::player_keys::stopped(ui);
    }
    crate::wiring::runtime_owner::runtime().forget_last_channel(source);
}
/// The last channel of playlist `source` (the shared one of older builds
/// for none), a write still queued included.
fn load_last_channel(
    source: Option<iptv_runtime::model::SourceId>,
) -> Option<iptv_runtime::model::LastWatched> {
    crate::wiring::runtime_owner::runtime().load_last_watched(source)
}
/// Queues the write: a zap never waits for the disk.
fn save_last_channel(
    source: Option<iptv_runtime::model::SourceId>,
    key: &str,
    group: Option<&str>,
) {
    crate::wiring::runtime_owner::runtime().save_last_watched(source, key, group);
}

/// Another playlist is about to be shown (`data.rs`): what plays and the
/// channel history belong to the old one (channel keys are unique only
/// within a playlist, so the new one may reuse the playing key).
fn replaced(ui: nsh_core::prelude::Owner) {
    let player = crate::root::player::player(ui);
    if player.resume_pending() {
        player.cancel_resume();
    }
    crate::playback::player_windows::close_all(ui);
    crate::playback::multiview::close(ui);
    if crate::root::player::playing_untracked(ui).is_some() || resume::source(ui).is_some() {
        log::info!("iptv player: another playlist is shown; stopping");
        // Multiview closed above, whether or not anything plays.
        crate::playback::player_keys::stop_to_guide(
            ui,
            crate::playback::player_keys::Stop::Local,
            crate::playback::player_keys::Multiview::Handled,
            crate::playback::player_keys::Channel::Keep,
        );
    } else {
        player.leave_selection(ui);
    }
    player.forget_live_channels();
}

/// Data changes keep the playing channel (found again by key); stall
/// checks pause while paused (full screen's pause, or a multiview tile's).
pub fn bind(ui: nsh_core::prelude::Owner) {
    let player = crate::root::player::player(ui);
    cleanup(move || {
        crate::playback::on_demand::flush(ui, player, crate::playback::on_demand::Flush::Close)
    });
    effect(move || {
        crate::root::shared::data_version(ui);
        // Out of the effect: following the row writes signals.
        later(ui, Duration::ZERO, move || follow_playing(ui));
    });
    // Changes only when a tile's pause does, not on every multiview step.
    let tiles_paused = computed(move || {
        std::array::from_fn::<bool, SURFACES, _>(|s| crate::playback::multiview::paused(ui, s))
    });
    effect(move || {
        let paused = crate::root::player::paused(ui);
        let tiles_paused = tiles_paused.get();
        let away = stopped_in_background(lifecycle());
        let now = crate::root::shared::now_ms(ui);
        untracked(|| {
            if paused || away {
                crate::playback::on_demand::flush(
                    ui,
                    player,
                    crate::playback::on_demand::Flush::Checkpoint,
                );
            }
            for (surface, tile_paused) in tiles_paused.into_iter().enumerate() {
                let held = away || (surface == 0 && paused) || tile_paused;
                player
                    .stream(surface)
                    .health
                    .update(|h| h.set_paused(held, now));
                if !held {
                    watch_stall(ui, surface);
                }
                if !away {
                    // Out of the effect: a retry opens the stream.
                    later(ui, Duration::ZERO, move || recover::resume(ui, surface));
                }
            }
        });
    });
}

/// Whether the host stops its players in `lifecycle`: Android's does while
/// the activity is stopped (`TvActivity`, `PlayerComponent.background`) and
/// reopens them after, and so does iOS's (`mpv/ios.rs`), so waiting then
/// is no stall. Desktop players play on in a minimized window.
fn stopped_in_background(lifecycle: Lifecycle) -> bool {
    (crate::host::ANDROID || crate::host::IPAD) && lifecycle == Lifecycle::Background
}

fn follow_playing(ui: nsh_core::prelude::Owner) {
    if crate::playback::multiview::follow(ui) {
        return; // multiview follows its tiles, surface 0's too
    }
    let Some(playing) = crate::root::player::playing_untracked(ui) else {
        return;
    };
    let key = crate::root::player::player(ui).main().key.get_untracked();
    match key.and_then(|k| crate::wiring::runtime_owner::schedule().find_channel(&k)) {
        // The guide keeps its own focus by identity (`lists::restore`).
        Some(row) => {
            if row != playing {
                crate::root::player::command(
                    ui,
                    crate::root::player::PlayerCommand::SetPlaying(Some(row)),
                );
            }
        }
        // Another source (or the channel left it): its row now means
        // another channel, so nothing plays.
        None => gone(ui),
    }
}

/// The playing channel is not in the new guide: nothing plays, the guide
/// shows.
fn gone(ui: nsh_core::prelude::Owner) {
    log::info!("iptv player: the playing channel is not in the new guide; stopping");
    // Both callers leave multiview to follow its own tiles first.
    crate::playback::player_keys::stop_to_guide(
        ui,
        crate::playback::player_keys::Stop::Local,
        crate::playback::player_keys::Multiview::Handled,
        crate::playback::player_keys::Channel::Forget,
    );
}

/// The replacement guide has fewer rows than the playing
/// channel's: it is found again by key, as [`follow_playing`] finds it,
/// else nothing plays (multiview follows its tiles itself).
pub(crate) fn row_dropped(ui: nsh_core::prelude::Owner, schedule: &dyn Schedule) {
    let key = crate::root::player::player(ui).main().key.get_untracked();
    match key.and_then(|k| schedule.find_channel(&k)) {
        Some(row) => crate::root::player::command(
            ui,
            crate::root::player::PlayerCommand::SetPlaying(Some(row)),
        ),
        None if crate::playback::multiview::session(ui) => {
            crate::root::player::command(ui, crate::root::player::PlayerCommand::SetPlaying(None))
        }
        None => gone(ui),
    }
}

/// `data.rs` put an imported source's schedule on screen. After the
/// startup refresh of a stored source (`refresh`), and with no wizard open,
/// the last channel starts once (`general.resume_last_channel`), unless
/// something already plays.
pub fn source_ready(ui: nsh_core::prelude::Owner, refresh: bool) {
    if !refresh {
        return;
    }
    resume::start(ui, resume::GuideFocus::ShowChannelIfUnmatched, || {
        let last = load_last_channel(crate::root::shared::library_shown_untracked(ui))?;
        let schedule = crate::wiring::runtime_owner::schedule();
        let channel = schedule.find_channel(&last.channel)?;
        if !schedule.playback_eligibility(channel).is_allowed() {
            return None;
        }
        log::info!("iptv player: resuming the last channel");
        crate::kit::startup::mark("last channel resolved");
        Some(resume::Candidate {
            channel,
            name: schedule.channel_name(channel),
            group: last.group,
        })
    });
}

#[cfg(test)]
mod vod_recovery_tests {
    use super::*;
    use iptv_presentation::on_demand::Timeline;

    #[test]
    fn emby_retry_keeps_the_title_position_before_the_first_native_sample() {
        let mut source = PlaySource::new("http://127.0.0.1/generated.m3u8");
        source.set_header("X-Emby-Token", "generated-token");
        source.timeline_offset_ms = 60_000;
        let checkpoint_ms = 63_000;
        let mut timeline = Timeline::default();
        assert_eq!(
            vod_reopen_position(false, None, timeline, &source, checkpoint_ms),
            checkpoint_ms
        );
        assert_eq!(
            vod_reopen_position(false, Some(1000), timeline, &source, checkpoint_ms),
            61_000
        );

        assert!(timeline.observe(0, 65_000, Some(120_000), true));
        assert_eq!(
            vod_reopen_position(false, None, timeline, &source, checkpoint_ms),
            65_000
        );
        assert_eq!(
            vod_reopen_position(true, None, timeline, &source, checkpoint_ms),
            0
        );
    }
}

#[cfg(test)]
mod pending_archive_regressions {
    use super::*;
    use iptv_providers::{
        SecretUrl,
        model::{M3uSourceConfig, SourceConfig},
    };

    fn guide(reversed: bool, epoch: i64, incarnation: &str) -> EpgSchedule {
        let parsed = iptv_providers::m3u::parse_m3u(concat!(
            "#EXTM3U\n",
            "#EXTINF:-1 tvg-id=\"generated-one\" catchup=\"shift\" catchup-days=\"3\",Generated one\n",
            "https://example.test/one.ts\n",
            "#EXTINF:-1 tvg-id=\"generated-two\" catchup=\"shift\" catchup-days=\"3\",Generated two\n",
            "https://example.test/two.ts\n",
        ));
        let mut channels = parsed.channels.items;
        if reversed {
            channels.reverse();
        }
        let authority = iptv_guide::playback::SourceAuthority::new(
            7,
            incarnation.into(),
            SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new("https://example.test/generated.m3u"),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        );
        EpgSchedule::from_catalog(
            &parsed.groups,
            &channels,
            iptv_epg::GuideStore::default(),
            epoch,
        )
        .with_source_authority(Some(std::sync::Arc::new(authority)))
    }

    #[test]
    fn retired_window_cannot_publish_close_or_retry_an_archive_on_a_live_surface() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (parent, ()) = nsh_core::element::create_root(|| {
            let (main, player) = crate::root::player::build_player_store();
            crate::stores::window::FixtureStores::default()
                .with(main)
                .provide();
            let parent = Owner::current();
            let (window, local) = nsh_core::element::create_root(|| {
                let (store, local) = crate::root::player::build_secondary_player_store(parent, 1);
                crate::stores::window::FixtureStores::default()
                    .with(store)
                    .provide();
                local
            });
            let stream = player.stream(1);
            let mut session = 0;
            stream.health.update(|h| session = h.start(true, 0));
            let existing = PlaySource::new("https://example.test/existing.ts");
            stream.source.set(Some(existing.clone()));
            stream.channel.set(Some(9));
            let guide = guide(false, 1_800_000_000, "generated-original");
            let pending = PendingArchive::capture(&guide, 0, -1800, 0, None);
            assert!(pending.is_some());
            window.dispose();
            let replacement = PlaySource::new("https://example.test/late.ts");
            publish_source(window, local, 1, session, replacement, None);
            ArchivePageRequest {
                window,
                stream,
                surface: 1,
                session,
                playback: Playback::Live,
                pending,
            }
            .complete(Ok(()));
            stop_surface(window, 1);
            close(window, local, 1);
            assert_eq!(stream.source.get_untracked(), Some(existing));
            assert_eq!(stream.channel.get_untracked(), Some(9));
            assert_eq!(stream.health.with_untracked(Health::session), session);
        });
        parent.dispose();
    }

    #[test]
    fn retired_window_transport_cannot_route_to_the_main_player() {
        use crate::root::player::{
            PlayerCommand, build_player_store, build_secondary_player_store,
        };
        use crate::wiring::runtime_owner::{new_runtime, with_runtime};

        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(new_runtime(directory.path().to_owned()));
        let (main_owner, ()) = nsh_core::element::create_root(|| {
            let main_owner = Owner::current();
            let (main, player) = build_player_store();
            crate::stores::window::FixtureStores::default()
                .with(main)
                .provide();
            main.command(PlayerCommand::SetPlaying(Some(3)));
            main.command(PlayerCommand::SetPaused(true));
            let (secondary, ()) = nsh_core::element::create_root(|| {
                let (secondary_store, _) = build_secondary_player_store(main_owner, 1);
                crate::stores::window::FixtureStores::default()
                    .with(secondary_store)
                    .provide();
                player.stream(1).channel.set(Some(7));
                assert_eq!(secondary_store.playing_untracked(), Some(7));
            });

            assert_eq!(crate::root::player::surface(secondary), Some(1));
            secondary.dispose();
            assert_eq!(crate::root::player::surface(secondary), None);
            assert!(main_owner.is_live());
            let cast_intent = runtime.next_cast_intent();
            with_runtime(runtime.clone(), || {
                crate::playback::player_keys::stop_playback(secondary);
                start_secondary_admitted(secondary, 7);
                play(secondary, 7, Playback::Live, TuneGroup::Current);
                retry(secondary);
            });
            assert_eq!(main.playing_untracked(), Some(3));
            assert!(main.paused_untracked());
            assert_eq!(runtime.cast_intent(), cast_intent);
        });
        main_owner.dispose();
    }

    #[test]
    fn delayed_authorization_seek_and_retry_use_the_original_stream_before_follow_playing() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (root, ()) = nsh_core::element::create_root(|| {
            let stream = Stream::new();
            let epoch = 1_800_000_000;
            // The cold page can be remapped before the listing itself is verified.
            let guide_at = |reversed, day, source: &str| {
                guide(reversed, day, source).held_only(epoch - 600, epoch + 600)
            };
            let before = guide_at(false, epoch, "generated-original");
            let window = Some(Archive {
                start: epoch - 3600 + 45,
                end: epoch - 3540 + 45,
            });
            let replay = Playback::CatchUp {
                start: -60,
                offset: 3,
                window,
            };
            stream.key.set(before.channel_key(0));
            stream
                .archive
                .replace(PendingArchive::selected(&before, 0, replay));
            let pending = OpenTarget::capture(stream, &before, replay).unwrap();
            let live = OpenTarget::capture(stream, &before, Playback::Live).unwrap();

            let reordered = guide_at(true, epoch + 86400, "generated-original");
            let moved = |offset| {
                Some((
                    1,
                    Playback::CatchUp {
                        start: -1500,
                        offset,
                        window,
                    },
                ))
            };
            assert_eq!(pending.remap(&reordered), moved(3));
            assert_eq!(live.remap(&reordered), Some((1, Playback::Live)));
            assert_eq!(stream.seek_target(&reordered, replay, 13), moved(13));
            let retry = OpenTarget::capture(stream, &reordered, replay).unwrap();
            assert_eq!(retry.remap(&reordered), moved(3));

            let replaced = guide_at(true, epoch + 86400, "generated-replacement");
            assert_eq!(replaced.channel_key(1), before.channel_key(0));
            assert!(live.remap(&replaced).is_none());
            assert!(pending.remap(&replaced).is_none());
            assert!(retry.remap(&replaced).is_none());
            assert!(stream.seek_target(&replaced, replay, 13).is_none());
            stream.key.set(reordered.channel_key(0));
            assert!(stream.seek_target(&reordered, replay, 13).is_none());
        });
        root.dispose();
    }

    #[test]
    fn pending_catchup_remaps_identity_and_utc_before_replacement_retry() {
        let before = guide(false, 1_800_000_000, "generated-original");
        let pending = PendingArchive::capture(&before, 0, -1800, 73, None).unwrap();
        // Simulate a successful replacement wakeup for a request captured
        // against old row 0 and minute -1800.
        let after = guide(true, before.epoch_unix() + 86400, "generated-original");
        assert_eq!(before.channel_count(), after.channel_count());
        assert_ne!(before.channel_key(0), after.channel_key(0));
        let (row, playback) = pending.remap(&after).unwrap();
        assert_eq!(row, 1);
        assert_eq!(before.channel_key(0), after.channel_key(row));
        let Playback::CatchUp { start, offset, .. } = playback else {
            panic!("catch-up retry");
        };
        assert_eq!(start, -1800 - 1440);
        assert_eq!(offset, 73);
        assert_eq!(
            iptv_core::guide::unix_of(&after, start),
            iptv_core::guide::unix_of(&before, -1800)
        );
        // Matching content/numeric source IDs cannot bind to a recreated source.
        let recreated = guide(true, after.epoch_unix(), "generated-replacement");
        assert!(pending.remap(&recreated).is_none());
        let removed = iptv_core::guide::SyntheticSchedule;
        assert!(pending.remap(&removed).is_none());
    }

    #[test]
    fn pending_catchup_expires_after_a_guide_time_correction() {
        use iptv_core::organization::GroupPreferences;

        let schedule = guide(false, 1_800_000_000, "generated-original");
        let pending = PendingArchive::capture(&schedule, 0, -60, 0, None).unwrap();
        schedule.set_organization(iptv_guide::Organization {
            group_preferences: [(
                "__other__".into(),
                GroupPreferences {
                    epg_offset_minutes: 30,
                    ..GroupPreferences::default()
                },
            )]
            .into(),
            ..iptv_guide::Organization::default()
        });
        assert_eq!(guide_offset(&schedule, 0), 30);
        assert!(pending.remap(&schedule).is_none());
    }
}

#[cfg(test)]
mod admitted_start_tests {
    use std::{cell::RefCell, rc::Rc};

    use nsh_core::element::{Runtime, create_root};

    use super::*;
    use crate::root::guide::{GuideCommand, GuideHooks, GuideStore};
    use crate::root::player::PlayerCommand;
    use crate::wiring::runtime_owner;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum StartPhase {
        ViewerActed,
        SeekCancelled,
        OnDemandFlushed,
        OnDemandCleared,
        RecordingClosed,
        PendingZapCleared,
        BrowseReset,
        ChannelPublished,
        PlayerStarted,
        // On-demand starts (play_recording, play_vod).
        MultiviewClosed,
        ResolveCancelled,
        LeftLive,
        ViewingReleased,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct StartState {
        phase: StartPhase,
        seek: Option<i32>,
        playing: Option<usize>,
        paused: bool,
        playback: Playback,
        pending_zap: bool,
        browse_deadline: Option<u64>,
        touch_zapped: bool,
        resumes_after_interruption: bool,
        vod: bool,
        recorded: bool,
        resume_ms: Option<u64>,
    }

    #[derive(Clone, Default)]
    struct StartObservations(Rc<RefCell<Vec<StartState>>>);

    pub(super) fn observe(owner: Owner, phase: StartPhase) {
        if let Some(StartObservations(observations)) = owner.run(use_context) {
            use crate::root::player;
            let store = owner
                .run(crate::stores::window::WindowSet::lookup)
                .player()
                .unwrap();
            let native_player = player::try_player(owner).unwrap();
            observations.borrow_mut().push(StartState {
                phase,
                seek: player::seek_target_untracked(owner),
                playing: player::playing_untracked(owner),
                paused: player::paused_untracked(owner),
                playback: player::playback_untracked(owner),
                pending_zap: player::pending_zap_untracked(owner).is_some(),
                browse_deadline: crate::root::guide::browse_deadline_untracked(owner),
                touch_zapped: player::touch_zapped_untracked(owner),
                resumes_after_interruption: store.resumes_after_interruption(),
                vod: native_player.vod.with_untracked(Option::is_some),
                recorded: native_player.recorded.with_untracked(Option::is_some),
                resume_ms: native_player.main().resume_ms.get_untracked(),
            });
        }
    }

    /// Pins today's departure order of both on-demand starts, including
    /// the differences the audit left unexplained: the recording path has
    /// no ViewerActed and no RecordingClosed; the VOD path has no
    /// ViewingReleased.
    #[test]
    fn on_demand_starts_leave_the_current_content_in_a_fixed_order() {
        use StartPhase::*;
        assert_eq!(
            on_demand_phases(false),
            [
                SeekCancelled,
                OnDemandFlushed,
                OnDemandCleared,
                MultiviewClosed,
                ResolveCancelled,
                LeftLive,
                ChannelPublished,
                ViewingReleased,
            ],
            "play_recording"
        );
        assert_eq!(
            on_demand_phases(true),
            [
                ViewerActed,
                SeekCancelled,
                OnDemandFlushed,
                MultiviewClosed,
                ResolveCancelled,
                RecordingClosed,
                LeftLive,
                ChannelPublished,
            ],
            "play_vod"
        );
    }

    fn on_demand_phases(vod: bool) -> Vec<StartPhase> {
        use iptv_presentation::lists::{ALL, ChannelList};

        let ns = Runtime::default();
        let _entered = ns.enter();
        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(runtime_owner::new_runtime(directory.path().to_owned()));
        let observed = StartObservations::default();
        let (ui, ()) = create_root(|| {
            let (player, _native_player) = crate::root::player::build_player_store();
            let guide = GuideStore::new(
                Rc::new(ChannelList::new(ALL, vec![0, 1])),
                GuideHooks::default(),
            );
            crate::stores::window::FixtureStores::default()
                .with(guide)
                .with(player)
                .provide();
            crate::root::live_tune::LiveTuneEpoch::new(0).provide();
            provide_context(observed.clone());
            player.command(PlayerCommand::SetPlaying(Some(0)));
            player.command(PlayerCommand::SetPlayback(Playback::Live));
        });
        let source = PlaySource::new("https://example.test/on-demand.ts");
        runtime_owner::with_runtime(runtime, || {
            ui.run(|| {
                if vod {
                    play_vod(ui, generated_vod(), source, true);
                } else {
                    play_recording(ui, generated_recording(), source, 0);
                }
            });
        });
        observed.0.borrow().iter().map(|s| s.phase).collect()
    }

    #[test]
    fn cast_return_retires_the_old_session_and_resets_browsing_before_publishing() {
        for from_vod in [true, false] {
            assert_cast_return_order(from_vod);
        }
    }

    fn assert_cast_return_order(from_vod: bool) {
        use iptv_core::interruption::Interruption;
        use iptv_core::playback::SourceOwnership;
        use iptv_presentation::browse_playback::{Policy, Surface, Target};
        use iptv_presentation::interruption::Response;
        use iptv_presentation::lists::{ALL, ChannelList};

        let ns = Runtime::default();
        let _entered = ns.enter();
        let directory = tempfile::tempdir().unwrap();
        let runtime = Rc::new(runtime_owner::new_runtime(directory.path().to_owned()));
        let observed = StartObservations::default();
        let old_kind = Playback::CatchUp {
            window: None,
            start: 60,
            offset: 0,
        };
        let (ui, ()) = create_root(|| {
            let (player, native_player) = crate::root::player::build_player_store();
            let guide = GuideStore::new(
                Rc::new(ChannelList::new(ALL, vec![0, 1])),
                GuideHooks::default(),
            );
            crate::stores::window::FixtureStores::default()
                .with(guide)
                .with(player)
                .provide();
            crate::root::live_tune::LiveTuneEpoch::new(0).provide();
            provide_context(observed.clone());
            player.command(PlayerCommand::SetPlaying(Some(0)));
            player.command(PlayerCommand::SetPaused(true));
            player.command(PlayerCommand::SetSeekTarget(Some(5)));
            player.command(PlayerCommand::SetPlayback(old_kind));
            let source = PlaySource::new("https://example.test/on-demand.ts");
            if from_vod {
                native_player.vod.set(Some((generated_vod(), source)));
            } else {
                native_player
                    .recorded
                    .set(Some((generated_recording(), source)));
            }
            let stream = native_player.main();
            let mut session = 0;
            stream
                .health
                .update(|health| session = health.start(false, 0));
            stream.publication.update(|publication| {
                publication.publish(session, 1, SourceOwnership::NativeProvider);
            });
            stream.resume_ms.set(Some(41));
            stream.finished.set(true);
            assert_eq!(
                player.report_interruption(Interruption::FocusLossTransient, 1, true),
                Some(Response::Pause)
            );
            assert!(player.resumes_after_interruption());
            let target = Target {
                channel: iptv_core::live::ChannelTarget {
                    key: "test-channel".to_owned(),
                    identity: None,
                },
                source: None,
                surface: Surface::Guide,
            };
            guide.command(GuideCommand::BrowseFocus {
                target: Some(target.clone()),
                policy: Policy {
                    autoplay: true,
                    delay_ms: 50,
                    ..Policy::default()
                },
                now_ms: 0,
                playing_live_key: None,
            });
            player.command(PlayerCommand::SchedulePendingZap {
                target,
                touch: true,
            });
        });

        runtime_owner::with_runtime(runtime, || {
            ui.run(|| crate::root::live_tune::cast_return(ui, 1, None));
        });
        use StartPhase::*;
        let old_playback = |phase| StartState {
            phase,
            seek: None,
            playing: Some(0),
            paused: true,
            playback: old_kind,
            pending_zap: true,
            browse_deadline: Some(50),
            touch_zapped: true,
            resumes_after_interruption: false,
            vod: from_vod,
            recorded: !from_vod,
            resume_ms: Some(41),
        };
        let cleared_playback = |phase| StartState {
            vod: false,
            recorded: false,
            resume_ms: None,
            ..old_playback(phase)
        };
        let new_playback = |phase| StartState {
            phase,
            seek: None,
            playing: Some(1),
            paused: false,
            playback: Playback::Live,
            pending_zap: false,
            browse_deadline: None,
            touch_zapped: true,
            resumes_after_interruption: false,
            vod: false,
            recorded: false,
            resume_ms: None,
        };
        assert_eq!(
            &*observed.0.borrow(),
            &[
                StartState {
                    seek: Some(5),
                    ..old_playback(ViewerActed)
                },
                old_playback(SeekCancelled),
                StartState {
                    resume_ms: None,
                    ..old_playback(OnDemandFlushed)
                },
                cleared_playback(OnDemandCleared),
                cleared_playback(RecordingClosed),
                StartState {
                    pending_zap: false,
                    ..cleared_playback(PendingZapCleared)
                },
                StartState {
                    pending_zap: false,
                    browse_deadline: None,
                    ..cleared_playback(BrowseReset)
                },
                new_playback(ChannelPublished),
                new_playback(PlayerStarted),
            ],
            "from VOD: {from_vod}",
        );
        ui.dispose();
    }

    #[test]
    fn on_demand_takeover_invalidates_a_waiting_live_grant() {
        use crate::root::{guide, live_tune::LiveTuneEpoch, player};
        use crate::stores::fakes::playback_controllers_tests::{record_effect, with_fixture};
        use iptv_presentation::browse_playback::{Policy, Surface, Target};

        for recording in [true, false] {
            with_fixture(move |fx| {
                let ui = fx.owner;
                let epoch = ui.run(|| {
                    let epoch = LiveTuneEpoch::new(0);
                    epoch.provide();
                    epoch
                });
                let native = fx.player;
                let stream = native.main();
                let catch_up = Playback::CatchUp {
                    window: None,
                    start: 60,
                    offset: 0,
                };
                let incumbent = iptv_core::live::ChannelTarget {
                    key: "incumbent".to_owned(),
                    identity: None,
                };
                fx.player_store.command(PlayerCommand::SetPlaying(Some(0)));
                fx.player_store
                    .command(PlayerCommand::SetPlayback(catch_up));
                stream.key.set(Some(incumbent.key.clone()));
                stream.channel_target.set(Some(incumbent.clone()));
                stream.archive.replace(Some(PendingArchive {
                    key: incumbent.key.clone(),
                    at: 3_600,
                    offset: 0,
                    window: None,
                    authority: None,
                    guide_offset: 0,
                }));
                assert!(native.request_resume());
                native.set_startup_channel("Starting live channel".to_owned());
                stream.resume_ms.set(Some(12_000));
                let mut old_session = 0;
                stream.health.update(|h| old_session = h.start(true, 0));
                let pending = Target {
                    channel: iptv_core::live::ChannelTarget {
                        key: "next-channel".to_owned(),
                        identity: None,
                    },
                    source: None,
                    surface: Surface::Guide,
                };
                fx.guide.command(GuideCommand::BrowseFocus {
                    target: Some(pending.clone()),
                    policy: Policy {
                        autoplay: true,
                        delay_ms: 50,
                        ..Policy::default()
                    },
                    now_ms: 0,
                    playing_live_key: Some(incumbent.key.clone()),
                });
                fx.player_store.command(PlayerCommand::SchedulePendingZap {
                    target: pending,
                    touch: true,
                });
                let waiting = epoch.begin_test_selection();
                assert!(epoch.continues(waiting) && native.waiting_for_admission());
                assert_eq!(guide::browse_deadline_untracked(ui), Some(50));

                let start = || {
                    let mut source = PlaySource::new("https://example.test/recorded.ts");
                    if recording {
                        play_recording(ui, generated_recording(), source, 30_000);
                    } else {
                        let mut movie = generated_vod();
                        movie.progress.position_ms = 40_000;
                        source.timeline_offset_ms = 10_000;
                        play_vod(ui, movie, source, false);
                    }
                };

                fx.cast.set_busy_for_test(true);
                start();
                assert!(epoch.continues(waiting) && native.waiting_for_admission());
                assert!(native.resume_pending());
                assert_eq!(
                    native.startup_channel.get_untracked().as_deref(),
                    Some("Starting live channel")
                );
                assert_eq!(player::playing_untracked(ui), Some(0));
                assert_eq!(player::playback_untracked(ui), catch_up);
                assert!(player::pending_zap_untracked(ui).is_some());
                assert!(player::touch_zapped_untracked(ui));
                assert_eq!(guide::browse_deadline_untracked(ui), Some(50));
                assert_eq!(
                    stream.key.get_untracked().as_deref(),
                    Some(incumbent.key.as_str())
                );
                assert_eq!(stream.channel_target.get_untracked(), Some(incumbent));
                assert!(stream.archive.with(|archive| archive.is_some()));
                assert!(stream.is_current(old_session));
                assert_eq!(stream.resume_ms.get_untracked(), Some(12_000));
                assert!(native.vod.get_untracked().is_none());
                assert!(native.recorded.get_untracked().is_none());

                let at_title = record_effect(ui, move || {
                    let vod = native.vod.with(Option::is_some);
                    let recorded = native.recorded.with(Option::is_some);
                    (vod || recorded).then(|| {
                        untracked(|| {
                            (
                                vod,
                                recorded,
                                stream.archive.with(|archive| archive.is_some()),
                                stream.key.get_untracked(),
                                stream.channel_target.get_untracked(),
                                player::playback_untracked(ui),
                                native.resume.get_untracked() == Resume::Finished,
                            )
                        })
                    })
                });
                fx.cast.set_busy_for_test(false);
                start();
                // Check the interlock before source admission. The synthetic
                // VOD title has no provider publication authority.
                assert_eq!(
                    at_title.borrow().iter().flatten().next(),
                    Some(&(
                        !recording,
                        recording,
                        false,
                        None,
                        None,
                        Playback::Live,
                        true
                    ))
                );
                assert!(!epoch.continues(waiting) && !native.waiting_for_admission());
                assert_eq!(player::playing_untracked(ui), None);
                assert_eq!(player::playback_untracked(ui), Playback::Live);
                assert!(player::pending_zap_untracked(ui).is_none());
                assert!(!player::touch_zapped_untracked(ui));
                assert_eq!(guide::browse_deadline_untracked(ui), None);
                assert!(stream.key.get_untracked().is_none());
                assert!(stream.channel_target.get_untracked().is_none());
                assert!(stream.archive.with(|archive| archive.is_none()));
                assert!(native.resume.get_untracked() == Resume::Finished);
                assert!(native.startup_channel.get_untracked().is_none());
                assert_eq!(stream.resume_ms.get_untracked(), Some(30_000));

                let token = stream.token.get_untracked();
                publish_source(
                    ui,
                    native,
                    0,
                    old_session,
                    PlaySource::new("https://example.test/late-live.ts"),
                    None,
                );
                assert_eq!(stream.token.get_untracked(), token);
                assert_eq!(stream.resume_ms.get_untracked(), Some(30_000));
                fx.dispose();
            });
        }
    }

    fn generated_vod() -> iptv_core::vod::Playing {
        use iptv_core::vod::{Card, Details, Key, Kind, Playing, Progress};

        let key = Key {
            source: 1,
            kind: Kind::Movie,
            id: "generated-movie".into(),
        };
        Playing {
            key: key.clone(),
            parent: None,
            title: "Generated movie".into(),
            progress: Progress::default(),
            details: Details {
                backdrop: None,
                trailer: None,
                incarnation: "generated-source".into(),
                item: Card {
                    key,
                    name: "Generated movie".into(),
                    source_name: "Generated playlist".into(),
                    categories: Vec::new(),
                    poster: None,
                    plot: None,
                    year: None,
                    rating_x10: None,
                    duration_secs: None,
                    progress: Progress::default(),
                },
                episodes: Vec::new(),
                resume_episode: None,
            },
            last_saved_ms: None,
            ended: false,
        }
    }

    fn generated_recording() -> iptv_core::recording::Job {
        use iptv_core::recording::{Job, JobId, Request, Status};

        Job {
            id: JobId(1),
            source_current: true,
            series_start: None,
            request: Request {
                source: 1,
                channel: "generated-channel".into(),
                channel_name: "Generated channel".into(),
                title: "Generated recording".into(),
                start: 100,
                end: 200,
            },
            status: Status::Completed,
            bytes: 1,
            message: String::new(),
        }
    }
}

#[cfg(test)]
mod native_pacing_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use iptv_core::playback::SourceOwnership;
    use iptv_player_mpv::{Hdr, Pacing, PlayerEvent};
    use nsh_core::element::{Runtime, create_root};
    use nsh_core::prelude::*;

    use crate::root::player::build_player_store;
    use crate::stores::window::FixtureStores;

    #[test]
    fn native_pacing_publishes_format_first_and_keeps_the_measured_rate() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let observations = Rc::new(RefCell::new(Vec::new()));
        let (owner, (player, send)) = create_root(|| {
            let (store, player) = build_player_store();
            FixtureStores::default().with(store).provide();
            let native_event = store.hooks().on_native_event.clone();
            let send = move |event: PlayerEvent| {
                let (name, data) = event.wire();
                native_event(
                    0,
                    &NativeEvent {
                        name: name.into(),
                        data,
                    },
                );
            };

            let stream = player.main();
            let publish = |token| {
                let mut session = 0;
                stream
                    .health
                    .update(|health| session = health.start(true, 0));
                stream.token.set(token);
                stream.publication.update(|publication| {
                    publication.publish(session, token, SourceOwnership::NativeProvider);
                });
            };
            publish(7);
            send(pacing(7, 24.0));
            crate::playback::media::reset(stream, 0);
            publish(8);
            send(PlayerEvent::Format {
                fps: Some(30.0),
                channels: Some(2),
            });

            let observations = observations.clone();
            effect(move || {
                let format = stream.format.get();
                let report = stream
                    .pacing
                    .with(|report| report.as_ref().map(|report| (report.token, report.fps)));
                observations
                    .borrow_mut()
                    .push((format.fps, format.channels, report));
            });
            (player, send)
        });

        assert_eq!(*observations.borrow(), [(30.0, 2, None)]);
        observations.borrow_mut().clear();

        // Native listeners run without an outer batch. Owner::run would group the writes.
        send(pacing(7, 25.0));
        assert!(
            observations.borrow().is_empty(),
            "a late report must not write visible state"
        );
        let log = crate::playback::pacing::so_far(&player);
        assert!(log.iter().any(|line| line.contains("token 7, 2 windows")));

        send(pacing(8, 50.0));
        assert_eq!(
            *observations.borrow(),
            [(50.0, 2, None), (50.0, 2, Some((8, Some(50.0))))],
            "format and pacing publish in separate updates, format first",
        );
        observations.borrow_mut().clear();

        send(PlayerEvent::Format {
            fps: Some(60.0),
            channels: Some(6),
        });
        assert_eq!(*observations.borrow(), [(50.0, 6, Some((8, Some(50.0))))]);

        owner.dispose();
    }

    fn pacing(token: u64, fps: f64) -> PlayerEvent {
        PlayerEvent::Pacing(Pacing {
            token,
            fps: Some(fps),
            measured: Some(fps),
            hdr: Hdr::Sdr,
            speed: 1.0,
            clean: true,
            decoded: fps,
            rendered: fps,
            presented: None,
            uneven_share: None,
            gate_skips: 0,
            forced: 0,
        })
    }

    #[test]
    fn enforce_guide_blocks_stops_channel_and_group_blocks_but_keeps_hidden_unblocked() {
        use iptv_core::guide::{GroupName, Listing, Program, Schedule, SyntheticSchedule};
        use iptv_core::organization::Block;
        use iptv_core::playback::PlaySource;

        struct BlockTestSchedule;
        impl Schedule for BlockTestSchedule {
            fn channel_count(&self) -> usize {
                SyntheticSchedule.channel_count()
            }
            fn group_count(&self) -> usize {
                SyntheticSchedule.group_count()
            }
            fn group_start(&self, group: usize) -> usize {
                SyntheticSchedule.group_start(group)
            }
            fn program_at(&self, channel: usize, minute: i32) -> Program {
                SyntheticSchedule.program_at(channel, minute)
            }
            fn programs_between(&self, channel: usize, from: i32, minutes: i32) -> Vec<Program> {
                SyntheticSchedule.programs_between(channel, from, minutes)
            }
            fn catchup_days(&self, channel: usize) -> u8 {
                SyntheticSchedule.catchup_days(channel)
            }
            fn channel_name(&self, channel: usize) -> String {
                SyntheticSchedule.channel_name(channel)
            }
            fn group_label(&self, group: usize) -> GroupName {
                SyntheticSchedule.group_label(group)
            }
            fn listing(&self, channel: usize, program: Program) -> Option<Listing> {
                SyntheticSchedule.listing(channel, program)
            }
            fn channel_key(&self, channel: usize) -> Option<String> {
                SyntheticSchedule.channel_key(channel)
            }
            fn channel_hidden(&self, channel: usize) -> bool {
                channel == 2
            }
            fn channel_block(&self, channel: usize) -> Block {
                match channel {
                    0 => Block::Channel,
                    1 => Block::Group,
                    _ => Block::None,
                }
            }
        }

        let directory = tempfile::tempdir().unwrap();
        let rt_owner = Rc::new(crate::wiring::runtime_owner::new_runtime(
            directory.path().to_owned(),
        ));
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, player) = create_root(|| {
            let (store, player) = build_player_store();
            FixtureStores::default().with(store).provide();
            for surface in 0..3 {
                let key = BlockTestSchedule.channel_key(surface).unwrap();
                player.stream(surface).key.set(Some(key));
                player
                    .stream(surface)
                    .source
                    .set(Some(PlaySource::new(format!(
                        "https://example.test/ch-{surface}.ts"
                    ))));
            }
            player
        });

        crate::wiring::runtime_owner::with_runtime(rt_owner, || {
            super::enforce_guide_blocks(owner, &BlockTestSchedule);
        });

        assert!(
            player.stream(0).source.with_untracked(Option::is_none),
            "channel-blocked surface 0 must be stopped"
        );
        assert!(
            player.stream(1).source.with_untracked(Option::is_none),
            "group-blocked surface 1 must be stopped"
        );
        assert!(
            player.stream(2).source.with_untracked(Option::is_some),
            "hidden-but-unblocked surface 2 must remain playing"
        );
        owner.dispose();
    }
}
