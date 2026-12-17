//! Core per-window player state store and read-only playback facts.
//!
//! Owns the window's active player surface index, playing channel, live/archive
//! playback mode, and pause/status/seek/pending-zap/touch-zap/interruption
//! signals. Secondary desktop player windows bind to an auxiliary surface's
//! channel signal while keeping per-window pause/seek/zap state independent.

use std::rc::Rc;

use iptv_core::interruption::Interruption;
use iptv_core::playback::PlaySource;
use iptv_player_mpv::{PipProps, SeekProps, SourceProps};
use iptv_presentation::browse_playback::Target as ZapTarget;
use iptv_presentation::interruption::{Interruptions, Response as InterruptionResponse};
use iptv_presentation::playback::Reopen;
use iptv_presentation::playback_health::Phase;
use nsh_core::prelude::*;

#[cfg(feature = "test-support")]
use crate::cast_handoff_trace::{CastHandoffWrite, record_handoff_write};
use crate::kit::tune_ticket::TuneIntent;
use crate::{Playback, SurfacePlay};

/// Runtime data used when saving a window's picture choice.
pub(crate) trait PicturePickerPort {
    fn channel_identity_json(&self, key: &str) -> Option<String>;
}

/// Read-only projection of one window's playback state.
#[derive(Clone, Copy)]
pub(crate) struct PlaybackFacts {
    surface: usize,
    playing: Signal<Option<usize>>,
    playback: Signal<Playback>,
    paused: Signal<bool>,
    stream_key: Signal<Option<String>>,
    main_key: Signal<Option<String>>,
    main_target: Signal<Option<iptv_core::live::ChannelTarget>>,
    vod: Signal<Option<(iptv_core::vod::Playing, PlaySource)>>,
    recorded: Signal<Option<(iptv_core::recording::Job, PlaySource)>>,
}

impl PlaybackFacts {
    pub(crate) fn playing_channel(self) -> Option<usize> {
        self.playing.get()
    }

    pub(crate) fn is_paused(self) -> bool {
        self.paused.get()
    }

    pub(crate) fn stream_key(self) -> Option<String> {
        if self.surface == 0 && self.is_on_demand() {
            return None;
        }
        self.stream_key.get()
    }

    pub(crate) fn main_stream_key(self) -> Option<String> {
        self.main_key.get()
    }

    pub(crate) fn main_channel_target(self) -> Option<iptv_core::live::ChannelTarget> {
        self.main_target.get()
    }

    #[cfg(test)]
    fn main_stream_key_untracked(self) -> Option<String> {
        self.main_key.get_untracked()
    }

    pub(crate) fn can_cast_live(
        self,
        multiview_open: impl FnOnce() -> bool,
        pip_in_window: impl FnOnce() -> bool,
    ) -> bool {
        self.surface == 0
            && !multiview_open()
            && !pip_in_window()
            && self.playing.get().is_some()
            && self.playback.get() == Playback::Live
    }

    /// Tracks only the on-demand signals, so effects that ask this do not
    /// rerun on channel or catch-up changes.
    pub(crate) fn is_on_demand(self) -> bool {
        self.recorded.with(Option::is_some) || self.vod.with(Option::is_some)
    }

    /// What this surface plays: the one value every read of "what plays"
    /// derives from. Tracks all four inputs (the channel row, the playback
    /// mode, a movie, a recording); ask a narrower read (`is_on_demand`,
    /// `is_replay`) where a subscription must stay narrow.
    pub(crate) fn surface(self) -> SurfacePlay {
        SurfacePlay::new(
            self.playing.get(),
            self.playback.get(),
            self.vod.with(Option::is_some),
            self.recorded.with(Option::is_some),
        )
    }

    /// [`PlaybackFacts::surface`] for readers that only ever followed the
    /// channel row and the mode: it tracks those two and reads the movie and
    /// recording flags without subscribing, so moving such a reader onto the
    /// value adds no rerun.
    pub(crate) fn surface_channel_mode(self) -> SurfacePlay {
        SurfacePlay::new(
            self.playing.get(),
            self.playback.get(),
            self.vod.with_untracked(Option::is_some),
            self.recorded.with_untracked(Option::is_some),
        )
    }

    /// Replay controls apply: catch-up, a recording or VOD. Reads only the
    /// signals the old rule read (playback, then vod and recorded), so
    /// effects asking this do not rerun when the playing channel changes.
    pub(crate) fn is_replay(self) -> bool {
        matches!(self.playback.get(), Playback::CatchUp { .. }) || self.is_on_demand()
    }

    pub(crate) fn has_active_playback(self) -> bool {
        self.playing.get().is_some() || self.is_on_demand()
    }
}

/// What the player tells its window. The player never names who listens: it
/// reports, and the listener decides what follows. Reports are
/// delivered synchronously, in the order the player makes them.
pub(crate) enum PlayerReport {
    /// The accepted health phase of the main surface's session `session`:
    /// the tune decides whether it ends or completes the viewer's choice.
    SessionPhase {
        surface: usize,
        session: u64,
        phase: Phase,
    },
    /// An explicit reopening (Try again, a reauthorized transport) moved
    /// `surface` from session `previous` to a new session `next`; the choice
    /// it plays continues.
    SessionContinued {
        surface: usize,
        previous: u64,
        next: u64,
        kind: Reopen,
    },
    /// `surface` left live play (a stop, an on-demand start, the surface
    /// closing): the staged choice retires with the tune and nothing
    /// restores over the new content.
    LeftLive { surface: usize },
    /// The main transport (session `session`) was displaced while a choice
    /// waits; its restore waits for that choice's stage.
    MainDisplaced { session: u64 },
}

/// Cross-owner hooks for [`PlayerStore`] video surfaces.
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct PlayerHooks {
    pub(crate) surface_rect: Rc<dyn Fn(usize) -> (f32, f32, f32, f32)>,
    pub(crate) source_prop: Rc<dyn Fn(usize) -> Option<SourceProps>>,
    pub(crate) surface_paused: Rc<dyn Fn(usize) -> bool>,
    pub(crate) surface_seek: Rc<dyn Fn(usize) -> Option<SeekProps>>,
    pub(crate) picture_size: Rc<dyn Fn(usize) -> String>,
    pub(crate) video_track: Rc<dyn Fn(usize) -> String>,
    pub(crate) audio_track: Rc<dyn Fn(usize) -> String>,
    pub(crate) text_track: Rc<dyn Fn(usize) -> String>,
    pub(crate) surface_volume: Rc<dyn Fn(usize) -> u8>,
    pub(crate) surface_muted: Rc<dyn Fn(usize) -> bool>,
    pub(crate) surface_audio_delay: Rc<dyn Fn(usize) -> i32>,
    pub(crate) surface_pip: Rc<dyn Fn(usize) -> Option<PipProps>>,
    pub(crate) on_native_event: Rc<dyn Fn(usize, &NativeEvent)>,
    /// Whoever listens in the window that owns this player.
    pub(crate) listener: PlayerListener,
}

/// What the window that owns a player passes in: where its reports go, where
/// a playback path's request to start goes, and the two questions the player
/// asks the window about the main surface's pending choice. The player never
/// names who answers; the window wires it (`PlayerListener::default` for a
/// window without one).
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct PlayerListener {
    /// The player's reports, delivered synchronously in the order made.
    pub(crate) report: Rc<dyn Fn(PlayerReport)>,
    /// A playback path's request to start something.
    pub(crate) start: Rc<dyn Fn(TuneIntent)>,
    /// Whether the main surface waits on staged work or a parked resume for
    /// the given session on screen: a retry of that surface must not open
    /// over it.
    pub(crate) staged_on_main: Rc<dyn Fn(Option<u64>) -> bool>,
    /// Whether the main surface waits on a choice: a displaced transport's
    /// restore then waits for it.
    pub(crate) waiting_on_main: Rc<dyn Fn() -> bool>,
    /// The opener of `surface`'s `session` (the one who prepared its source)
    /// claims its reopen: `true` when it took it and reopens through its own
    /// checks, `false` for the generic path.
    pub(crate) reopen: Rc<dyn Fn(usize, u64, Reopen) -> bool>,
    /// Whether an opener holds `surface`'s `session`: a generic reconnect has
    /// no authority to replace what it opened.
    pub(crate) opener_holds: Rc<dyn Fn(usize, u64) -> bool>,
}

impl Default for PlayerListener {
    /// A window nobody listens in: reports and requests are dropped, and no
    /// choice is pending.
    fn default() -> Self {
        Self {
            report: Rc::new(|_| {}),
            start: Rc::new(|_| {}),
            staged_on_main: Rc::new(|_| false),
            waiting_on_main: Rc::new(|| false),
            reopen: Rc::new(|_, _, _| false),
            opener_holds: Rc::new(|_, _| false),
        }
    }
}

/// Typed state transitions for [`PlayerStore`].
pub(crate) enum PlayerCommand {
    SetPlaying(Option<usize>),
    SetPlayback(Playback),
    SetPaused(bool),
    TogglePaused,
    SetStatus(String),
    SchedulePendingZap { target: ZapTarget, touch: bool },
    CancelPendingZap,
    SetSeekTarget(Option<i32>),
    ViewerActed,
    ObservedInterruption { paused: bool, stream_id: u64 },
    ClearPendingZap,
    StartSecondaryAdmitted,
    SetCastRemoteKey(String),
}

/// Per-window player state.
#[derive(Clone, Copy)]
pub(crate) struct PlayerStore {
    player_surface: usize,
    playing: Signal<Option<usize>>,
    playback: Signal<Playback>,
    paused: Signal<bool>,
    player_status: Signal<String>,
    pending_zap: Signal<Option<ZapTarget>>,
    touch_zapped: Signal<bool>,
    seek_target: Signal<Option<i32>>,
    interruptions: Signal<Interruptions>,
    stream_key: Signal<Option<String>>,
    main_key: Signal<Option<String>>,
    main_target: Signal<Option<iptv_core::live::ChannelTarget>>,
    vod: Signal<Option<(iptv_core::vod::Playing, PlaySource)>>,
    recorded: Signal<Option<(iptv_core::recording::Job, PlaySource)>>,
    hooks: Stored<PlayerHooks>,
}

impl PlayerStore {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        surface: usize,
        playing: Signal<Option<usize>>,
        stream_key: Signal<Option<String>>,
        main_key: Signal<Option<String>>,
        main_target: Signal<Option<iptv_core::live::ChannelTarget>>,
        vod: Signal<Option<(iptv_core::vod::Playing, PlaySource)>>,
        recorded: Signal<Option<(iptv_core::recording::Job, PlaySource)>>,
        hooks: PlayerHooks,
    ) -> Self {
        Self {
            player_surface: surface,
            playing,
            playback: signal(Playback::Live),
            paused: signal(false),
            player_status: signal("idle".to_owned()),
            pending_zap: signal(None),
            touch_zapped: signal(false),
            seek_target: signal(None),
            interruptions: signal(Interruptions::default()),
            stream_key,
            main_key,
            main_target,
            vod,
            recorded,
            hooks: stored(hooks),
        }
    }

    pub(crate) fn hooks(&self) -> PlayerHooks {
        self.hooks.with(|h| h.clone())
    }

    pub(crate) fn surface(&self) -> usize {
        self.player_surface
    }

    pub(crate) fn facts(&self) -> PlaybackFacts {
        PlaybackFacts {
            surface: self.player_surface,
            playing: self.playing,
            playback: self.playback,
            paused: self.paused,
            stream_key: self.stream_key,
            main_key: self.main_key,
            main_target: self.main_target,
            vod: self.vod,
            recorded: self.recorded,
        }
    }

    pub(crate) fn playing(&self) -> Option<usize> {
        self.playing.get()
    }

    pub(crate) fn playing_untracked(&self) -> Option<usize> {
        self.playing.get_untracked()
    }

    pub(crate) fn playback(&self) -> Playback {
        self.playback.get()
    }

    pub(crate) fn playback_untracked(&self) -> Playback {
        self.playback.get_untracked()
    }

    pub(crate) fn paused(&self) -> bool {
        self.paused.get()
    }

    pub(crate) fn paused_untracked(&self) -> bool {
        self.paused.get_untracked()
    }

    pub(crate) fn pending_zap(&self) -> Option<ZapTarget> {
        self.pending_zap.get()
    }

    pub(crate) fn pending_zap_untracked(&self) -> Option<ZapTarget> {
        self.pending_zap.get_untracked()
    }

    pub(crate) fn touch_zapped_untracked(&self) -> bool {
        self.touch_zapped.get_untracked()
    }

    pub(crate) fn seek_target(&self) -> Option<i32> {
        self.seek_target.get()
    }

    pub(crate) fn seek_target_untracked(&self) -> Option<i32> {
        self.seek_target.get_untracked()
    }

    pub(crate) fn report_interruption(
        &self,
        interruption: Interruption,
        stream_id: u64,
        playing: bool,
    ) -> Option<InterruptionResponse> {
        let mut response = None;
        self.interruptions
            .update(|p| response = p.report(interruption, stream_id, playing));
        response
    }

    pub(crate) fn command(&self, cmd: PlayerCommand) {
        match cmd {
            PlayerCommand::SetPlaying(channel) => {
                self.playing.set(channel);
                #[cfg(feature = "test-support")]
                record_handoff_write(match channel {
                    Some(_) => CastHandoffWrite::RemoteChannel(channel),
                    None => CastHandoffWrite::ClearPlaying,
                });
            }
            PlayerCommand::SetPlayback(playback) => self.playback.set(playback),
            PlayerCommand::SetPaused(paused) => {
                self.paused.set(paused);
                #[cfg(feature = "test-support")]
                record_handoff_write(CastHandoffWrite::PlaybackPaused(paused));
            }
            PlayerCommand::TogglePaused => self.paused.update(|p| *p = !*p),
            PlayerCommand::SetStatus(status) => self.player_status.set(status),
            PlayerCommand::SchedulePendingZap { target, touch } => {
                self.touch_zapped.set(touch);
                self.pending_zap.set(Some(target));
            }
            PlayerCommand::CancelPendingZap => {
                self.pending_zap.set(None);
                self.touch_zapped.set(false);
            }
            PlayerCommand::SetSeekTarget(target) => self.seek_target.set(target),
            PlayerCommand::ViewerActed => {
                self.interruptions.update(Interruptions::viewer_acted);
            }
            PlayerCommand::ObservedInterruption { paused, stream_id } => {
                self.interruptions.update(|p| p.observed(paused, stream_id));
            }
            PlayerCommand::ClearPendingZap => self.pending_zap.set(None),
            PlayerCommand::StartSecondaryAdmitted => {
                self.interruptions.update(Interruptions::viewer_acted);
                self.playback.set(Playback::Live);
                self.paused.set(false);
            }
            PlayerCommand::SetCastRemoteKey(key) => {
                self.main_key.set(Some(key));
                #[cfg(feature = "test-support")]
                record_handoff_write(CastHandoffWrite::RemoteKey);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    impl super::PlayerStore {
        pub(crate) fn resumes_after_interruption(self) -> bool {
            self.interruptions.with_untracked(|state| state.resumes())
        }
    }

    use super::*;
    use crate::PlayingKind;

    #[test]
    fn secondary_window_aliases_surface_channel_and_isolates_pause_and_seek() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let owner = Owner::current();
            let (main, player) = crate::root::player::build_player_store();
            let (aux_owner, (aux, _)) = nsh_core::element::create_root(|| {
                crate::root::player::build_secondary_player_store(owner, 1)
            });

            assert_eq!(main.surface(), 0);
            assert_eq!(aux.surface(), 1);

            player.stream(1).channel.set(Some(7));
            assert_eq!(aux.playing_untracked(), Some(7));
            assert_eq!(main.playing_untracked(), None);

            aux.command(PlayerCommand::SetPaused(true));
            aux.command(PlayerCommand::SetSeekTarget(Some(12)));
            assert!(aux.paused_untracked());
            assert!(!main.paused_untracked());
            assert_eq!(aux.seek_target_untracked(), Some(12));
            assert_eq!(main.seek_target_untracked(), None);

            main.command(PlayerCommand::SetPaused(true));
            // The final store writes of start_main_admitted are main-window local.
            main.command(PlayerCommand::SetPlayback(Playback::Live));
            main.command(PlayerCommand::SetPlaying(Some(3)));
            main.command(PlayerCommand::SetPaused(false));
            assert_eq!(main.playing_untracked(), Some(3));
            assert!(!main.paused_untracked());
            assert_eq!(aux.playing_untracked(), Some(7));
            assert!(aux.paused_untracked());

            player.main().key.set(Some("ch-3".to_owned()));
            player.stream(1).key.set(Some("ch-7".to_owned()));

            let main_facts = main.facts();
            let aux_facts = aux.facts();
            assert_eq!(main_facts.playing_channel(), Some(3));
            assert_eq!(aux_facts.playing_channel(), Some(7));
            assert!(!main_facts.is_paused());
            assert!(aux_facts.is_paused());
            assert_eq!(main_facts.main_stream_key().as_deref(), Some("ch-3"));
            assert_eq!(
                main_facts.main_stream_key_untracked().as_deref(),
                Some("ch-3")
            );
            assert_eq!(aux_facts.main_stream_key().as_deref(), Some("ch-7"));
            assert!(main_facts.has_active_playback());
            assert!(aux_facts.has_active_playback());
            assert!(main_facts.can_cast_live(|| false, || false));
            assert!(!main_facts.can_cast_live(|| false, || true));
            assert!(!main_facts.can_cast_live(|| true, || false));
            assert!(!aux_facts.can_cast_live(|| false, || false));
            aux_owner.dispose();
        });
        owner.dispose();
    }

    fn classification_store(
        vod: Signal<Option<(iptv_core::vod::Playing, PlaySource)>>,
        recorded: Signal<Option<(iptv_core::recording::Job, PlaySource)>>,
    ) -> PlayerStore {
        PlayerStore::new(
            0,
            signal(None),
            signal(None),
            signal(None),
            signal(None),
            vod,
            recorded,
            PlayerHooks {
                surface_rect: Rc::new(|_| (0.0, 0.0, 0.0, 0.0)),
                source_prop: Rc::new(|_| None),
                surface_paused: Rc::new(|_| false),
                surface_seek: Rc::new(|_| None),
                picture_size: Rc::new(|_| String::new()),
                video_track: Rc::new(|_| String::new()),
                audio_track: Rc::new(|_| String::new()),
                text_track: Rc::new(|_| String::new()),
                surface_volume: Rc::new(|_| 100),
                surface_muted: Rc::new(|_| false),
                surface_audio_delay: Rc::new(|_| 0),
                surface_pip: Rc::new(|_| None),
                on_native_event: Rc::new(|_, _| {}),
                listener: PlayerListener::default(),
            },
        )
    }

    /// The answers consumers derive for each kind of playback: nothing,
    /// live, catch-up, VOD and a recording. Starting VOD or a recording
    /// clears the channel and resets playback to Live (`leave_live_for_on_demand`).
    #[test]
    fn classifies_each_kind_of_playback() {
        use crate::stores::fakes::playback_controllers_tests::{sample_job, sample_vod};
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let vod = signal(None);
            let recorded = signal(None);
            let store = classification_store(vod, recorded);
            let facts = store.facts();
            // (has playback, on demand, replay, castable as plain live)
            let answers = || {
                let kind = untracked(|| facts.surface().content());
                assert_eq!(kind.is_on_demand(), facts.is_on_demand());
                (
                    facts.has_active_playback(),
                    kind.is_on_demand(),
                    kind.is_replay(),
                    // A consumer of "plain live", not a formula of the test's own.
                    facts.can_cast_live(|| false, || false),
                )
            };

            assert_eq!(answers(), (false, false, false, false), "nothing");

            store.command(PlayerCommand::SetPlaying(Some(4)));
            assert_eq!(answers(), (true, false, false, true), "live");
            assert_eq!(
                untracked(|| facts.surface().content()),
                PlayingKind::Live { channel: 4 }
            );

            store.command(PlayerCommand::SetPlayback(Playback::CatchUp {
                start: 600,
                offset: 0,
                window: None,
            }));
            assert_eq!(answers(), (true, false, true, false), "catch-up");

            store.command(PlayerCommand::SetPlaying(None));
            store.command(PlayerCommand::SetPlayback(Playback::Live));
            vod.set(Some(sample_vod("Generated movie")));
            assert_eq!(answers(), (true, true, true, false), "VOD");

            vod.set(None);
            recorded.set(Some(sample_job("Generated recording")));
            assert_eq!(answers(), (true, true, true, false), "recording");
            assert_eq!(
                untracked(|| facts.surface().content()),
                PlayingKind::Recording
            );
        });
        owner.dispose();
    }

    /// Back reads the recording itself where the label once read the kind:
    /// whatever else is set, the two say the same.
    #[test]
    fn the_kind_is_recording_exactly_while_a_recording_is_set() {
        let catch_up = Playback::CatchUp {
            start: 600,
            offset: 0,
            window: None,
        };
        for playing in [None, Some(2)] {
            for playback in [Playback::Live, catch_up] {
                for vod in [false, true] {
                    for recorded in [false, true] {
                        let kind = SurfacePlay::new(playing, playback, vod, recorded).content();
                        assert_eq!(kind == PlayingKind::Recording, recorded, "{kind:?}");
                    }
                }
            }
        }
    }

    /// Inconsistent inputs settle in one order: recording, VOD, catch-up,
    /// then the playing channel.
    #[test]
    fn classify_orders_overlapping_inputs() {
        let catch_up = Playback::CatchUp {
            start: 600,
            offset: 0,
            window: None,
        };
        let classify = |playing, playback, vod, recorded| {
            SurfacePlay::new(playing, playback, vod, recorded).content()
        };
        assert_eq!(
            classify(None, Playback::Live, false, false),
            PlayingKind::Nothing
        );
        assert_eq!(
            classify(Some(2), Playback::Live, false, false),
            PlayingKind::Live { channel: 2 }
        );
        assert_eq!(classify(None, catch_up, false, false), PlayingKind::CatchUp);
        assert_eq!(
            classify(Some(2), catch_up, false, false),
            PlayingKind::CatchUp
        );
        assert_eq!(classify(Some(2), catch_up, true, false), PlayingKind::Vod);
        assert_eq!(
            classify(Some(2), catch_up, true, true),
            PlayingKind::Recording
        );
        for kind in [
            PlayingKind::CatchUp,
            PlayingKind::Vod,
            PlayingKind::Recording,
        ] {
            assert!(
                kind.is_replay() && kind.live_channel().is_none(),
                "{kind:?}"
            );
        }
        assert!(!PlayingKind::Nothing.is_replay());
        assert!(PlayingKind::Vod.is_on_demand() && PlayingKind::Recording.is_on_demand());
        assert!(!PlayingKind::CatchUp.is_on_demand());
    }
}
