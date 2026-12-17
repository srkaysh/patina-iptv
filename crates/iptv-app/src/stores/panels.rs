//! Standalone store for full-screen player panels (info banner/card/controls),
//! touch-zap swipe preview, and numeric channel-number entry.

use std::rc::Rc;

use iptv_core::guide::Schedule;
use iptv_core::playback::ErrorKind;
use iptv_core::tracks::Kind as TrackKind;
use iptv_presentation::capabilities::{MultiviewOffer, Reason};
use iptv_presentation::channel_number::ChannelNumber;
use iptv_presentation::panels::{Control, Panels, Pick, QuickAction, Shown, Timeouts};
use iptv_presentation::playback_health::Waiting;
use iptv_presentation::player_info::StreamFormat;
use iptv_presentation::touch_zap::Outcome as SwipeOutcome;
use iptv_search::ChannelId;
use nsh_core::prelude::*;

use crate::{Playback, ViewMode};

/// The banner a swipe under way drags: the channel it would change to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SwipePreview {
    pub channel: usize,
    /// The finger's height in the window (dp).
    pub y: f32,
    /// Released now, the swipe would change channel.
    pub committing: bool,
}

/// Host clock, timer, and assistive-mode port for [`PanelsStore`].
pub(crate) trait PanelsPort {
    /// Current monotonic app time in milliseconds.
    fn now_ms(&self) -> u64;
    /// Whether assistive navigation (screen reader / switch) holds panels open.
    fn assistive(&self) -> bool;
    /// Schedules `on_fire` to run when the monotonic clock reaches `at_ms`.
    fn schedule_at(&self, at_ms: u64, on_fire: Box<dyn FnOnce()>);
}

/// Named commands for mutating the player's OSD panels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelCommand {
    Hide,
    ShowBanner,
    HideAndShowBanner,
    ShowCard,
    /// The card alone; `by_key`: the Info key showed it, so that Info
    /// again opens the program's details
    /// ([`iptv_presentation::panels::Panels::info_by_key`]).
    ShowInfo {
        by_key: bool,
    },
    ShowControls,
    ToggleControls,
    MoveFocus(isize),
    Touch,
    ReleaseHold,
    KeepUntil(u64),
    SetTimeouts(Timeouts),
    FocusQuick(usize),
    FocusControl(Control),
}

/// Typed main-player health snapshot for [`PanelsStore`] status overlays (no prose).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MainHealthFact {
    Hidden,
    Waiting {
        reason: Waiting,
        startup_channel: Option<String>,
    },
    Failed {
        kind: ErrorKind,
        detail: String,
        attempts: u32,
        retrying: bool,
        account_limit: Option<u32>,
        try_channel: Option<String>,
        startup_channel: Option<String>,
    },
    Over,
}

/// Cross-owner hooks for [`PanelsStore`].
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub(crate) struct PanelsHooks {
    pub(crate) mode: Rc<dyn Fn() -> ViewMode>,
    pub(crate) keys_shown: Rc<dyn Fn() -> bool>,
    pub(crate) live_games_hold: Rc<dyn Fn() -> bool>,
    pub(crate) verified_live_listing: Rc<dyn Fn() -> bool>,
    pub(crate) any_overlay_open: Rc<dyn Fn() -> bool>,
    pub(crate) unverified_badge: Rc<dyn Fn() -> Option<String>>,
    pub(crate) seek_keys_choice: Rc<dyn Fn() -> &'static str>,
    pub(crate) multiview_open: Rc<dyn Fn() -> bool>,
    pub(crate) multiview_detour: Rc<dyn Fn() -> bool>,
    pub(crate) multiview_offer: Rc<dyn Fn() -> MultiviewOffer>,
    pub(crate) multiview_available: Rc<dyn Fn() -> bool>,
    pub(crate) pip_disabled_reason: Rc<dyn Fn() -> Option<Reason>>,
    pub(crate) control_enabled: Rc<dyn Fn(Control) -> bool>,
    pub(crate) press_quick: Rc<dyn Fn(QuickAction)>,
    pub(crate) press_control: Rc<dyn Fn(Control)>,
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
    pub(crate) is_favorite: Rc<dyn Fn() -> bool>,
    /// The player store's classification of what plays (see [`crate::PlayingKind`]).
    pub(crate) playing_kind: Rc<dyn Fn() -> crate::PlayingKind>,
    pub(crate) on_demand_title: Rc<dyn Fn() -> Option<String>>,
    pub(crate) vod_title: Rc<dyn Fn() -> Option<String>>,
    pub(crate) recorded_info: Rc<dyn Fn() -> Option<(String, String)>>,
    pub(crate) recording_active: Rc<dyn Fn() -> bool>,
    pub(crate) stream_format: Rc<dyn Fn() -> StreamFormat>,
    pub(crate) track_summary: Rc<dyn Fn(TrackKind) -> Option<String>>,
    pub(crate) audio_delay_ms: Rc<dyn Fn() -> i32>,
    pub(crate) picture_name: Rc<dyn Fn() -> &'static str>,
    pub(crate) sleep_remaining_minutes: Rc<dyn Fn() -> Option<u64>>,
    pub(crate) display_hz: Rc<dyn Fn() -> Option<f64>>,
    pub(crate) seek_elapsed: Rc<dyn Fn() -> Option<(i32, i32)>>,
    pub(crate) seek_target_active: Rc<dyn Fn() -> bool>,
    pub(crate) video_rect: Rc<dyn Fn() -> (f32, f32, f32, f32)>,
    pub(crate) play_bar_captures: Rc<dyn Fn() -> bool>,
    pub(crate) main_health_status: Rc<dyn Fn() -> MainHealthFact>,
    pub(crate) retry_playback: Rc<dyn Fn()>,
    pub(crate) toggle_pause: Rc<dyn Fn()>,
    pub(crate) guide_data: Rc<dyn Fn() -> u64>,
    pub(crate) focus_now: Rc<dyn Fn() -> i32>,
    pub(crate) catalog: Rc<dyn Fn() -> Rc<dyn Schedule>>,
    /// The number before a channel's name; none while numbers are hidden.
    pub(crate) channel_number: Rc<dyn Fn(usize) -> Option<u32>>,
    pub(crate) channel_name: Rc<dyn Fn(usize) -> String>,
    pub(crate) score_privacy: Rc<dyn Fn() -> crate::kit::listing_labels::ScorePrivacy>,
    pub(crate) takes_swipes: Rc<dyn Fn() -> bool>,
    pub(crate) touch_zap_apply: Rc<dyn Fn(SwipeOutcome, f32)>,
    /// The game on screen (Sports), for the card and the banner.
    pub(crate) game: Rc<dyn Fn() -> Option<PanelGame>>,
    /// Score-free fallbacks for a Sports replay.
    pub(crate) replay_labels: Rc<dyn Fn() -> Option<crate::kit::listing_labels::ReplayLabels>>,
    /// The scheduled start of the current Sports replay.
    pub(crate) replay_kickoff: Rc<dyn Fn() -> Option<i64>>,
}

/// The player overlay's fixture and the league resolved for that same event.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PanelGame {
    pub(crate) fixture: iptv_presentation::sports::watching::GameOnScreen,
    pub(crate) league: Option<iptv_core::sports::LeagueKey>,
}

/// Per-window store for OSD panels, swipe preview, and channel-number digits.
#[derive(Clone, Copy)]
pub(crate) struct PanelsStore {
    panels: Signal<Panels>,
    swipe: Signal<Option<SwipePreview>>,
    channel_number: Signal<ChannelNumber<ChannelId>>,
    port: Stored<Rc<dyn PanelsPort>>,
    hooks: Stored<PanelsHooks>,
    /// Times the window's offered-controls effect has reached this store.
    #[cfg(test)]
    offer_runs: Stored<usize>,
}

impl PanelsStore {
    pub(crate) fn new(port: impl PanelsPort + 'static, hooks: PanelsHooks) -> Self {
        Self {
            panels: signal(Panels::default()),
            swipe: signal(None),
            channel_number: signal(ChannelNumber::default()),
            port: stored(Rc::new(port) as Rc<dyn PanelsPort>),
            hooks: stored(hooks),
            #[cfg(test)]
            offer_runs: stored(0),
        }
    }

    pub(crate) fn hooks(self) -> PanelsHooks {
        self.hooks.with(|h| h.clone())
    }

    fn port(self) -> Rc<dyn PanelsPort> {
        self.port.with(|p| Rc::clone(p))
    }

    /// Binds assistive-mode hold and auto-hide deadline effects to the current window owner.
    pub(crate) fn bind_auto_hide(self) {
        effect(move || {
            let port = self.port();
            let on = port.assistive();
            if untracked(|| self.panels.with(|p| p.waits_for_assistive() != on)) {
                let now = port.now_ms();
                untracked(|| self.panels.update(|p| p.assistive(on, now)));
            }
        });
        let deadline = computed(move || self.panels.with(|p| p.hide_at_ms()));
        effect(move || {
            if let Some(at) = deadline.get() {
                let port = self.port();
                port.schedule_at(
                    at,
                    Box::new(move || {
                        let now = self.port().now_ms();
                        if self.panels.with_untracked(|p| p.hide_at_ms()) != Some(at) {
                            return;
                        }
                        self.panels.update(|p| {
                            if p.tick(now) {
                                log::info!("iptv panels auto-hide now={now} at={at}");
                            }
                        });
                    }),
                );
            }
        });
    }

    pub(crate) fn shown(self) -> Shown {
        self.panels.with(|p| p.shown)
    }

    pub(crate) fn shown_untracked(self) -> Shown {
        self.panels.with_untracked(|p| p.shown)
    }

    pub(crate) fn captures_input(self) -> bool {
        self.panels.with(|p| p.captures_input())
    }

    pub(crate) fn is_quick_focused(self, index: usize) -> bool {
        self.panels
            .with(|p| p.shown == Shown::Card && p.quick == Some(index))
    }

    pub(crate) fn focused_strip_control(self) -> Option<Control> {
        self.panels
            .with(|p| (p.shown == Shown::Controls).then(|| p.focused()))
    }

    pub(crate) fn panels_snapshot(self) -> Panels {
        self.panels.get()
    }

    pub(crate) fn panels_snapshot_untracked(self) -> Panels {
        self.panels.get_untracked()
    }

    pub(crate) fn command(self, cmd: PanelCommand) {
        let now = self.port().now_ms();
        match cmd {
            PanelCommand::Hide => self.panels.update(|p| p.hide()),
            PanelCommand::ShowBanner => self.panels.update(|p| p.show_banner(now)),
            PanelCommand::HideAndShowBanner => self.panels.update(|p| {
                p.hide();
                p.show_banner(now);
            }),
            PanelCommand::ShowCard => self.panels.update(|p| p.show_card(now)),
            PanelCommand::ShowInfo { by_key: false } => self.panels.update(|p| p.show_info(now)),
            PanelCommand::ShowInfo { by_key: true } => {
                self.panels.update(|p| p.show_info_by_key(now))
            }
            PanelCommand::ShowControls => self.panels.update(|p| p.show_controls(now)),
            PanelCommand::ToggleControls => self.panels.update(|p| p.toggle_controls(now)),
            PanelCommand::MoveFocus(delta) => self.panels.update(|p| p.move_focus(delta, now)),
            PanelCommand::Touch => self.panels.update(|p| p.touch(now)),
            PanelCommand::ReleaseHold => self.panels.update(|p| p.release_hold()),
            PanelCommand::KeepUntil(at) => self.panels.update(|p| p.keep_until(at)),
            PanelCommand::SetTimeouts(timeouts) => {
                if self.panels.with_untracked(|p| p.timeouts) != timeouts {
                    self.panels.update(|p| p.set_timeouts(timeouts, now));
                }
            }
            PanelCommand::FocusQuick(index) => self.panels.update(|p| p.quick = Some(index)),
            PanelCommand::FocusControl(control) => self.panels.update(|p| p.focus_control(control)),
        }
    }

    pub(crate) fn select(self) -> Pick {
        let now = self.port().now_ms();
        let mut pick = Pick::Nothing;
        self.panels.update(|p| pick = p.select(now));
        pick
    }

    pub(crate) fn offer_controls(self, shown: &[Control]) {
        if self
            .panels
            .with_untracked(|p| p.controls().eq(shown.iter().copied()))
        {
            return;
        }
        untracked(|| {
            self.panels
                .update(|p| p.offer(|control| shown.contains(&control)))
        });
    }

    pub(crate) fn swipe_preview(self) -> Option<SwipePreview> {
        self.swipe.get()
    }

    pub(crate) fn set_swipe(self, preview: Option<SwipePreview>) {
        if self.swipe.get_untracked() != preview {
            self.swipe.set(preview);
        }
    }

    pub(crate) fn clear_swipe(self) {
        if untracked(|| self.swipe.try_get()).flatten().is_some() {
            self.swipe.set(None);
        }
    }

    pub(crate) fn channel_number_active(self) -> bool {
        self.channel_number.with(|entry| entry.active())
    }

    pub(crate) fn channel_number_digits(self) -> String {
        self.channel_number.with(|entry| entry.digits().to_owned())
    }

    pub(crate) fn push_digit(
        self,
        digit: u8,
        timeout_ms: u64,
        resolve: impl FnOnce(u32) -> Option<ChannelId>,
    ) {
        let now = self.port().now_ms();
        self.channel_number
            .update(|entry| entry.push(digit, now, timeout_ms, resolve));
    }

    pub(crate) fn backspace_digit(
        self,
        timeout_ms: u64,
        resolve: impl FnOnce(u32) -> Option<ChannelId>,
    ) {
        let now = self.port().now_ms();
        self.channel_number
            .update(|entry| entry.backspace(now, timeout_ms, resolve));
    }

    pub(crate) fn expire_channel_number(self) -> Option<ChannelId> {
        let now = self.port().now_ms();
        let mut target = None;
        self.channel_number
            .update(|entry| target = entry.expire(now));
        target
    }

    pub(crate) fn take_channel_number(self) -> Option<ChannelId> {
        let mut target = None;
        self.channel_number.update(|entry| target = entry.take());
        target
    }
}

/// Test-only reads of what the window's bind steps did. They live in a
/// `#[cfg(test)]` module so the production public-function counts stay put.
#[cfg(test)]
mod bind_probe {
    use super::*;

    impl PanelsStore {
        pub(crate) fn note_offer_run(&self) {
            self.offer_runs.with(|runs| *runs += 1);
        }

        pub(crate) fn offer_runs(&self) -> usize {
            self.offer_runs.with(|runs| *runs)
        }
    }
}

#[cfg(test)]
pub(crate) use tests::noop_hooks as noop_test_hooks;

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::create_root;
    use std::cell::{Cell, RefCell};

    type ScheduledCallback = (u64, Box<dyn FnOnce()>);

    #[derive(Default)]
    struct FakePanelsPort {
        now_ms: Cell<u64>,
        assistive: Cell<bool>,
        scheduled: RefCell<Vec<ScheduledCallback>>,
    }

    impl FakePanelsPort {
        fn advance_and_fire(&self, ms: u64) {
            self.now_ms.set(self.now_ms.get() + ms);
            let pending: Vec<_> = self.scheduled.borrow_mut().drain(..).collect();
            for (_, cb) in pending {
                cb();
            }
        }
    }

    impl PanelsPort for Rc<FakePanelsPort> {
        fn now_ms(&self) -> u64 {
            self.now_ms.get()
        }

        fn assistive(&self) -> bool {
            self.assistive.get()
        }

        fn schedule_at(&self, at_ms: u64, on_fire: Box<dyn FnOnce()>) {
            self.scheduled.borrow_mut().push((at_ms, on_fire));
        }
    }

    pub(crate) fn noop_hooks() -> PanelsHooks {
        PanelsHooks {
            mode: Rc::new(|| ViewMode::Fullscreen),
            keys_shown: Rc::new(|| false),
            live_games_hold: Rc::new(|| false),
            verified_live_listing: Rc::new(|| false),
            any_overlay_open: Rc::new(|| false),
            unverified_badge: Rc::new(|| None),
            seek_keys_choice: Rc::new(|| ""),
            multiview_open: Rc::new(|| false),
            multiview_detour: Rc::new(|| false),
            multiview_offer: Rc::new(|| MultiviewOffer::Tiles(4)),
            multiview_available: Rc::new(|| false),
            pip_disabled_reason: Rc::new(|| None),
            control_enabled: Rc::new(|_| false),
            press_quick: Rc::new(|_| {}),
            press_control: Rc::new(|_| {}),
            playing_channel: Rc::new(|| None),
            pending_channel: Rc::new(|| None),
            playback_kind: Rc::new(|| Playback::Live),
            is_paused: Rc::new(|| false),
            is_favorite: Rc::new(|| false),
            playing_kind: Rc::new(|| crate::PlayingKind::Nothing),
            replay_controls: Rc::new(|| false),
            on_demand_title: Rc::new(|| None),
            vod_title: Rc::new(|| None),
            recorded_info: Rc::new(|| None),
            recording_active: Rc::new(|| false),
            stream_format: Rc::new(StreamFormat::default),
            track_summary: Rc::new(|_| None),
            audio_delay_ms: Rc::new(|| 0),
            picture_name: Rc::new(|| ""),
            sleep_remaining_minutes: Rc::new(|| None),
            display_hz: Rc::new(|| None),
            seek_elapsed: Rc::new(|| None),
            seek_target_active: Rc::new(|| false),
            video_rect: Rc::new(|| (0.0, 0.0, 0.0, 0.0)),
            play_bar_captures: Rc::new(|| false),
            main_health_status: Rc::new(|| MainHealthFact::Hidden),
            retry_playback: Rc::new(|| {}),
            toggle_pause: Rc::new(|| {}),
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
            channel_name: Rc::new(|_| String::new()),
            score_privacy: Rc::new(crate::root::sports_watch::visible_privacy_for_tests),
            takes_swipes: Rc::new(|| false),
            touch_zap_apply: Rc::new(|_, _| {}),
            game: Rc::new(|| None),
            replay_labels: Rc::new(|| None),
            replay_kickoff: Rc::new(|| None),
        }
    }

    #[test]
    fn panels_show_auto_hide_and_channel_number_entry() {
        let rt = nsh_core::element::Runtime::default();
        let _entered = rt.enter();
        let port = Rc::new(FakePanelsPort::default());

        let (owner, store) = create_root(|| {
            let store = PanelsStore::new(Rc::clone(&port), noop_hooks());
            store.bind_auto_hide();
            store
        });

        assert_eq!(store.shown(), Shown::Hidden);
        store.command(PanelCommand::ShowBanner);
        assert_eq!(store.shown(), Shown::Banner);

        // Advance past the auto-hide deadline and fire the scheduled callback.
        let hide_at = store.panels_snapshot_untracked().hide_at_ms().unwrap();
        port.advance_and_fire(hide_at + 1);
        assert_eq!(store.shown(), Shown::Hidden);

        // Channel number entry pushes digits, reports active, and cancels via take.
        let target = ChannelId::new(Some(1), "ch-42");
        store.push_digit(4, 1500, |_| None);
        store.push_digit(2, 1500, |n| (n == 42).then(|| target.clone()));
        assert!(store.channel_number_active());
        assert_eq!(store.channel_number_digits(), "42");
        assert_eq!(store.take_channel_number(), Some(target));
        assert!(!store.channel_number_active());

        owner.dispose();
    }
}
