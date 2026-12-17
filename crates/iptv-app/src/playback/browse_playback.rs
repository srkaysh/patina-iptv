//! Adapter for presentation's cancelable live-preview policy.
use crate::kit::tune_ticket::TuneGroup;
use crate::root::live_tune::{BrowseReport, on_browse};
use crate::{Playback, ViewMode};
use iptv_core::guide::{Airing, Schedule};
use iptv_guide::combined::{capture_live, resolve_live};
use iptv_nav::Context;
use iptv_presentation::browse_playback::{Effect, Policy, Surface, Target};
use iptv_presentation::channel_list::ListPane;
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

/// Sports hub choices share the Guide delay, even when autoplay is off.
pub(crate) fn switch_delay_ms(owner: Owner) -> u64 {
    let settings = crate::wiring::settings_wiring::read(owner);
    iptv_presentation::browse_playback::switch_delay_ms(&settings)
}

/// Holds guide autoplay on the focused channel until the viewer moves to
/// another one: the main window closed while recordings run (nothing may
/// start playing in the hidden window, nor when it shows again), or a
/// right-click or long press moved the focus to open a menu (`menu_view`).
pub fn hold(ui: nsh_core::prelude::Owner) {
    let focused = untracked(|| current(ui)).map(|t| t.channel.key);
    crate::root::guide::command(ui, crate::root::guide::GuideCommand::HoldAutoplay(focused));
}

/// Autoplay stays off while held on `target`. Moving to
/// another target releases the hold. Autoplay also waits for the stored
/// library: the placeholder guide shown until the startup read returns
/// has no streams, and tuning it would skip "Play the last channel on
/// start" (#453).
fn policy_for(ui: nsh_core::prelude::Owner, target: Option<&Target>) -> Policy {
    let settings = crate::wiring::settings_wiring::read(ui);
    let mut p = Policy::for_surface(
        &settings,
        crate::wiring::device::host(),
        target.map(|t| t.surface),
    );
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
    if let Some(channel) = selected {
        // Never redirect an explicit choice to an unrelated focus or pending zap.
        if target.as_ref().and_then(resolve) != Some(channel) {
            return;
        }
        on_browse(ui, BrowseReport::Chose(Some(channel)));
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
            on_browse(ui, BrowseReport::Chose(channel));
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
                    crate::playback::tune_entry::tune_channel(ui, channel, Playback::Live, group);
                    crate::root::guide::command(
                        ui,
                        crate::root::guide::GuideCommand::SetBrowsePlayback(state),
                    );
                } else {
                    // Zapping back to the current channel skips admission.
                    // Only the committed target can consume its parked resume.
                    on_browse(ui, BrowseReport::ReturnedToCurrent);
                }
                if target.surface == Surface::Player {
                    cancel_pending_zap();
                    crate::guide::lists::show_channel(ui, channel);
                    let list = crate::root::guide::list_rc_untracked(ui);
                    crate::root::channels_list::follow(ui, channel, &list);
                    crate::root::panels::present_started(
                        ui,
                        crate::root::panels::Started::Switch { touched },
                    );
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
                on_browse(ui, BrowseReport::ReturnedToCurrent);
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
    crate::root::player::surface_play_untracked(owner).plays_live(channel)
}

fn full(ui: nsh_core::prelude::Owner) {
    if crate::root::channels_list::is_open(ui) {
        crate::root::channels_list::close(ui);
    }
    crate::root::panels::present_started(ui, crate::root::panels::Started::Watch);
}
fn arm(ui: nsh_core::prelude::Owner) {
    if let Some(at) = crate::root::guide::browse_deadline_untracked(ui) {
        let cancel_ticket = crate::root::live_tune::switch_delay_ticket(ui)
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
                    if let Some(ticket) = cancel_ticket
                        && !crate::root::guide::browse_playback_untracked(ui).tune_pending()
                    {
                        on_browse(ui, BrowseReport::SwitchDelayCancelled { ticket });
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
        let playing_live_key = live_key(crate::root::player::surface_channel_mode(ui));
        untracked(|| {
            crate::root::guide::command(
                ui,
                crate::root::guide::GuideCommand::BrowseFocus {
                    target,
                    policy: p,
                    now_ms: crate::root::shared::now_ms(ui),
                    playing_live_key,
                },
            );
            arm(ui);
        });
    });
}

/// The key of the channel playing live on the surface: the preview the
/// browse timer counts as already tuned. A catch-up or nothing has none.
fn live_key(play: crate::SurfacePlay) -> Option<String> {
    play.channel()
        .filter(|_| play.playback() == Playback::Live)
        .and_then(|c| crate::wiring::runtime_owner::schedule().channel_key(c))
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
mod policy_tests {
    use super::tests::catalog;
    use super::*;
    use crate::root::guide::{GuideCommand, GuideHooks, GuideStore};
    use crate::root::shared::{SharedCommand, SharedStore};
    use crate::wiring::{device, runtime_owner, settings_offer};
    use iptv_core::capabilities::FormFactor;
    use iptv_presentation::lists::{ALL, ChannelList, ListView};
    use iptv_presentation::settings::screen::Offer;
    use iptv_settings::{Settings, Value};
    use std::rc::Rc;

    fn with_browse(
        delay: i64,
        check: impl FnOnce(Owner, GuideStore, SharedStore, &dyn Fn(FormFactor, bool, bool)),
    ) {
        let mut settings = Settings::new();
        settings.set("guide.autoplay", Value::Bool(true)).unwrap();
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
        with_browse(750, |ui, guide, shared, report| {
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
    fn sports_and_explicit_choices_share_the_delay_even_when_autoplay_is_hidden() {
        for delay in [0, 750] {
            with_browse(delay, |ui, guide, shared, report| {
                report(FormFactor::Phone, false, false);
                shared.apply(SharedCommand::SetLibraryCatalogShown(true));
                let target =
                    capture(&catalog(7, "first", false), 0, Some(7), Surface::Overlay).unwrap();
                sync(ui, Some(target.clone()));
                assert_eq!(guide.browse_deadline_untracked(), None);
                guide.command(GuideCommand::BrowseSelect(0));
                let sports_delay = switch_delay_ms(ui);
                assert_eq!(sports_delay, delay as u64);
                assert_eq!(guide.browse_deadline_untracked(), Some(sports_delay));
                assert_eq!(
                    guide.browse_tick(sports_delay),
                    Some(Effect::Tune {
                        target,
                        fullscreen: true,
                        chosen: true,
                    })
                );
            });
        }
    }

    #[test]
    fn replacing_a_chosen_source_starts_a_fresh_preview_delay() {
        with_browse(750, |ui, guide, shared, report| {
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
        with_browse(0, |ui, guide, shared, report| {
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
}

#[cfg(test)]
mod classification_tests {
    use super::*;

    #[test]
    fn playing_live_checks_channel_and_live_mode_untracked() {
        use std::cell::Cell;
        use std::rc::Rc;

        use nsh_core::element::{Runtime, create_root};

        use crate::stores::player::PlayerCommand;
        use crate::stores::window::FixtureStores;

        let rt = Runtime::default();
        let _entered = rt.enter();
        let (owner, ()) = create_root(|| {
            let ui = Owner::current();
            let (player, _) = crate::root::player::build_player_store();
            FixtureStores::default().with(player).provide();

            assert!(!playing_live(ui, 3));

            player.command(PlayerCommand::SetPlaying(Some(3)));
            player.command(PlayerCommand::SetPlayback(Playback::Live));
            assert!(playing_live(ui, 3));
            assert!(!playing_live(ui, 4));

            player.command(PlayerCommand::SetPlayback(Playback::CatchUp {
                start: 60,
                offset: 5,
                window: None,
            }));
            assert!(!playing_live(ui, 3));

            player.command(PlayerCommand::SetPlayback(Playback::Live));
            player.command(PlayerCommand::SetPlaying(None));
            assert!(!playing_live(ui, 3));

            player.command(PlayerCommand::SetPlaying(Some(3)));
            let runs = Rc::new(Cell::new(0usize));
            let runs_fx = Rc::clone(&runs);
            let probe = computed(move || {
                runs_fx.set(runs_fx.get() + 1);
                playing_live(ui, 3)
            });
            assert!(probe.get());
            assert_eq!(runs.get(), 1);
            player.command(PlayerCommand::SetPlayback(Playback::CatchUp {
                start: 60,
                offset: 5,
                window: None,
            }));
            let _ = probe.get();
            player.command(PlayerCommand::SetPlaying(None));
            let _ = probe.get();
            assert_eq!(runs.get(), 1, "playing_live must read state untracked");
        });
        owner.dispose();
    }
}

#[cfg(test)]
mod live_key_tests {
    use super::*;
    use crate::root::player::PlayerCommand;
    use crate::stores::fakes::playback_controllers_tests::with_fixture;

    /// The browse timer counts only a channel playing live as the tuned
    /// preview: a catch-up of the same channel, or nothing, is not. No
    /// clock, timer or file: each test owns its fixture (`docs/test-stability.md`).
    #[test]
    fn only_a_channel_playing_live_is_the_tuned_preview() {
        with_fixture(|fx| {
            let ui = fx.owner;
            let key = crate::wiring::runtime_owner::schedule()
                .channel_key(1)
                .expect("a generated channel key");
            let here = || live_key(crate::root::player::surface_channel_mode(ui));
            assert_eq!(here(), None, "nothing plays");

            crate::root::player::command(ui, PlayerCommand::SetPlaying(Some(1)));
            assert_eq!(here(), Some(key), "live");

            crate::root::player::command(
                ui,
                PlayerCommand::SetPlayback(Playback::CatchUp {
                    start: 600,
                    offset: 0,
                    window: None,
                }),
            );
            assert_eq!(here(), None, "the same channel in catch-up");
            fx.dispose();
        });
    }
}
