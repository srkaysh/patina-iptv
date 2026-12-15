//! Adapter for the core's cancelable live-preview policy.
use crate::playback::player::TuneGroup;
use crate::{Playback, ViewMode};
use iptv_core::capabilities::{FormFactor, Host};
use iptv_core::guide::{Airing, Schedule};
use iptv_guide::combined::{capture_live, resolve_live};
use iptv_nav::Context;
use iptv_presentation::browse_playback::{Effect, Policy, Surface, Target};
use iptv_presentation::channel_list::ListPane;
use iptv_settings::{Settings, keys};
use nsh_core::prelude::*;
use std::time::Duration;

fn current(ui: nsh_core::prelude::Owner) -> Option<Target> {
    if crate::root::sports::visible(ui) {
        return None;
    }
    crate::root::shared::guide_data(ui);
    let context = crate::wiring::navigation::input_context(&ui);
    if let Some(target) = crate::root::player::pending_zap(ui)
        && matches!(
            context,
            Context::Player | Context::Controls | Context::ChannelList
        )
        && target.source == crate::root::shared::library_shown(ui).map(|s| s.0)
    {
        return resolve(&target).map(|_| target);
    }
    let (ch, surface) = match context {
        Context::ChannelList if !crate::playback::multiview::picking(ui) => {
            let c = crate::root::channels_list::state(ui)?;
            if c.pane != ListPane::Channels {
                return None;
            }
            (crate::root::guide::list_channel(ui, c.row)?, Surface::List)
        }
        Context::Guide
            if crate::root::chrome::mode(ui) != ViewMode::Fullscreen
                && crate::root::guide::focus_pane(ui) == iptv_presentation::guide::Pane::Guide =>
        {
            let v = crate::guide::lists::view(ui);
            let focus = crate::root::guide::focus(ui);
            let live = focus.program(&v).airing(focus.now) == Airing::Live;
            let ch = crate::guide::lists::focused_channel(ui)?;
            // A pan from the live program moves the focus along the row
            // without leaving the channel: a waiting choice stays, and
            // panning back starts no preview again.
            if !live {
                let key = crate::wiring::runtime_owner::schedule().channel_key(ch)?;
                let held = crate::root::guide::pan_anchor(ui)
                    .as_ref()
                    .is_some_and(|a| a.holds(&key, &focus));
                if !held {
                    return None;
                }
            }
            (
                ch,
                if crate::root::chrome::mode(ui) == ViewMode::Overlay {
                    Surface::Overlay
                } else {
                    Surface::Guide
                },
            )
        }
        _ => return None,
    };
    capture(
        &*crate::wiring::runtime_owner::schedule(),
        ch,
        crate::root::shared::library_shown(ui).map(|s| s.0),
        surface,
    )
}

fn capture(
    schedule: &dyn Schedule,
    channel: usize,
    source: Option<i64>,
    surface: Surface,
) -> Option<Target> {
    Some(Target {
        channel: capture_live(schedule, channel)?,
        source,
        surface,
    })
}

pub(super) fn resolve(target: &Target) -> Option<usize> {
    resolve_live(&*crate::wiring::runtime_owner::schedule(), &target.channel)
}

/// Handhelds need connected keys before guide autoplay and its delay
/// apply. Desktops and TVs keep them regardless of the input report.
pub(crate) fn autoplay_supported(host: Host) -> bool {
    !crate::wiring::device::handheld(host.form_factor)
        || crate::kit::input::keys_for(host).is_some()
}

/// Whether choosing a channel in the guide over the video or in the
/// channel list keeps it open (`guide.after_choosing`) on a device of
/// `form_factor`. A phone or a tablet always goes full screen. The guide's
/// preview layout does not ask: there the first choice tunes the preview,
/// and choosing the playing channel goes full screen (`browse_playback`).
fn stays_after_choosing(s: &Settings, form_factor: FormFactor) -> bool {
    !crate::wiring::device::handheld(form_factor)
        && s.choice(keys::GUIDE_AFTER_CHOOSING, &iptv_settings::Target::Global) == "stay"
}

/// `guide.fullscreen_timeout` on a device of `form_factor`, in ms: a
/// TV's only; elsewhere 0 (never).
fn fullscreen_timeout_ms(s: &Settings, form_factor: FormFactor) -> u64 {
    if form_factor == FormFactor::Tv {
        u64::try_from(s.duration_ms(keys::FULLSCREEN_TIMEOUT, &iptv_settings::Target::Global))
            .unwrap_or(0)
    } else {
        0
    }
}

/// `guide.switch_delay`, in ms: how long a choice waits before it tunes,
/// so a quick run of choices tunes only the last.
fn switch_delay(s: &Settings) -> u64 {
    s.duration_ms(keys::SWITCH_DELAY, &iptv_settings::Target::Global)
        .max(0) as u64
}

/// The switch delay a choice in the guide waits ([`Policy::delay_ms`]):
/// a game chosen in the Sports hub waits the same (`sports_tune`).
pub(crate) fn switch_delay_ms(owner: Owner) -> u64 {
    switch_delay(&crate::wiring::settings_wiring::read(owner))
}

fn policy(owner: Owner, surface: Option<Surface>) -> Policy {
    let s = crate::wiring::settings_wiring::read(owner);
    let at = &iptv_settings::Target::Global;
    // The form factor only: a resized window changes nothing here.
    let host = crate::wiring::device::host();
    let form_factor = host.form_factor;
    Policy {
        // Off while its row is not offered (a phone or a tablet with no
        // keyboard or D-pad, #280), whatever is stored.
        autoplay: surface != Some(Surface::Player)
            && s.bool(keys::AUTOPLAY, at)
            && autoplay_supported(host),
        delay_ms: switch_delay(&s),
        fullscreen_ms: if surface == Some(Surface::Player) {
            0
        } else {
            fullscreen_timeout_ms(&s, form_factor)
        },
        // The preview layout decides on every device (d77033af): the first
        // choice tunes the preview, choosing the playing channel again goes
        // full screen. The guide over the video and the channel list
        // follow `guide.after_choosing`.
        stay: match surface {
            Some(Surface::Guide | Surface::Player) => true,
            _ => stays_after_choosing(&s, form_factor),
        },
    }
}
/// Holds guide autoplay on the focused channel until the viewer moves to
/// another one: the main window closed while recordings run (nothing may
/// start playing in the hidden window, nor when it shows again), or a
/// right-click or long press moved the focus to open a menu (`menu_view`).
pub fn hold(ui: nsh_core::prelude::Owner) {
    let focused = untracked(|| current(ui)).map(|t| t.channel.key);
    crate::root::guide::command(ui, crate::root::guide::GuideCommand::HoldAutoplay(focused));
}

/// `policy`, with autoplay off while it is held on `target`; moving to
/// another target releases the hold. Autoplay also waits for the stored
/// library: the placeholder guide shown until the startup read returns
/// has no streams, and tuning it would skip "Play the last channel on
/// start" (#453).
fn policy_for(ui: nsh_core::prelude::Owner, target: Option<&Target>) -> Policy {
    let mut p = policy(ui, target.map(|t| t.surface));
    if !crate::root::shared::library_catalog_shown(ui)
        || crate::root::guide::store(ui).is_some_and(|store| store.facts().game_guide.is_some())
    {
        p.autoplay = false;
    }
    let key = target.map(|t| t.channel.key.clone());
    match crate::root::guide::autoplay_held(ui) {
        Some(held) if held == key || key.is_none() => p.autoplay = false,
        Some(_) => untracked(|| {
            crate::root::guide::command(ui, crate::root::guide::GuideCommand::ClearAutoplayHold)
        }),
        None => {}
    }
    p
}
fn sync(ui: nsh_core::prelude::Owner, target: Option<Target>) {
    let p = policy_for(ui, target.as_ref());
    let now = crate::root::shared::now_ms(ui);
    crate::root::guide::command(
        ui,
        crate::root::guide::GuideCommand::BrowseFocus {
            target,
            policy: p,
            now_ms: now,
            playing_live_key: None,
        },
    );
}
/// A touch or mouse drag in the guide or a list crossed the drag
/// threshold: a preview waiting to start is canceled; a tap's choice
/// still plays (`BrowsePlayback::dragged`).
pub fn dragged(ui: nsh_core::prelude::Owner) {
    crate::root::guide::command(ui, crate::root::guide::GuideCommand::BrowseDragged);
    activity(ui);
}
pub fn activity(ui: nsh_core::prelude::Owner) {
    crate::root::guide::command(
        ui,
        crate::root::guide::GuideCommand::BrowseActivity(crate::root::shared::now_ms(ui)),
    );
    arm(ui);
}
pub fn select(ui: Owner, channel: usize) {
    run(ui, Some(channel));
}

fn run(ui: Owner, selected: Option<usize>) {
    // Revalidate before using a queued identity. Making a choice retires an
    // earlier wait immediately, even if the new choice still has a delay.
    let target = current(ui);
    let tune_epoch = crate::root::live_tune::LiveTuneEpoch::of(ui);
    if let Some(channel) = selected {
        // Never redirect an explicit choice to an unrelated focus or pending zap.
        if target.as_ref().and_then(resolve) != Some(channel) {
            return;
        }
        if let Some(epoch) = tune_epoch {
            epoch.choose_live(Some(channel));
        }
    }
    sync(ui, target);
    if selected.is_some() {
        crate::root::guide::command(
            ui,
            crate::root::guide::GuideCommand::BrowseSelect(crate::root::shared::now_ms(ui)),
        );
    }
    let effect = crate::root::guide::browse_tick(ui, crate::root::shared::now_ms(ui));
    match effect {
        Some(Effect::Tune {
            target,
            fullscreen,
            chosen,
        }) => {
            let channel = resolve(&target);
            if let Some(epoch) = tune_epoch {
                epoch.choose_live(channel);
            }
            let cancel_pending_zap = || {
                crate::root::player::command(
                    ui,
                    crate::root::player::PlayerCommand::CancelPendingZap,
                );
            };
            if let Some(channel) = channel
                && crate::playback::player::allow_guide_channel(channel)
            {
                if chosen && crate::playback::external_player::maybe_open(ui, channel, None) {
                    cancel_pending_zap();
                    return;
                }
                // A touch's zap always shows its banner (#285). Read before
                // `play(...)` because a secondary player window's admission
                // path sends `CancelPendingZap`, which clears `touch_zapped`.
                let touched = target.surface == Surface::Player
                    && crate::root::player::touch_zapped_untracked(ui);
                if !playing_live(ui, channel) {
                    let state = crate::root::guide::browse_playback_untracked(ui);
                    let group = if target.surface == Surface::Player {
                        TuneGroup::Zap
                    } else {
                        TuneGroup::Current
                    };
                    crate::playback::player::play(ui, channel, Playback::Live, group);
                    crate::root::guide::command(
                        ui,
                        crate::root::guide::GuideCommand::SetBrowsePlayback(state),
                    );
                } else if let Some(epoch) = tune_epoch {
                    // Zapping back to the current channel skips admission.
                    // Only the committed target can consume its parked resume.
                    epoch.resume_deferred();
                }
                if target.surface == Surface::Player {
                    cancel_pending_zap();
                    crate::guide::lists::show_channel(ui, channel);
                    let list = crate::root::guide::list_rc_untracked(ui);
                    crate::root::channels_list::follow(ui, channel, &list);
                    if crate::root::chrome::mode_untracked(ui) == ViewMode::Fullscreen
                        && (crate::wiring::settings::flag(keys::INFO_ON_SWITCH)
                            || (touched && !untracked(|| crate::root::play_bar::shows(ui))))
                    {
                        crate::root::panels::show_playing(ui);
                    }
                } else if fullscreen {
                    full(ui);
                } else if playing_live(ui, channel) {
                    crate::root::guide::command(
                        ui,
                        crate::root::guide::GuideCommand::BrowsePlaying {
                            key: target.channel.key.clone(),
                            now_ms: crate::root::shared::now_ms(ui),
                        },
                    );
                }
            } else {
                if let Some(epoch) = tune_epoch {
                    epoch.resume_deferred();
                }
                if target.surface == Surface::Player {
                    cancel_pending_zap();
                }
            }
        }
        Some(Effect::Fullscreen) => {
            if let Some(channel) = current(ui).and_then(|t| resolve(&t))
                && playing_live(ui, channel)
                && crate::wiring::runtime_owner::schedule()
                    .playback_eligibility(channel)
                    .is_allowed()
            {
                full(ui);
            }
        }
        None => {}
    }
    arm(ui);
}
fn playing_live(owner: Owner, channel: usize) -> bool {
    crate::root::player::playing_untracked(owner) == Some(channel)
        && crate::root::player::playback_untracked(owner) == Playback::Live
}

fn full(ui: nsh_core::prelude::Owner) {
    if crate::root::channels_list::is_open(ui) {
        crate::root::channels_list::close(ui);
    }
    crate::root::chrome::apply(
        ui,
        crate::root::chrome::ChromeCommand::ApplyMode(crate::kit::mode::Action::EnterFullscreen),
    );
    crate::root::panels::show_playing(ui);
}
fn arm(ui: nsh_core::prelude::Owner) {
    if let Some(at) = crate::root::guide::browse_deadline_untracked(ui) {
        let on_cancel = crate::root::live_tune::LiveTuneEpoch::of(ui)
            .and_then(|epoch| epoch.on_switch_cancel())
            .filter(|_| crate::root::guide::browse_playback_untracked(ui).tune_pending());
        ui.run(|| {
            drop(set_timeout(
                Duration::from_millis(at.saturating_sub(crate::root::shared::now_ms(ui))),
                move || {
                    // Input may have extended or canceled this deadline.
                    if crate::root::guide::browse_deadline_untracked(ui)
                        .is_some_and(|at| crate::root::shared::now_ms(ui) >= at)
                    {
                        run(ui, None);
                    }
                    // Opening a menu can clear the delay without a Tune effect.
                    // Check after revalidation so a replacement or an admitted
                    // tune keeps control of the parked session.
                    if let Some(resume) = on_cancel
                        && !crate::root::guide::browse_playback_untracked(ui).tune_pending()
                    {
                        resume();
                    }
                },
            ));
        });
    }
}
pub fn bind(ui: nsh_core::prelude::Owner) {
    // A pan's anchor ends once the focus moves anywhere it does not hold
    // (keys, a tap, another list, a zap): coming back later is no pan.
    effect(move || {
        let focus = crate::root::guide::focus(ui);
        let _ = crate::root::guide::list_len(ui);
        let channel = untracked(|| crate::guide::lists::focused_channel(ui))
            .and_then(|ch| crate::wiring::runtime_owner::schedule().channel_key(ch));
        let stale = crate::root::guide::pan_anchor_untracked(ui)
            .is_some_and(|a| channel.as_deref().is_none_or(|c| !a.holds(c, &focus)));
        if stale {
            crate::root::guide::command(ui, crate::root::guide::GuideCommand::SetPanAnchor(None));
        }
    });
    effect(move || {
        crate::root::shared::guide_data(ui);
        if let Some(zap) = crate::root::player::pending_zap(ui)
            && (zap.source != crate::root::shared::library_shown(ui).map(|s| s.0)
                || resolve(&zap).is_none())
        {
            untracked(|| {
                crate::root::player::command(
                    ui,
                    crate::root::player::PlayerCommand::CancelPendingZap,
                )
            });
        }
        let target = current(ui);
        let p = policy_for(ui, target.as_ref());
        let playing = crate::root::player::playing(ui)
            .and_then(|c| crate::wiring::runtime_owner::schedule().channel_key(c));
        let live = crate::root::player::playback(ui) == Playback::Live;
        untracked(|| {
            crate::root::guide::command(
                ui,
                crate::root::guide::GuideCommand::BrowseFocus {
                    target,
                    policy: p,
                    now_ms: crate::root::shared::now_ms(ui),
                    playing_live_key: live.then_some(playing).flatten(),
                },
            );
            arm(ui);
        });
    });
}

/// The channel a full-screen zap waits to tune (`guide.switch_delay`):
/// the banner and the play bar name it at once.
pub(crate) fn pending_channel(ui: nsh_core::prelude::Owner) -> Option<usize> {
    if crate::root::chrome::mode(ui) != ViewMode::Fullscreen {
        return None;
    }
    crate::root::player::pending_zap(ui)
        .filter(|t| t.surface == Surface::Player)
        .and_then(|t| resolve(&t))
}

/// Debounced full-screen/list zapping; repeated zaps start from the pending
/// channel rather than reopening the currently playing one repeatedly.
pub fn zap(ui: nsh_core::prelude::Owner, channel: usize) {
    zap_by(ui, channel, false);
}

/// [`zap`]; `touch`: a touch's zap (a swipe, a play bar button, a screen
/// reader's action), whose banner shows when it tunes whatever
/// `player.info_on_switch` says (`touch_zap.rs`).
pub fn zap_by(ui: nsh_core::prelude::Owner, channel: usize, touch: bool) {
    if crate::root::chrome::mode_untracked(ui) != ViewMode::Fullscreen {
        crate::guide::lists::show_channel(ui, channel);
        select(ui, channel);
        return;
    }
    if let Some(target) = capture(
        &*crate::wiring::runtime_owner::schedule(),
        channel,
        crate::root::shared::library_shown_untracked(ui).map(|s| s.0),
        Surface::Player,
    ) {
        crate::root::player::command(
            ui,
            crate::root::player::PlayerCommand::SchedulePendingZap { target, touch },
        );
        select(ui, channel);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use iptv_guide::{EpgSchedule, playback::SourceAuthority};
    use iptv_presentation::browse_playback::BrowsePlayback;
    use iptv_providers::{
        SecretUrl,
        model::{M3uSourceConfig, SourceConfig},
    };
    use iptv_settings::Value;

    use crate::root::guide::{GuideCommand, GuideHooks, GuideStore};
    use crate::root::shared::{SharedCommand, SharedStore};
    use crate::wiring::{device, runtime_owner, settings_offer};
    use iptv_presentation::lists::{ALL, ChannelList, ListView};
    use iptv_presentation::settings::screen::Offer;
    use std::rc::Rc;

    fn with_browse(
        enabled: bool,
        delay: i64,
        check: impl FnOnce(Owner, GuideStore, SharedStore, &dyn Fn(FormFactor, bool, bool)),
    ) {
        let mut settings = Settings::new();
        settings
            .set("guide.autoplay", Value::Bool(enabled))
            .unwrap();
        settings
            .set("guide.switch_delay", Value::ms(delay))
            .unwrap();
        settings
            .set("guide.fullscreen_timeout", Value::secs(5))
            .unwrap();
        settings
            .set("guide.after_choosing", Value::choice("stay"))
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.json"), settings.to_json_string()).unwrap();
        let runtime = Rc::new(runtime_owner::new_runtime(dir.path().to_owned()));
        runtime.load_settings();
        let ns = nsh_core::element::Runtime::default();
        let _entered = ns.enter();
        let clock = crate::host::manual_test_clock();
        let _clock = clock.enter();
        runtime_owner::with_runtime(runtime, || {
            let (ui, (guide, shared, report)) = nsh_core::element::create_root(|| {
                let guide = GuideStore::new(
                    Rc::new(ChannelList::new(ALL, vec![0, 1])),
                    GuideHooks::default(),
                );
                let shared = SharedStore::new();
                crate::stores::window::FixtureStores::default()
                    .with(guide)
                    .with(shared)
                    .provide();
                (guide, shared, device::test_reporter())
            });
            check(ui, guide, shared, &report);
            ui.dispose();
        });
    }

    #[test]
    fn connected_input_updates_offers_and_cancels_or_arms_the_same_preview() {
        with_browse(true, 750, |ui, guide, shared, report| {
            shared.apply(SharedCommand::SetLibraryCatalogShown(true));
            let target = capture(&catalog(7, "first", false), 0, Some(7), Surface::Guide).unwrap();
            let focused = target.clone();
            report(FormFactor::Phone, false, false);
            // Finish the owner update before observing the two effects.
            let offers = ui.run(|| {
                effect(move || sync(ui, Some(focused.clone())));
                let offers = signal(None);
                effect(move || {
                    let device = iptv_presentation::capabilities::Device {
                        host: device::host(),
                        window: iptv_presentation::layout::Class::Compact,
                    };
                    offers.set(Some(
                        ["guide.autoplay", "guide.switch_delay"]
                            .map(|key| settings_offer::offer(device, key)),
                    ));
                });
                offers
            });
            for form in [FormFactor::Phone, FormFactor::Tablet] {
                for (keyboard, dpad, eligible) in [
                    (false, false, false),
                    (true, false, true),
                    (false, false, false),
                    (false, true, true),
                    (true, true, true),
                    (false, false, false),
                ] {
                    report(form, keyboard, dpad);
                    let row = if eligible {
                        Offer::Active
                    } else {
                        Offer::Hidden
                    };
                    assert_eq!(switch_delay_ms(ui), 750);
                    let mut state = guide.browse_playback_untracked();
                    assert_eq!(state.tick(749), None);
                    assert_eq!(
                        (offers.get(), state.tick(750)),
                        (
                            Some([row; 2]),
                            eligible.then(|| Effect::Tune {
                                target: target.clone(),
                                fullscreen: false,
                                chosen: false,
                            })
                        ),
                        "{form:?} {keyboard} {dpad}"
                    );
                }
            }
        });
    }

    #[test]
    fn surfaces_keep_device_timeouts_and_share_the_sports_delay() {
        for (enabled, delay) in [(false, 0), (true, 750)] {
            with_browse(enabled, delay, |ui, _, _, report| {
                for (form, stays, timeout) in [
                    (FormFactor::Phone, false, 0),
                    (FormFactor::Tablet, false, 0),
                    (FormFactor::Desktop, true, 0),
                    (FormFactor::Tv, true, 5000),
                ] {
                    report(
                        form,
                        matches!(form, FormFactor::Phone | FormFactor::Tablet),
                        false,
                    );
                    assert_eq!(switch_delay_ms(ui), delay as u64);
                    for surface in [
                        None,
                        Some(Surface::Guide),
                        Some(Surface::Overlay),
                        Some(Surface::List),
                        Some(Surface::Player),
                    ] {
                        let player = surface == Some(Surface::Player);
                        let p = policy(ui, surface);
                        assert_eq!(
                            p,
                            Policy {
                                autoplay: enabled && !player,
                                delay_ms: switch_delay_ms(ui),
                                fullscreen_ms: if player { 0 } else { timeout },
                                stay: stays || player || surface == Some(Surface::Guide),
                            },
                            "{form:?} {surface:?}"
                        );
                    }
                }
            });
        }
    }

    #[test]
    fn replacing_a_chosen_source_starts_a_fresh_preview_delay() {
        with_browse(true, 750, |ui, guide, shared, report| {
            report(FormFactor::Desktop, false, false);
            shared.apply(SharedCommand::SetLibraryCatalogShown(true));
            let target = |incarnation| {
                capture(&catalog(7, incarnation, false), 0, Some(7), Surface::Guide).unwrap()
            };
            let original = target("first");
            let replacement = target("replacement");
            assert_eq!(original.channel.key, replacement.channel.key);
            sync(ui, Some(original));
            guide.command(GuideCommand::BrowseSelect(0));
            assert_eq!(guide.browse_deadline_untracked(), Some(750));
            let clock = nsh_core::time::current();
            clock.advance_to(clock.now() + Duration::from_millis(749));
            sync(ui, Some(replacement.clone()));
            assert_eq!(guide.browse_tick(750), None);
            assert_eq!(guide.browse_tick(1498), None);
            assert_eq!(
                guide.browse_tick(1499),
                Some(Effect::Tune {
                    target: replacement,
                    fullscreen: false,
                    chosen: false,
                })
            );
            assert_eq!(guide.browse_tick(1500), None);
        });
    }

    #[test]
    fn placeholder_game_and_held_previews_wait_for_an_eligible_channel() {
        use crate::stores::guide::GameGuide;
        use iptv_core::sports::{Event, EventKey, EventStatus, LeagueKey};
        with_browse(true, 0, |ui, guide, shared, report| {
            report(FormFactor::Tablet, true, false);
            let schedule = Rc::new(catalog(7, "first", false));
            let first = capture(&*schedule, 0, Some(7), Surface::Guide).unwrap();
            let second = capture(&*schedule, 1, Some(7), Surface::Guide).unwrap();
            let preview = |target| policy_for(ui, target).autoplay;
            assert!(!preview(Some(&first)), "placeholder");
            shared.apply(SharedCommand::SetLibraryCatalogShown(true));
            assert!(preview(Some(&first)));
            let replace = |game_guide| {
                let list = Rc::new(ChannelList::new(ALL, vec![0, 1]));
                guide.command(GuideCommand::ReplaceList {
                    view: ListView::new(schedule.clone(), list.clone()),
                    list,
                    game_guide,
                    entry: ALL,
                    owed: false,
                    keep_scroll: false,
                    row: Some(0),
                });
            };
            replace(Some(Rc::new(GameGuide {
                event: Event {
                    key: EventKey("generated".into()),
                    league: LeagueKey("fixture".into()),
                    participants: vec![],
                    interval: None,
                    status: EventStatus::Live,
                    scores: None,
                },
                title: "Generated".into(),
                at: 1_800_000_000,
                notice: None,
                options: vec![],
            })));
            assert!(!preview(Some(&first)), "game guide");
            replace(None);
            assert!(preview(Some(&first)));
            guide.command(GuideCommand::HoldAutoplay(Some(first.channel.key.clone())));
            assert!(!preview(Some(&first)));
            assert!(!preview(None));
            report(FormFactor::Tablet, false, false);
            report(FormFactor::Tablet, true, false);
            assert!(!preview(Some(&first)), "return to held channel");
            sync(ui, Some(second.clone()));
            assert_eq!(guide.autoplay_held(), None);
            assert_eq!(
                guide.browse_tick(0),
                Some(Effect::Tune {
                    target: second,
                    fullscreen: false,
                    chosen: false
                })
            );
            assert!(preview(Some(&first)));
        });
    }

    pub(crate) fn catalog(id: i64, incarnation: &str, reverse: bool) -> EpgSchedule {
        let parsed = iptv_providers::m3u::parse_m3u(concat!(
            "#EXTM3U\n",
            "#EXTINF:-1,One\nhttps://example.test/one.ts\n",
            "#EXTINF:-1,Two\nhttps://example.test/two.ts\n",
        ));
        let mut channels = parsed.channels.items;
        if reverse {
            channels.reverse();
        }
        EpgSchedule::from_catalog(
            &parsed.groups,
            &channels,
            iptv_epg::GuideStore::new(),
            1_800_000_000,
        )
        .with_source_authority(Some(std::sync::Arc::new(SourceAuthority::new(
            id,
            incarnation.into(),
            SourceConfig::M3u(M3uSourceConfig {
                location: SecretUrl::new("https://example.test/generated.m3u"),
                user_agent: None,
                referrer: None,
                origin: None,
            }),
        ))))
    }

    #[test]
    fn delayed_choice_cannot_transfer_to_a_reused_playlist_id() {
        let before = catalog(7, "first", false);
        let after = catalog(7, "replacement", false);
        let policy = Policy {
            delay_ms: 100,
            ..Default::default()
        };
        for surface in [
            Surface::Guide,
            Surface::Overlay,
            Surface::List,
            Surface::Player,
        ] {
            let mut state = BrowsePlayback::default();
            let original = capture(&before, 0, Some(7), surface).unwrap();
            let replacement = capture(&after, 0, Some(7), surface).unwrap();
            assert_eq!(original.channel.key, replacement.channel.key);
            assert_eq!(resolve_live(&after, &original.channel), None);
            state.focus(Some(original), policy, 0);
            state.select(0);
            state.focus(Some(replacement), policy, 99);
            assert_eq!(state.tick(100), None, "{surface:?}");
        }
    }

    #[test]
    fn combined_guide_checks_the_owning_playlist_even_with_no_library_filter() {
        use iptv_guide::combined::{CombinedSchedule, SourceSchedule};
        let combined = |second| {
            let sources = [(7, "first"), (8, second)]
                .into_iter()
                .map(|(id, incarnation)| SourceSchedule {
                    id,
                    name: format!("Generated {id}"),
                    schedule: std::rc::Rc::new(catalog(id, incarnation, false)),
                })
                .collect();
            CombinedSchedule::new(sources, 1_800_000_000)
        };
        let before = combined("second");
        let after = combined("replacement");
        let first = capture(&before, 0, None, Surface::List).unwrap();
        let second = capture(&before, 2, None, Surface::List).unwrap();
        assert_eq!(second.channel.identity.as_ref().unwrap().source, 8);
        assert_eq!(resolve_live(&after, &first.channel), Some(0));
        assert_eq!(resolve_live(&after, &second.channel), None);
    }

    #[test]
    fn only_the_latest_zap_survives_reordering_without_a_library_filter() {
        let before = catalog(7, "first", false);
        let after = catalog(7, "first", true);
        let policy = Policy {
            delay_ms: 100,
            stay: true,
            ..Default::default()
        };
        let mut state = BrowsePlayback::default();
        state.focus(capture(&before, 0, None, Surface::Player), policy, 0);
        state.select(0);
        let target = capture(&before, 1, None, Surface::Player).unwrap();
        state.focus(Some(target.clone()), policy, 50);
        state.select(50);
        assert_eq!(resolve_live(&after, &target.channel), Some(0));
        state.focus(capture(&after, 0, None, Surface::Player), policy, 99);
        assert_eq!(state.tick(100), None);
        assert_eq!(
            state.tick(150),
            Some(Effect::Tune {
                target,
                fullscreen: false,
                chosen: true
            })
        );
        assert_eq!(state.tick(151), None);
    }

    #[test]
    fn the_stay_choice_and_the_full_screen_timeout_follow_the_device() {
        let mut s = Settings::new();
        s.set("guide.after_choosing", Value::choice("stay"))
            .unwrap();
        s.set("guide.fullscreen_timeout", Value::secs(5)).unwrap();
        for (form, stays, timeout) in [
            (FormFactor::Phone, false, 0),
            (FormFactor::Tablet, false, 0),
            (FormFactor::Desktop, true, 0),
            (FormFactor::Tv, true, 5_000),
        ] {
            assert_eq!(stays_after_choosing(&s, form), stays, "{form:?}");
            assert_eq!(fullscreen_timeout_ms(&s, form), timeout, "{form:?}");
        }
        // The default goes full screen everywhere.
        let s = Settings::new();
        assert!(!stays_after_choosing(&s, FormFactor::Tv));
        assert!(!stays_after_choosing(&s, FormFactor::Desktop));
    }
}
