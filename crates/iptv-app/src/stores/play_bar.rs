//! Standalone store for the shared playback control bar (pointer & TV bar)
//! and its measured layout bounds.

use std::rc::Rc;
use std::time::Duration;

use iptv_core::guide::Schedule;
use iptv_presentation::capabilities::Reason;
use iptv_presentation::play_bar::Control;
use iptv_presentation::play_bar::PlayBar;
use iptv_presentation::play_bar::layout::Arrangement as Layout;
use iptv_presentation::play_bar::strip::{self, Item, Pick, Row, Strip};
use nsh_core::element::desktop::WindowRef;
use nsh_core::prelude::*;

use crate::Playback;
use iptv_presentation::sports::watching::{GameOnScreen, LiveGames};

/// Host clock and timeout port for [`PlayBarStore`].
pub(crate) trait PlayBarPort {
    /// Current monotonic app time in milliseconds.
    fn now_ms(&self) -> u64;
    /// Schedules `on_fire` to run after `duration` on the window's owner.
    fn schedule_timeout(&self, duration: Duration, on_fire: Box<dyn FnOnce()>);
}

/// Named commands for mutating the play bar state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PlayBarCommand {
    PointerMoved,
    Tapped,
    Remote,
    Used,
    Hover(bool),
    KeepUntil(u64),
    ReleaseHold,
    ScreenReader(bool),
    SetIdleMs(u64),
    Hold(bool),
    FocusControl(Control),
    MoveFocus {
        delta: isize,
        enabled: Vec<Control>,
    },
    /// The recently watched strip in the bar's place (a TV's Long OK).
    OpenStrip,
    /// The remote moves along the strip.
    MoveStrip(isize),
    /// OK on the strip's focus, or a press on an item (a screen reader's).
    PickStrip(Option<Item>),
}

/// What the strip's OK asks of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StripPick {
    /// The Sports hub, the video in its preview.
    Hub,
    /// That live game, through the game's one path to play.
    Game(iptv_core::sports::EventKey),
    /// The guide over the video.
    Guide,
    /// That channel, live.
    Channel(usize),
    /// The recently watched list emptied.
    Clear,
}

/// Typed destination for the play bar's back button (no prose).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackDestination {
    Multiview,
    Recordings,
    Movies,
    Shows,
    Guide,
}

/// Cross-owner hooks for [`PlayBarStore`].
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct PlayBarHooks {
    pub(crate) shows: Rc<dyn Fn() -> bool>,
    pub(crate) back_controls: Rc<dyn Fn() -> bool>,
    pub(crate) keys_shown: Rc<dyn Fn() -> bool>,
    pub(crate) layer_accessibility_hidden: Rc<dyn Fn() -> bool>,
    pub(crate) back_destination: Rc<dyn Fn() -> BackDestination>,
    pub(crate) hide_panels: Rc<dyn Fn()>,
    pub(crate) layout: Rc<dyn Fn() -> Layout>,
    pub(crate) show_timeline: Rc<dyn Fn() -> bool>,
    pub(crate) control_shown: Rc<dyn Fn(Control) -> bool>,
    pub(crate) control_enabled: Rc<dyn Fn(Control) -> bool>,
    pub(crate) control_label: Rc<dyn Fn(Control) -> &'static str>,
    pub(crate) activate: Rc<dyn Fn(Control, Option<WindowRef>)>,
    pub(crate) touch_zap_touched: Rc<dyn Fn()>,
    pub(crate) apple_airplay_picker: Rc<dyn Fn() -> bool>,
    pub(crate) airplay_overlay: Rc<dyn Fn(f32) -> View>,
    pub(crate) cast_is_busy: Rc<dyn Fn() -> bool>,
    pub(crate) cast_paused_intent: Rc<dyn Fn() -> bool>,
    pub(crate) cast_paused: Rc<dyn Fn() -> bool>,
    pub(crate) cast_picker_open: Rc<dyn Fn() -> bool>,
    pub(crate) cast_airplay_beside_cast: Rc<dyn Fn() -> bool>,
    pub(crate) cast_airplay_in_use: Rc<dyn Fn() -> bool>,
    pub(crate) cast_is_remote: Rc<dyn Fn() -> bool>,
    pub(crate) chooser_is_more: Rc<dyn Fn() -> bool>,
    pub(crate) chooser_is_cast: Rc<dyn Fn() -> bool>,
    pub(crate) recording_active: Rc<dyn Fn() -> bool>,
    pub(crate) multiview_disabled_reason: Rc<dyn Fn() -> Option<Reason>>,
    pub(crate) is_muted: Rc<dyn Fn() -> bool>,
    pub(crate) volume_level: Rc<dyn Fn() -> u8>,
    pub(crate) audible_volume: Rc<dyn Fn() -> u8>,
    pub(crate) set_volume: Rc<dyn Fn(i32)>,
    pub(crate) is_favorite: Rc<dyn Fn() -> bool>,
    pub(crate) play_again: Rc<dyn Fn() -> bool>,
    /// The player store's classification of what plays (see [`crate::stores::player::PlayingKind`]).
    pub(crate) playing_kind: Rc<dyn Fn() -> crate::stores::player::PlayingKind>,
    pub(crate) on_demand_seekable: Rc<dyn Fn() -> bool>,
    pub(crate) on_demand_title: Rc<dyn Fn() -> Option<String>>,
    pub(crate) playing_channel: Rc<dyn Fn() -> Option<usize>>,
    pub(crate) pending_channel: Rc<dyn Fn() -> Option<usize>>,
    /// Whether replay controls apply (catch-up, a recording or VOD). A separate
    /// answer from `playing_kind` so effects asking it do not also track the
    /// playing channel.
    pub(crate) replay_controls: Rc<dyn Fn() -> bool>,
    /// Where the playback sits in the guide (catch-up start and offset), for
    /// locating the program. Classify with `playing_kind`, not this.
    pub(crate) playback_kind: Rc<dyn Fn() -> Playback>,
    pub(crate) is_paused: Rc<dyn Fn() -> bool>,
    pub(crate) video_size: Rc<dyn Fn() -> Option<(u32, u32)>>,
    pub(crate) stream_fps: Rc<dyn Fn() -> f32>,
    pub(crate) seek_elapsed: Rc<dyn Fn() -> Option<(i32, i32)>>,
    pub(crate) seek_span: Rc<dyn Fn() -> Option<(i32, i32)>>,
    pub(crate) seek_to: Rc<dyn Fn(i32, bool)>,
    pub(crate) seek_timeline: Rc<dyn Fn(bool)>,
    pub(crate) guide_data: Rc<dyn Fn() -> u64>,
    pub(crate) focus_now: Rc<dyn Fn() -> i32>,
    pub(crate) catalog: Rc<dyn Fn() -> Rc<dyn Schedule>>,
    /// The number before a channel's name; none while numbers are hidden.
    pub(crate) channel_number: Rc<dyn Fn(usize) -> Option<u32>>,
    /// A channel's number whether or not numbers show: what a strip tile
    /// without a logo shows in its place.
    pub(crate) tile_number: Rc<dyn Fn(usize) -> u32>,
    pub(crate) channel_name: Rc<dyn Fn(usize) -> String>,
    pub(crate) score_privacy: Rc<dyn Fn() -> crate::kit::listing_labels::ScorePrivacy>,
    /// The recently watched live channels, newest first (the runtime's).
    pub(crate) recent_channels: Rc<dyn Fn() -> Vec<usize>>,
    /// The strip's live games section, while a game is live (Sports).
    pub(crate) live_games: Rc<dyn Fn() -> Option<LiveGames>>,
    /// The game on screen, for the bar's top line.
    pub(crate) game: Rc<dyn Fn() -> Option<GameOnScreen>>,
    /// Score-free fallbacks for a Sports replay.
    pub(crate) replay_labels: Rc<dyn Fn() -> Option<crate::kit::listing_labels::ReplayLabels>>,
    /// Does what OK on the strip picked; the strip has closed for a
    /// channel, a game, the hub or the guide.
    pub(crate) strip_picked: Rc<dyn Fn(StripPick)>,
}

/// Per-window store for the play bar's visibility, focus, idle deadline, and measured size.
#[derive(Clone, Copy)]
pub(crate) struct PlayBarStore {
    bar: Signal<PlayBar>,
    size: Signal<Option<Size<Points>>>,
    /// The recently watched strip, while it shows in the bar's place.
    strip: Signal<Option<Strip>>,
    port: Stored<Rc<dyn PlayBarPort>>,
    hooks: Stored<PlayBarHooks>,
}

impl PlayBarStore {
    pub(crate) fn new(port: impl PlayBarPort + 'static, hooks: PlayBarHooks) -> Self {
        Self {
            bar: signal(PlayBar::default()),
            size: signal(None),
            strip: signal(None),
            port: stored(Rc::new(port) as Rc<dyn PlayBarPort>),
            hooks: stored(hooks),
        }
    }

    /// Whether a live channel plays, for the strip: not a replay, a
    /// recording, a movie or an episode.
    pub(crate) fn strip_offered_untracked(self) -> bool {
        let hooks = self.hooks();
        untracked(|| (hooks.playing_kind)().live_channel().is_some())
    }

    /// The strip's channels with their keys, in order: none but while a
    /// live channel plays.
    ///
    /// The channel playing is left out; so are blocked channels, which
    /// zapping skips too. A zap still waiting to tune changes nothing
    /// here: any other key cancels it, and the strip must not change
    /// under the remote's focus as that key arrives. The strip follows the
    /// runtime's list as any window plays a channel or the list is cleared
    /// (`recent_channels` tracks the shared list version).
    pub(crate) fn strip_entries(self) -> Vec<(usize, String)> {
        self.strip_list().0
    }

    /// [`Self::strip_entries`], and whether the history Clear empties holds
    /// channels, shown or left out.
    fn strip_list(self) -> (Vec<(usize, String)>, bool) {
        let hooks = self.hooks();
        (hooks.guide_data)();
        let Some(playing) = (hooks.playing_kind)().live_channel() else {
            return (Vec::new(), false);
        };
        let catalog = (hooks.catalog)();
        let history = (hooks.recent_channels)();
        let watched: Vec<usize> = history
            .iter()
            .copied()
            .filter(|&channel| catalog.playback_eligibility(channel).is_allowed())
            .collect();
        let entries = strip::channels(&watched, Some(playing))
            .into_iter()
            .filter_map(|channel| Some((channel, catalog.channel_key(channel)?)))
            .collect();
        (entries, !history.is_empty())
    }

    /// The strip's live games section, while a live channel plays and a
    /// game is live.
    pub(crate) fn strip_games(self) -> Option<LiveGames> {
        let hooks = self.hooks();
        if (hooks.replay_controls)() {
            return None;
        }
        (hooks.live_games)()
    }

    /// The strip's games and channels by key and whether Clear can act.
    pub(crate) fn strip_row(self) -> Row {
        let (entries, history) = self.strip_list();
        Self::row_of(&entries, history, self.strip_games().as_ref())
    }

    fn row_of(entries: &[(usize, String)], history: bool, games: Option<&LiveGames>) -> Row {
        let row = Row::new(
            entries.iter().map(|(_, key)| key.clone()).collect(),
            history,
        );
        match games {
            Some(games) => row.with_games(
                games
                    .games
                    .iter()
                    .map(|game| game.event.0.clone())
                    .collect(),
                games
                    .games
                    .iter()
                    .find(|game| game.playing)
                    .map(|game| game.event.0.clone()),
            ),
            None => row,
        }
    }

    /// Whether the strip shows in the bar's place.
    pub(crate) fn strip_open(self) -> bool {
        self.strip.with(Option::is_some)
    }

    pub(crate) fn strip_open_untracked(self) -> bool {
        self.strip.with_untracked(Option::is_some)
    }

    /// The remote's focus on `row`, by place (TV Guide 0, the channels
    /// from 1, Clear last), while the strip shows.
    pub(crate) fn strip_index(self, row: &Row) -> Option<usize> {
        self.strip
            .with(|strip| strip.as_ref().map(|strip| strip.index(row)))
    }

    /// Keeps the remote's focus on an item of the strip as the strip
    /// changes: when its channel leaves (it started playing, here or in
    /// another window) focus takes the first channel, and once the list is
    /// cleared, TV Guide. What is highlighted is what OK acts on.
    pub(crate) fn bind_strip(self) {
        effect(move || {
            if !self.strip_open() {
                return;
            }
            let row = self.strip_row();
            untracked(|| {
                if let Some(mut strip) = self.strip.get_untracked()
                    && strip.settle(&row)
                {
                    self.strip.set(Some(strip));
                }
            });
        });
    }

    pub(crate) fn hooks(self) -> PlayBarHooks {
        self.hooks.with(|h| h.clone())
    }

    fn port(self) -> Rc<dyn PlayBarPort> {
        self.port.with(|p| Rc::clone(p))
    }

    pub(crate) fn shown(self) -> bool {
        self.bar.with(|b| b.shown)
    }

    pub(crate) fn shown_untracked(self) -> bool {
        self.bar.with_untracked(|b| b.shown)
    }

    pub(crate) fn holding_untracked(self) -> bool {
        untracked(|| self.bar.try_get()).is_some_and(|b| b.holding())
    }

    pub(crate) fn focus(self) -> Option<Control> {
        self.bar.with(|b| b.focus)
    }

    pub(crate) fn focus_untracked(self) -> Option<Control> {
        self.bar.with_untracked(|b| b.focus)
    }

    #[cfg(test)]
    pub(crate) fn snapshot_untracked(self) -> PlayBar {
        self.bar.get_untracked()
    }

    pub(crate) fn size(self) -> Option<Size<Points>> {
        self.size.get()
    }

    pub(crate) fn set_size(self, size: Option<Size<Points>>) {
        if self.size.get_untracked() != size {
            self.size.set(size);
        }
    }

    pub(crate) fn clear_size_if_live(self) {
        if untracked(|| self.size.try_get()).flatten().is_some() {
            self.size.set(None);
        }
    }

    pub(crate) fn hide(self) {
        if untracked(|| self.bar.try_get()).is_some() {
            self.bar.update(PlayBar::hide);
            self.close_strip_if_hidden();
        }
    }

    /// The strip goes with the bar.
    fn close_strip_if_hidden(self) {
        if !self.bar.with_untracked(|b| b.shown) {
            self.close_strip();
        }
    }

    fn close_strip(self) {
        if self.strip.with_untracked(Option::is_some) {
            self.strip.set(None);
        }
    }

    /// OK on the strip: what it picked, its focus first moved to `item`
    /// when one was pressed. A channel or the guide closes it.
    fn pick_strip(self, item: Option<Item>) {
        let (entries, history) = untracked(|| self.strip_list());
        let games = untracked(|| self.strip_games());
        let row = Self::row_of(&entries, history, games.as_ref());
        let Some(mut strip) = self.strip.get_untracked() else {
            return;
        };
        let pick = match item {
            Some(item) => {
                let pick = strip.press(item, &row);
                self.strip.set(Some(strip));
                pick
            }
            None => strip.pick(&row),
        };
        let picked = match pick {
            Some(Pick::Hub) => StripPick::Hub,
            Some(Pick::Game(at)) => {
                let Some(game) = games.and_then(|games| games.games.into_iter().nth(at)) else {
                    return;
                };
                StripPick::Game(game.event)
            }
            Some(Pick::Guide) => StripPick::Guide,
            Some(Pick::Channel(at)) => StripPick::Channel(entries[at].0),
            Some(Pick::Clear) => StripPick::Clear,
            None => return,
        };
        if picked != StripPick::Clear {
            self.hide();
        }
        (self.hooks().strip_picked)(picked);
    }

    pub(crate) fn command(self, cmd: PlayBarCommand) {
        if untracked(|| self.bar.try_get()).is_none() {
            return;
        }
        let port = self.port();
        let now = port.now_ms();
        // The bar's own controls take the strip's place.
        if matches!(
            cmd,
            PlayBarCommand::PointerMoved
                | PlayBarCommand::Tapped
                | PlayBarCommand::Remote
                | PlayBarCommand::FocusControl(_)
                | PlayBarCommand::MoveFocus { .. }
        ) {
            self.close_strip();
        }
        match cmd {
            PlayBarCommand::PointerMoved => self.bar.update(|b| b.pointer_moved(now)),
            PlayBarCommand::Tapped => self.bar.update(|b| b.tapped(now)),
            PlayBarCommand::Remote => self.bar.update(|b| b.remote(now)),
            PlayBarCommand::Used => self.bar.update(|b| b.used(now)),
            PlayBarCommand::Hover(over) => self.bar.update(|b| b.hover(over, now)),
            PlayBarCommand::KeepUntil(at) => self.bar.update(|b| b.keep_until(at)),
            PlayBarCommand::ReleaseHold => self.bar.update(|b| b.release_hold()),
            PlayBarCommand::ScreenReader(on) => {
                if self.bar.with_untracked(|b| b.reader == on) {
                    return;
                }
                self.bar.update(|b| b.screen_reader(on, now));
            }
            PlayBarCommand::SetIdleMs(idle) => {
                if self.bar.with_untracked(|b| b.idle_ms() == idle) {
                    return;
                }
                self.bar.update(|b| b.set_idle_ms(idle, now));
            }
            PlayBarCommand::Hold(open) => {
                if self.bar.with_untracked(|b| b.held == open) {
                    return;
                }
                self.bar.update(|b| b.hold(open, now));
            }
            PlayBarCommand::FocusControl(control) => {
                self.bar.update(|b| b.focus_control(control, now))
            }
            PlayBarCommand::MoveFocus { delta, enabled } => {
                self.bar.update(|b| b.move_focus(delta, &enabled, now))
            }
            PlayBarCommand::OpenStrip => {
                let row = untracked(|| self.strip_row());
                self.bar.update(|b| b.remote(now));
                self.strip.set(Some(Strip::open(&row)));
            }
            PlayBarCommand::MoveStrip(delta) => {
                let row = untracked(|| self.strip_row());
                if let Some(mut strip) = self.strip.get_untracked() {
                    strip.step(delta, &row);
                    if self
                        .strip
                        .with_untracked(|open| open.as_ref() != Some(&strip))
                    {
                        self.strip.set(Some(strip));
                    }
                }
                self.bar.update(|b| b.used(now));
            }
            PlayBarCommand::PickStrip(item) => {
                self.bar.update(|b| b.used(now));
                self.pick_strip(item);
            }
        }
        self.close_strip_if_hidden();
        let Some(at) = self.bar.with_untracked(PlayBar::hide_at_ms) else {
            return;
        };
        port.schedule_timeout(
            Duration::from_millis(at.saturating_sub(now)),
            Box::new(move || {
                let now = self.port().now_ms();
                if untracked(|| self.bar.try_get())
                    .is_some_and(|b| b.hide_at_ms().is_some_and(|at| now >= at))
                {
                    self.bar.update(|b| {
                        b.tick(now);
                    });
                    self.close_strip_if_hidden();
                }
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::create_root;
    use std::cell::{Cell, RefCell};

    type ScheduledTimer = (Duration, Box<dyn FnOnce()>);

    #[derive(Default)]
    struct FakePlayBarPort {
        now_ms: Cell<u64>,
        timers: RefCell<Vec<ScheduledTimer>>,
    }

    impl FakePlayBarPort {
        fn advance_and_fire(&self, ms: u64) {
            self.now_ms.set(self.now_ms.get() + ms);
            let pending: Vec<_> = self.timers.borrow_mut().drain(..).collect();
            for (_, cb) in pending {
                cb();
            }
        }
    }

    impl PlayBarPort for Rc<FakePlayBarPort> {
        fn now_ms(&self) -> u64 {
            self.now_ms.get()
        }

        fn schedule_timeout(&self, duration: Duration, on_fire: Box<dyn FnOnce()>) {
            self.timers.borrow_mut().push((duration, on_fire));
        }
    }

    fn noop_hooks() -> PlayBarHooks {
        PlayBarHooks {
            shows: Rc::new(|| false),
            back_controls: Rc::new(|| false),
            keys_shown: Rc::new(|| false),
            layer_accessibility_hidden: Rc::new(|| false),
            back_destination: Rc::new(|| BackDestination::Guide),
            hide_panels: Rc::new(|| {}),
            layout: Rc::new(Layout::default),
            show_timeline: Rc::new(|| false),
            control_shown: Rc::new(|_| false),
            control_enabled: Rc::new(|_| false),
            control_label: Rc::new(|_| ""),
            activate: Rc::new(|_, _| {}),
            touch_zap_touched: Rc::new(|| {}),
            apple_airplay_picker: Rc::new(|| false),
            airplay_overlay: Rc::new(|_| view()),
            cast_is_busy: Rc::new(|| false),
            cast_paused_intent: Rc::new(|| false),
            cast_paused: Rc::new(|| false),
            cast_picker_open: Rc::new(|| false),
            cast_airplay_beside_cast: Rc::new(|| false),
            cast_airplay_in_use: Rc::new(|| false),
            cast_is_remote: Rc::new(|| false),
            chooser_is_more: Rc::new(|| false),
            chooser_is_cast: Rc::new(|| false),
            recording_active: Rc::new(|| false),
            multiview_disabled_reason: Rc::new(|| None),
            is_muted: Rc::new(|| false),
            volume_level: Rc::new(|| 0),
            audible_volume: Rc::new(|| 0),
            set_volume: Rc::new(|_| {}),
            is_favorite: Rc::new(|| false),
            play_again: Rc::new(|| false),
            playing_kind: Rc::new(|| crate::stores::player::PlayingKind::Nothing),
            replay_controls: Rc::new(|| false),
            on_demand_seekable: Rc::new(|| false),
            on_demand_title: Rc::new(|| None),
            playing_channel: Rc::new(|| None),
            pending_channel: Rc::new(|| None),
            playback_kind: Rc::new(|| Playback::Live),
            is_paused: Rc::new(|| false),
            video_size: Rc::new(|| None),
            stream_fps: Rc::new(|| 0.0),
            seek_elapsed: Rc::new(|| None),
            seek_span: Rc::new(|| None),
            seek_to: Rc::new(|_, _| {}),
            seek_timeline: Rc::new(|_| {}),
            guide_data: Rc::new(|| 0),
            focus_now: Rc::new(|| 0),
            catalog: Rc::new(|| {
                Rc::new(iptv_guide::EpgSchedule::new(
                    vec![],
                    iptv_epg::GuideStore::default(),
                    0,
                ))
            }),
            channel_number: Rc::new(|_| None),
            tile_number: Rc::new(|_| 0),
            channel_name: Rc::new(|_| String::new()),
            score_privacy: Rc::new(crate::kit::listing_labels::ScorePrivacy::default),
            recent_channels: Rc::new(Vec::new),
            live_games: Rc::new(|| None),
            game: Rc::new(|| None),
            replay_labels: Rc::new(|| None),
            strip_picked: Rc::new(|_| {}),
        }
    }

    #[test]
    fn remote_show_auto_hides_unless_held_and_tracks_size() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let port = Rc::new(FakePlayBarPort::default());

        let (owner, store) = create_root(|| PlayBarStore::new(Rc::clone(&port), noop_hooks()));
        assert!(!store.shown());

        store.command(PlayBarCommand::Remote);
        assert!(store.shown());
        assert_eq!(store.focus(), Some(Control::PlayPause));

        let hide_at = store.snapshot_untracked().hide_at_ms().unwrap();
        port.advance_and_fire(hide_at + 1);
        assert!(!store.shown());

        // Holding keeps the bar open across timer ticks.
        store.command(PlayBarCommand::Tapped);
        store.command(PlayBarCommand::Hold(true));
        port.advance_and_fire(60_000);
        assert!(store.shown());

        // Measured size updates and clears cleanly.
        let measured = Size::new(px(640.0), px(120.0));
        store.set_size(Some(measured));
        assert_eq!(store.size(), Some(measured));
        store.clear_size_if_live();
        assert_eq!(store.size(), None);

        owner.dispose();
    }

    #[test]
    fn strip_channels_excludes_channel_and_group_blocks_but_keeps_hidden_unblocked() {
        use iptv_core::guide::{GroupName, Listing, Program, Schedule, SyntheticSchedule};
        use iptv_core::organization::Block;

        struct MixedBlockSchedule;
        impl Schedule for MixedBlockSchedule {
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
                    3 => Block::Channel,
                    4 => Block::Group,
                    _ => Block::None,
                }
            }
        }

        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let port = Rc::new(FakePlayBarPort::default());
        let mut hooks = noop_hooks();
        hooks.playing_channel = Rc::new(|| Some(1));
        hooks.playing_kind = Rc::new(|| crate::stores::player::PlayingKind::Live { channel: 1 });
        hooks.catalog = Rc::new(|| Rc::new(MixedBlockSchedule) as Rc<dyn Schedule>);
        hooks.recent_channels = Rc::new(|| vec![1, 2, 3, 4, 5]);

        let (owner, store) = create_root(|| PlayBarStore::new(Rc::clone(&port), hooks));
        let (entries, has_history) = store.strip_list();
        assert!(has_history);
        let channels: Vec<usize> = entries.into_iter().map(|(ch, _)| ch).collect();
        assert_eq!(
            channels,
            vec![2, 5],
            "strip_channels must exclude Channel and Group blocks while keeping hidden-but-unblocked channels"
        );
        owner.dispose();
    }

    #[test]
    fn strip_classification_preserves_games_without_channel_and_tracking_boundaries() {
        use std::cell::Cell;

        use iptv_core::guide::SyntheticSchedule;
        use iptv_core::sports::EventKey;
        use iptv_presentation::sports::watching::{LiveGame, LiveGames, Sure};

        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let port = Rc::new(FakePlayBarPort::default());

        let (owner, ()) = create_root(|| {
            let playback_kind = signal(Playback::Live);
            let on_demand = signal(false);
            let playing_channel = signal(Some(1usize));
            let sample_games = LiveGames {
                games: vec![LiveGame {
                    event: EventKey("generated-game".into()),
                    title: "Generated North vs South".into(),
                    spoken_title: "Generated North versus South".into(),
                    matchup: None,
                    channel: "Generated 1".into(),
                    sure: Sure::Unsure,
                    playing: false,
                    mine: false,
                }],
                ..LiveGames::default()
            };
            let games_for_hook = sample_games.clone();

            let mut hooks = noop_hooks();
            hooks.playback_kind = Rc::new(move || playback_kind.get());
            hooks.replay_controls = Rc::new(move || {
                matches!(playback_kind.get(), Playback::CatchUp { .. }) || on_demand.get()
            });
            hooks.playing_kind = Rc::new(move || {
                crate::stores::player::PlayingKind::classify(
                    playing_channel.get(),
                    playback_kind.get(),
                    on_demand.get(),
                    false,
                )
            });
            hooks.playing_channel = Rc::new(move || playing_channel.get());
            hooks.catalog = Rc::new(|| Rc::new(SyntheticSchedule) as Rc<dyn Schedule>);
            hooks.recent_channels = Rc::new(|| vec![1, 2, 3]);
            hooks.live_games = Rc::new(move || Some(games_for_hook.clone()));

            let store = PlayBarStore::new(Rc::clone(&port), hooks);

            let entries_runs = Rc::new(Cell::new(0usize));
            let entries_runs_fx = Rc::clone(&entries_runs);
            let entries = computed(move || {
                entries_runs_fx.set(entries_runs_fx.get() + 1);
                store.strip_entries()
            });

            let games_runs = Rc::new(Cell::new(0usize));
            let games_runs_fx = Rc::clone(&games_runs);
            let games = computed(move || {
                games_runs_fx.set(games_runs_fx.get() + 1);
                store.strip_games()
            });

            let offered_runs = Rc::new(Cell::new(0usize));
            let offered_runs_fx = Rc::clone(&offered_runs);
            let offered = computed(move || {
                offered_runs_fx.set(offered_runs_fx.get() + 1);
                store.strip_offered_untracked()
            });

            // 1. Live with channel: offered, entries populated, games shown.
            assert!(offered.get());
            assert_eq!(entries.get().len(), 2);
            assert_eq!(games.get(), Some(sample_games.clone()));

            // 2. Live without a channel: strip not offered and entries empty,
            //    but live games MUST still be preserved.
            playing_channel.set(None);
            assert!(!store.strip_offered_untracked());
            assert!(entries.get().is_empty());
            assert_eq!(
                games.get(),
                Some(sample_games.clone()),
                "strip_games must preserve live games even when playing_channel is None"
            );

            // 3. Catch-up: offered false, entries empty, games None.
            playing_channel.set(Some(1));
            let _ = entries.get();
            let _ = games.get();
            let entries_before_catchup = entries_runs.get();
            let games_before_catchup = games_runs.get();
            playback_kind.set(Playback::CatchUp {
                start: 60,
                offset: 5,
                window: None,
            });
            assert!(!store.strip_offered_untracked());
            assert!(entries.get().is_empty());
            assert_eq!(games.get(), None);
            assert!(entries_runs.get() > entries_before_catchup);
            assert!(games_runs.get() > games_before_catchup);

            // Back to Live.
            playback_kind.set(Playback::Live);
            assert!(store.strip_offered_untracked());
            assert_eq!(entries.get().len(), 2);
            assert_eq!(games.get(), Some(sample_games.clone()));

            // 4. On-demand (recording or VOD): offered false, entries empty, games None.
            let entries_before_od = entries_runs.get();
            let games_before_od = games_runs.get();
            on_demand.set(true);
            assert!(!store.strip_offered_untracked());
            assert!(entries.get().is_empty());
            assert_eq!(games.get(), None);
            assert!(entries_runs.get() > entries_before_od);
            assert!(games_runs.get() > games_before_od);

            // Untracked strip_offered_untracked must never invalidate its computed.
            let _ = offered.get();
            assert_eq!(
                offered_runs.get(),
                1,
                "strip_offered_untracked must stay untracked"
            );
        });
        owner.dispose();
    }
}
