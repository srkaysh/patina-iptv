//! Root coordinator for [`PlayerStore`] and per-window [`Player`] handles.

use std::rc::Rc;

use iptv_core::interruption::Interruption;
use iptv_player_mpv::{PlayerEvent, PlayerEventError, PlayerEventKind, SourceProps};
use iptv_presentation::browse_playback::Target as ZapTarget;
use iptv_presentation::interruption::Response as InterruptionResponse;
use iptv_presentation::playback::Reopen;
use nsh_core::prelude::*;

use crate::kit::tune_ticket::TuneIntent;
use crate::playback::player::Player;
pub(crate) use crate::stores::player::{
    PlaybackFacts, PlayerCommand, PlayerHooks, PlayerListener, PlayerReport, PlayerStore,
};
use crate::stores::window::WindowSet;
use crate::{Playback, SurfacePlay, ViewMode};

/// Surface `surface`'s `paused` prop. The main one's also says paused for a
/// finished item in the system's picture-in-picture window.
pub(crate) fn surface_paused(owner: Owner, surface: usize) -> bool {
    (surface == 0 && (paused(owner) || crate::playback::pip::finished_in_system_window(owner)))
        || crate::playback::multiview::paused(owner, surface)
}

fn build_hooks(owner: Owner, listener: PlayerListener) -> PlayerHooks {
    let coord = VideoCoord(owner);
    PlayerHooks {
        surface_rect: Rc::new(move |surface| layout_rect(owner, surface)),
        source_prop: Rc::new(move |surface| coord.source_prop(surface)),
        surface_paused: Rc::new(move |surface| surface_paused(owner, surface)),
        surface_seek: Rc::new(move |surface| {
            try_player(owner).and_then(|p| p.stream(surface).seek.get())
        }),
        picture_size: Rc::new(move |surface| {
            let identity = crate::wiring::navigation::picture_identity(owner, surface);
            crate::root::shared::picture_for_channel(owner, identity.as_deref())
                .key()
                .to_owned()
        }),
        video_track: Rc::new(move |surface| {
            try_player(owner)
                .map(|p| p.stream(surface).choice.with(|c| c.video.clone()))
                .unwrap_or_default()
        }),
        audio_track: Rc::new(move |surface| {
            try_player(owner)
                .map(|p| p.stream(surface).choice.with(|c| c.audio.clone()))
                .unwrap_or_default()
        }),
        text_track: Rc::new(move |surface| {
            try_player(owner)
                .map(|p| p.stream(surface).choice.with(|c| c.text.clone()))
                .unwrap_or_default()
        }),
        surface_volume: Rc::new(move |surface| {
            crate::root::player_windows::on_surface(owner, surface)
                .map(|s| s.volume.level)
                .unwrap_or_else(|| crate::root::media::volume_level(owner))
        }),
        // A player is muted when the sound owner has its sound off; a
        // window's own Mute is that sound (`player_windows`'s `SetVolume`),
        // and the main player's Mute is on top of its own sound only: it
        // never silences a tile or a window.
        surface_muted: Rc::new(move |surface| {
            (matches!(
                crate::root::player_windows::player_on(owner, surface),
                Some(iptv_presentation::heard::Player::Main)
            ) && crate::root::media::is_local_muted(owner))
                || !crate::playback::multiview::audible(owner, surface)
        }),
        surface_audio_delay: Rc::new(move |surface| {
            crate::root::player_windows::on_surface(owner, surface)
                .map(|s| s.audio_delay)
                .unwrap_or_else(|| crate::root::media::delay_ms(owner))
        }),
        surface_pip: Rc::new(move |surface| crate::playback::pip::prop(owner, surface)),
        on_native_event: Rc::new(move |surface, e| coord.on_native_event(surface, e)),
        listener,
    }
}

/// A window nobody listens in (a test's, mostly): see
/// [`build_player_store_with`] for one with a listener.
#[cfg(test)]
pub(crate) fn build_player_store() -> (PlayerStore, Player) {
    build_player_store_with(PlayerListener::default())
}

/// The window's main player, reporting to `listener`.
pub(crate) fn build_player_store_with(listener: PlayerListener) -> (PlayerStore, Player) {
    let owner = Owner::current();
    let player = Player::new();
    provide_context(player);
    let store = PlayerStore::new(
        0,
        player.stream(0).play,
        player.stream(0).key,
        player.main().key,
        player.main().channel_target,
        player.vod,
        player.recorded,
        build_hooks(owner, listener),
    );
    (store, player)
}

#[cfg(test)]
pub(crate) fn build_secondary_player_store(parent: Owner, surface: usize) -> (PlayerStore, Player) {
    build_secondary_player_store_with(parent, surface, PlayerListener::default())
}

/// A player window's player, reporting to its own window's `listener`.
pub(crate) fn build_secondary_player_store_with(
    parent: Owner,
    surface: usize,
    listener: PlayerListener,
) -> (PlayerStore, Player) {
    let owner = Owner::current();
    let parent_player = player(parent);
    let local = parent_player.for_window(surface);
    provide_context(local);
    let store = PlayerStore::new(
        surface,
        parent_player.stream(surface).play,
        local.stream(surface).key,
        local.main().key,
        local.main().channel_target,
        local.vod,
        local.recorded,
        build_hooks(owner, listener),
    );
    (store, local)
}

fn store(owner: Owner) -> Option<PlayerStore> {
    owner.run(WindowSet::lookup).player()
}

pub(crate) fn surface(owner: Owner) -> Option<usize> {
    store(owner).map(|s| s.surface())
}

pub(crate) fn player(owner: Owner) -> Player {
    owner
        .run(use_context::<Player>)
        .expect("Player context must be installed on window owner")
}

pub(crate) fn try_player(owner: Owner) -> Option<Player> {
    owner.run(use_context::<Player>)
}

pub(crate) fn set_surface_channel(owner: Owner, surface: usize, channel: Option<usize>) {
    if let Some(p) = try_player(owner) {
        p.stream(surface).play.set_row(channel);
    }
}

/// A channel, a movie, an episode or a recording plays here (a read
/// tracks the channel and both on-demand signals).
pub(crate) fn has_active_playback(owner: Owner) -> bool {
    facts(owner).is_some_and(|facts| facts.has_active_playback())
}

pub(crate) fn can_return(owner: Owner) -> bool {
    has_active_playback(owner)
        || crate::root::cast::store(owner).is_some_and(|cast| cast.interrupted())
}

pub(crate) fn facts(owner: Owner) -> Option<PlaybackFacts> {
    store(owner).map(|s| s.facts())
}

/// What this window's main surface plays (tracked): `Nothing`-like without a
/// player. See [`PlaybackFacts::surface`].
pub(crate) fn surface_play(owner: Owner) -> SurfacePlay {
    facts(owner).map_or(
        SurfacePlay::new(None, Playback::Live, false, false),
        PlaybackFacts::surface,
    )
}

/// [`surface_play`] tracking only the channel row and the mode (see
/// [`PlaybackFacts::surface_channel_mode`]).
pub(crate) fn surface_channel_mode(owner: Owner) -> SurfacePlay {
    facts(owner).map_or(
        SurfacePlay::new(None, Playback::Live, false, false),
        PlaybackFacts::surface_channel_mode,
    )
}

/// [`surface_play`], read without subscribing.
pub(crate) fn surface_play_untracked(owner: Owner) -> SurfacePlay {
    untracked(|| surface_play(owner))
}

pub(crate) fn playing(owner: Owner) -> Option<usize> {
    store(owner).and_then(|s| s.playing())
}

pub(crate) fn playing_untracked(owner: Owner) -> Option<usize> {
    store(owner).and_then(|s| s.playing_untracked())
}

/// VOD or a recording plays here (tracks only those two signals).
pub(crate) fn is_on_demand(owner: Owner) -> bool {
    facts(owner).is_some_and(PlaybackFacts::is_on_demand)
}

/// The one classification of this window's playback (`Nothing` without a player).
pub(crate) fn kind(owner: Owner) -> crate::PlayingKind {
    facts(owner).map_or(crate::PlayingKind::Nothing, |f| f.surface().content())
}

pub(crate) fn playback(owner: Owner) -> Playback {
    store(owner).map_or(Playback::Live, |s| s.playback())
}

pub(crate) fn playback_untracked(owner: Owner) -> Playback {
    store(owner).map_or(Playback::Live, |s| s.playback_untracked())
}

pub(crate) fn paused(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.paused())
}

pub(crate) fn paused_untracked(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.paused_untracked())
}

pub(crate) fn pending_zap(owner: Owner) -> Option<ZapTarget> {
    store(owner).and_then(|s| s.pending_zap())
}

pub(crate) fn pending_zap_untracked(owner: Owner) -> Option<ZapTarget> {
    store(owner).and_then(|s| s.pending_zap_untracked())
}

pub(crate) fn touch_zapped_untracked(owner: Owner) -> bool {
    store(owner).is_some_and(|s| s.touch_zapped_untracked())
}

pub(crate) fn seek_target(owner: Owner) -> Option<i32> {
    store(owner).and_then(|s| s.seek_target())
}

pub(crate) fn seek_target_untracked(owner: Owner) -> Option<i32> {
    store(owner).and_then(|s| s.seek_target_untracked())
}

pub(crate) fn report_interruption(
    owner: Owner,
    interruption: Interruption,
    stream_id: u64,
    playing: bool,
) -> Option<InterruptionResponse> {
    store(owner).and_then(|s| s.report_interruption(interruption, stream_id, playing))
}

/// Tells the window what the player did; it is dropped when the window has
/// no player store.
pub(crate) fn report(owner: Owner, report: PlayerReport) {
    if let Some(store) = store(owner) {
        (store.hooks().listener.report)(report);
    }
}

/// The opener of `surface`'s `session` takes its reopen (see
/// [`PlayerListener::reopen`]): `true` when it did.
pub(crate) fn opener_reopens(owner: Owner, surface: usize, session: u64, kind: Reopen) -> bool {
    store(owner).is_some_and(|store| (store.hooks().listener.reopen)(surface, session, kind))
}

/// Whether an opener holds `surface`'s `session`.
pub(crate) fn opener_holds(owner: Owner, surface: usize, session: u64) -> bool {
    store(owner).is_some_and(|store| (store.hooks().listener.opener_holds)(surface, session))
}

/// Whether the main surface waits on staged work or a parked resume for the
/// session on screen: a question the window's listener answers, so a retry
/// of that surface must not open over it.
pub(crate) fn main_choice_staged(owner: Owner) -> bool {
    store(owner).is_some_and(|store| {
        (store.hooks().listener.staged_on_main)(untracked(|| {
            crate::playback::player::main_session(owner)
        }))
    })
}

/// A playback path's request to start; dropped when the window has no player
/// store.
pub(crate) fn request_start(owner: Owner, intent: TuneIntent) {
    if let Some(store) = store(owner) {
        (store.hooks().listener.start)(intent);
    }
}

/// Whether the main surface waits on a choice: a displaced transport's
/// restore then waits for it. A question the window's listener answers.
pub(crate) fn main_choice_waiting(owner: Owner) -> bool {
    owner.is_live() && store(owner).is_some_and(|store| (store.hooks().listener.waiting_on_main)())
}

pub(crate) fn command(owner: Owner, cmd: PlayerCommand) {
    if let Some(store) = store(owner) {
        store.command(cmd);
    }
}

pub(crate) fn layout_rect(owner: Owner, surface: usize) -> (f32, f32, f32, f32) {
    if crate::playback::pip::fills_app(owner) {
        let w = crate::kit::viewport::size();
        return match surface {
            0 => (0.0, 0.0, w.width.0, w.height.0),
            _ => (0.0, 0.0, 0.0, 0.0),
        };
    }
    if crate::playback::multiview::is_open(owner) {
        return crate::playback::multiview::surface_rect(owner, surface)
            .unwrap_or((0.0, 0.0, 0.0, 0.0));
    }
    if surface != 0 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let w = crate::kit::viewport::size();
    if crate::root::chrome::mode(owner) != ViewMode::Guide {
        crate::root::channels_list::preview_rect(owner, w.width.0, w.height.0)
            .unwrap_or((0.0, 0.0, w.width.0, w.height.0))
    } else {
        crate::root::guide::preview_rect()
    }
}

pub(crate) fn backdrop_clear(owner: Owner) -> bool {
    if !crate::host::video_under_page() {
        return false;
    }
    let Some(p) = try_player(owner) else {
        return false;
    };
    let stream = p.main();
    VideoCoord(owner).plays(0)
        && stream.source.with(Option::is_some)
        && stream.rendered.get() == Some(stream.token.get())
}

#[derive(Clone, Copy)]
struct VideoCoord(Owner);

impl VideoCoord {
    fn plays(self, surface: usize) -> bool {
        let Some(p) = try_player(self.0) else {
            return false;
        };
        if surface == 0 {
            playing(self.0).is_some()
                || crate::playback::player::resume::playing(self.0)
                || p.recorded.with(Option::is_some)
                || p.vod.with(Option::is_some)
        } else {
            p.stream(surface).play.row().is_some()
        }
    }

    fn source_prop(self, surface: usize) -> Option<SourceProps> {
        let p = try_player(self.0)?;
        let stream = p.stream(surface);
        if !self.plays(surface) {
            return None;
        }
        let token = stream.token.get();
        let live = stream.live.get_untracked();
        let reconnect = stream.reconnect.get_untracked();
        stream.source.with(|s| {
            s.as_ref().map(|s| SourceProps {
                url: s.url.clone(),
                public_only: s.public_only,
                allow_https_downgrade: s.allow_https_downgrade,
                headers: s.headers.iter().cloned().collect(),
                token,
                live,
                reconnect,
            })
        })
    }

    fn on_native_event(self, surface: usize, e: &NativeEvent) {
        #[cfg(feature = "test-support")]
        if e.name.as_ref() == "test.parental.lock" {
            if self.0.is_live() {
                crate::wiring::runtime_owner::runtime().parental_lock();
            }
            return;
        }
        match PlayerEvent::decode(&e.name, &e.data) {
            Ok(event) => self.on_event(surface, event, e.data["token"].as_u64()),
            Err(error) => self.on_unread(surface, error),
        }
    }

    fn on_unread(self, surface: usize, error: PlayerEventError) {
        let Some(player) = try_player(self.0) else {
            return;
        };
        let stream = player.stream(surface);
        if !stream.accepts_native(None) {
            return;
        }
        let (kind, status) = match error {
            PlayerEventError::UnknownName
            | PlayerEventError::NoPosition
            | PlayerEventError::NoRenderToken => return,
            PlayerEventError::NoPacing(field) => {
                crate::playback::pacing::on_malformed(stream, surface, field);
                return;
            }
            PlayerEventError::UnknownAction(action) => {
                log::info!("iptv pip: {action}");
                return;
            }
            PlayerEventError::UnknownAudio(change) => {
                log::info!("iptv audio: {change}");
                return;
            }
            PlayerEventError::UnknownState(name) => (PlayerEventKind::State, name),
            PlayerEventError::NoSize { width, height } => {
                if surface == 0 {
                    crate::kit::startup::mark("video size");
                }
                (PlayerEventKind::Size, format!("{width}×{height}"))
            }
        };
        self.report(surface, kind, status);
    }

    fn report(self, surface: usize, kind: PlayerEventKind, status: String) {
        log::info!("iptv player {surface} {}: {status}", kind.wire());
        if surface == 0 {
            command(self.0, PlayerCommand::SetStatus(status));
        }
    }

    fn on_event(self, surface: usize, event: PlayerEvent, source_token: Option<u64>) {
        let ui = self.0;
        let Some(player) = try_player(ui) else {
            return;
        };
        let stream = player.stream(surface);
        let accepts = match &event {
            PlayerEvent::PictureLost { token } => {
                untracked(|| stream.token.try_get()) == Some(*token)
            }
            PlayerEvent::Reauthorize { token, .. }
            | PlayerEvent::Timeline { token, .. }
            | PlayerEvent::FirstRender { token } => stream.accepts_native(Some(*token)),
            PlayerEvent::Pip { .. } | PlayerEvent::PipAction(_) | PlayerEvent::Audio(_) => true,
            PlayerEvent::Pacing(_) => true,
            PlayerEvent::State(_)
            | PlayerEvent::Error { .. }
            | PlayerEvent::Tracks(_)
            | PlayerEvent::Size { .. }
            | PlayerEvent::Format { .. } => stream.accepts_native(source_token),
            _ => stream.accepts_native(None),
        };
        if !accepts {
            return;
        }
        let kind = event.kind();
        let status = match event {
            PlayerEvent::Reauthorize { allowed, .. } => {
                crate::playback::player::reauthorize(ui, surface, allowed);
                return;
            }
            PlayerEvent::Position { ms } => {
                stream.position_ms.set(ms);
                crate::playback::player::watch_time::observe(ui, surface, ms);
                return;
            }
            PlayerEvent::Timeline {
                token,
                seek_id,
                ms,
                duration_ms,
                seekable,
            } => {
                crate::playback::on_demand::observe(
                    ui,
                    surface,
                    token,
                    seek_id,
                    ms,
                    duration_ms,
                    seekable,
                );
                return;
            }
            PlayerEvent::Tracks(tracks) => {
                return crate::playback::media::on_tracks(stream, surface, tracks);
            }
            PlayerEvent::Format { fps, channels } => {
                return crate::playback::media::on_format(stream, fps, channels);
            }
            PlayerEvent::Pip {
                supported,
                tv,
                active,
            } => return crate::playback::pip::on_state(ui, supported, tv, active),
            PlayerEvent::PipAction(action) => return crate::playback::pip::on_action(ui, action),
            PlayerEvent::Audio(change) => {
                return crate::playback::interruption::on_change(ui, surface, change);
            }
            PlayerEvent::Pacing(pacing) => {
                if surface == 0 && stream.accepts_native(Some(pacing.token)) {
                    crate::root::rate_match::pacing(ui, &pacing);
                }
                return crate::playback::pacing::on_pacing(stream, surface, pacing);
            }
            PlayerEvent::FirstRender { token } => {
                #[cfg(feature = "test-support")]
                crate::wiring::performance_probe::rendered(ui, surface, token);
                if token == stream.token.get_untracked() {
                    if surface == 0 {
                        crate::kit::startup::mark("video rendered");
                        player.finish_startup();
                    }
                    if stream.render_logged.get_untracked() != token {
                        stream.render_logged.set(token);
                        log::info!("iptv player {surface} {}: {token}", kind.wire());
                    }
                    if crate::host::video_under_page() {
                        stream.rendered.set(Some(token));
                    }
                }
                return;
            }
            PlayerEvent::PictureLost { token } => {
                if stream.rendered.get_untracked() == Some(token) {
                    stream.rendered.set(None);
                }
                return;
            }
            PlayerEvent::State(state) => {
                if surface == 0
                    && state == iptv_core::playback::PlayerState::Ready
                    && (!crate::host::ANDROID
                        || stream
                            .tracks
                            .with_untracked(|t| t.video.is_empty() && !t.audio.is_empty()))
                {
                    player.finish_startup();
                }
                crate::playback::player::on_state(ui, surface, state);
                state.name().to_owned()
            }
            PlayerEvent::Size { width, height } => {
                stream.size.set(Some((width as u32, height as u32)));
                if surface == 0 {
                    crate::kit::startup::mark("video size");
                }
                format!("{width}×{height}")
            }
            PlayerEvent::Error { code, http } => {
                if crate::host::video_under_page() {
                    stream.rendered.set(None);
                }
                crate::playback::player::on_error(ui, surface, &code, http);
                format!("error {code}")
            }
        };
        self.report(surface, kind, status);
    }
}
