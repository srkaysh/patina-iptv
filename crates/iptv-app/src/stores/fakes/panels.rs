//! Fake `PanelsPort` and store tests for [`PanelsStore`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use iptv_core::guide::SyntheticSchedule;
use iptv_presentation::capabilities::MultiviewOffer;
use iptv_presentation::panels::{Control, Pick, Shown, Timeouts};
use iptv_presentation::player_info::StreamFormat;
use nsh_core::element::{Runtime, create_root};

use crate::stores::panels::{MainHealthFact, PanelCommand, PanelsHooks, PanelsPort, PanelsStore};
use crate::{Playback, ViewMode};

type ScheduledAt = (u64, Box<dyn FnOnce()>);

#[derive(Default)]
pub(crate) struct FakePanelsState {
    pub(crate) now_ms: Cell<u64>,
    pub(crate) assistive: Cell<bool>,
    pub(crate) drop_timeouts: Cell<bool>,
    pub(crate) calls: RefCell<Vec<String>>,
    pub(crate) scheduled: RefCell<Vec<ScheduledAt>>,
}

pub(crate) struct FakePanelsPort {
    pub(crate) state: Rc<FakePanelsState>,
}

impl PanelsPort for FakePanelsPort {
    fn now_ms(&self) -> u64 {
        self.state.now_ms.get()
    }

    fn assistive(&self) -> bool {
        self.state.assistive.get()
    }

    fn schedule_at(&self, at_ms: u64, on_fire: Box<dyn FnOnce()>) {
        self.state
            .calls
            .borrow_mut()
            .push(format!("schedule_at({at_ms})"));
        if !self.state.drop_timeouts.get() {
            self.state.scheduled.borrow_mut().push((at_ms, on_fire));
        }
    }
}

pub(crate) fn hooks() -> PanelsHooks {
    PanelsHooks {
        mode: Rc::new(|| ViewMode::Fullscreen),
        keys_shown: Rc::new(|| false),
        live_games_hold: Rc::new(|| false),
        verified_live_listing: Rc::new(|| false),
        any_overlay_open: Rc::new(|| false),
        unverified_badge: Rc::new(|| None),
        seek_keys_choice: Rc::new(|| "seek"),
        multiview_open: Rc::new(|| false),
        multiview_detour: Rc::new(|| false),
        multiview_offer: Rc::new(|| MultiviewOffer::Tiles(4)),
        multiview_available: Rc::new(|| true),
        pip_disabled_reason: Rc::new(|| None),
        control_enabled: Rc::new(|_| true),
        press_quick: Rc::new(|_| {}),
        press_control: Rc::new(|_| {}),
        playing_channel: Rc::new(|| Some(0)),
        pending_channel: Rc::new(|| None),
        playback_kind: Rc::new(|| Playback::Live),
        is_paused: Rc::new(|| false),
        is_favorite: Rc::new(|| false),
        playing_kind: Rc::new(|| crate::stores::player::PlayingKind::Nothing),
        replay_controls: Rc::new(|| false),
        on_demand_title: Rc::new(|| None),
        vod_title: Rc::new(|| None),
        recorded_info: Rc::new(|| None),
        recording_active: Rc::new(|| false),
        stream_format: Rc::new(StreamFormat::default),
        track_summary: Rc::new(|_| None),
        audio_delay_ms: Rc::new(|| 0),
        picture_name: Rc::new(|| "Auto"),
        sleep_remaining_minutes: Rc::new(|| None),
        display_hz: Rc::new(|| None),
        seek_elapsed: Rc::new(|| None),
        seek_target_active: Rc::new(|| false),
        video_rect: Rc::new(|| (0.0, 0.0, 1280.0, 720.0)),
        play_bar_captures: Rc::new(|| false),
        main_health_status: Rc::new(|| MainHealthFact::Hidden),
        retry_playback: Rc::new(|| {}),
        toggle_pause: Rc::new(|| {}),
        guide_data: Rc::new(|| 0),
        focus_now: Rc::new(|| 0),
        catalog: Rc::new(|| Rc::new(SyntheticSchedule)),
        channel_number: Rc::new(|i| Some((i + 1) as u32)),
        channel_name: Rc::new(|i| format!("Channel {i}")),
        score_privacy: Rc::new(crate::kit::listing_labels::ScorePrivacy::default),
        takes_swipes: Rc::new(|| false),
        touch_zap_apply: Rc::new(|_, _| {}),
        game: Rc::new(|| None),
        replay_labels: Rc::new(|| None),
        replay_kickoff: Rc::new(|| None),
    }
}

#[test]
fn panels_show_banner_controls_select_and_auto_hide() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakePanelsState::default());
    let (owner, store) = create_root(|| {
        let store = PanelsStore::new(
            FakePanelsPort {
                state: Rc::clone(&state),
            },
            hooks(),
        );
        store.bind_auto_hide();
        store
    });

    assert_eq!(store.shown(), Shown::Hidden);
    store.command(PanelCommand::SetTimeouts(Timeouts::default()));
    store.offer_controls(&[Control::AudioTracks, Control::Captions]);
    store.command(PanelCommand::ShowControls);
    assert_eq!(store.shown(), Shown::Controls);
    store.command(PanelCommand::FocusControl(Control::Captions));
    assert_eq!(store.select(), Pick::Control(Control::Captions));

    // ShowBanner schedules auto-hide; firing past deadline hides the banner.
    store.command(PanelCommand::Hide);
    state.scheduled.borrow_mut().clear();
    store.command(PanelCommand::ShowBanner);
    assert_eq!(store.shown(), Shown::Banner);
    assert!(!state.scheduled.borrow().is_empty());
    let pending: Vec<_> = state.scheduled.borrow_mut().drain(..).collect();
    for (at_ms, cb) in pending {
        state.now_ms.set(at_ms);
        cb();
    }
    assert_eq!(store.shown(), Shown::Hidden);

    owner.dispose();
}

#[test]
fn panels_assistive_hold_and_dropped_schedule_keep_banner_visible() {
    let rt = Runtime::default();
    let _entered = rt.enter();
    let state = Rc::new(FakePanelsState::default());
    state.assistive.set(true);
    let (owner, store) = create_root(|| {
        let store = PanelsStore::new(
            FakePanelsPort {
                state: Rc::clone(&state),
            },
            hooks(),
        );
        store.bind_auto_hide();
        store
    });

    // 1. Assistive mode holds banner open without scheduling an auto-hide deadline.
    store.command(PanelCommand::ShowBanner);
    assert_eq!(store.shown(), Shown::Banner);
    assert!(state.scheduled.borrow().is_empty());

    // 2. With drop_timeouts=true, auto-hide callback is dropped and banner stays shown.
    state.assistive.set(false);
    state.drop_timeouts.set(true);
    store.command(PanelCommand::HideAndShowBanner);
    assert_eq!(store.shown(), Shown::Banner);
    assert!(state.scheduled.borrow().is_empty());

    owner.dispose();
}
