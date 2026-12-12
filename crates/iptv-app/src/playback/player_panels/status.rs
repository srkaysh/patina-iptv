//! Waiting and error states over the video (`player.rs`'s health): a
//! small pill while loading, buffering or reconnecting; a card with Try
//! again once retries stopped (OK retries too). Compact in the guide's
//! preview.

use nsh_core::prelude::*;

use super::{PANEL_ALPHA, WHITE};
use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::{OSD_BADGE, OSD_TEXT, OSD_TITLE};
use crate::kit::i18n::{tr, trf};
use crate::kit::playback_words::{failure_message, waiting_text};
use crate::stores::panels::{MainHealthFact, PanelsStore};
use crate::theme::{FOCUS_ALPHA, RADIUS, RADIUS_LARGE, TEXT_SECONDARY_ALPHA};
use crate::{Playback, ViewMode, tint};

/// What the status layer shows over the video.
#[derive(Clone, Debug, PartialEq)]
enum Status {
    Hidden,
    Waiting(String),
    Failed {
        title: String,
        message: String,
        detail: String,
        allow_downgrade: bool,
        try_channel: Option<String>,
    },
    /// A replayed program reached its end.
    Over {
        fixture_replay: bool,
    },
}

fn status_of(store: PanelsStore) -> Status {
    let hooks = store.hooks();
    let protect = hooks.score_privacy.clone();
    let channel = (hooks.playing_channel)();
    let demand = (hooks.on_demand_active)();
    if (hooks.mode)() == ViewMode::Overlay {
        return Status::Hidden; // the guide covers the video
    }
    if (hooks.multiview_open)() {
        return Status::Hidden; // each tile shows its own
    }
    let detail_text = |detail: &str| match detail {
        "no stream" => tr("no stream").to_owned(),
        "no channel" => tr("no channel").to_owned(),
        "no account" => tr("no account").to_owned(),
        _ => detail.to_owned(),
    };
    let catch_up = matches!((hooks.playback_kind)(), Playback::CatchUp { .. });
    let health = (hooks.main_health_status)();
    let startup_channel = match &health {
        MainHealthFact::Waiting {
            startup_channel, ..
        }
        | MainHealthFact::Failed {
            startup_channel, ..
        } => startup_channel.as_ref(),
        _ => None,
    };
    if channel.is_none() && startup_channel.is_none() && !demand {
        return Status::Hidden;
    }
    match health {
        MainHealthFact::Hidden => Status::Hidden,
        MainHealthFact::Over => Status::Over {
            fixture_replay: (hooks.replay_labels)()
                .is_some_and(|replay| replay.fixture_replay.is_some()),
        },
        MainHealthFact::Waiting {
            reason,
            startup_channel,
        } => {
            let waiting = waiting_text(&reason);
            Status::Waiting(match startup_channel {
                Some(name) => {
                    let name = crate::kit::listing_labels::channel_with_score_privacy(
                        &name,
                        None,
                        protect(),
                    );
                    format!("{name} · {waiting}")
                }
                None => waiting,
            })
        }
        MainHealthFact::Failed {
            kind,
            detail,
            attempts,
            retrying,
            account_limit,
            try_channel,
            startup_channel,
        } => {
            let emby_message = match detail.as_str() {
                "Emby sign-in expired. Edit the source and enter your password again." => Some(tr(
                    "Emby sign-in expired. Edit the source and enter your password again.",
                )),
                "Cannot reach the Emby server. Check the connection and try again." => Some(tr(
                    "Cannot reach the Emby server. Check the connection and try again.",
                )),
                _ => None,
            };
            Status::Failed {
                title: trf(
                    "Can't play {name}",
                    &[(
                        "name",
                        (hooks.on_demand_title)()
                            .or(startup_channel)
                            .unwrap_or_else(|| {
                                let ch = channel.unwrap_or(0);
                                crate::kit::listing_labels::channel_with_score_privacy(
                                    &(hooks.channel_name)(ch),
                                    None,
                                    protect(),
                                )
                            })
                            .as_str()
                            .into(),
                    )],
                ),
                message: emby_message
                    .map(str::to_owned)
                    .unwrap_or_else(|| failure_message(&kind, catch_up, account_limit)),
                detail: match (attempts, retrying) {
                    _ if emby_message.is_some() => String::new(),
                    (_, true) => trf(
                        "{detail} · still trying",
                        &[("detail", detail_text(&detail).as_str().into())],
                    ),
                    (0, false) => detail_text(&detail),
                    (n, false) => trf(
                        "{count, plural, one {{detail} · tried # time} \
                     other {{detail} · tried # times}}",
                        &[
                            ("detail", detail_text(&detail).as_str().into()),
                            ("count", n.into()),
                        ],
                    ),
                },
                allow_downgrade: kind == iptv_core::playback::ErrorKind::HttpsDowngrade,
                try_channel,
            }
        }
    }
}

/// The status over the video, in the player's rectangle.
pub fn status(
    store: PanelsStore,
    kit: Kit,
    touch: TouchHook,
    cast_ended: impl Fn() -> bool + 'static,
    cast_inset: impl Fn() -> f32 + Copy + 'static,
) -> impl IntoElement {
    let hooks = store.hooks();
    let status = computed(move || status_of(store));
    let cast_mode = hooks.mode.clone();
    let cast_visible = move || cast_mode() != ViewMode::Overlay && cast_ended();
    let mode = hooks.mode.clone();
    let compact = move || mode() == ViewMode::Guide;
    let panel = move || kit.with_theme(|t| tint(t.background.panel, PANEL_ALPHA));
    let compact_size = compact.clone();
    let size = move |full: f32| px(if compact_size() { full * 0.6 } else { full });
    let waiting = move || matches!(status.get(), Status::Waiting(_));
    let card = move || matches!(status.get(), Status::Failed { .. } | Status::Over { .. });
    let secondary = move || tint(WHITE, TEXT_SECONDARY_ALPHA);
    let any_overlay_retry = hooks.any_overlay_open.clone();
    let play_bar_captures = hooks.play_bar_captures.clone();
    let retry_active =
        move || !any_overlay_retry() && !play_bar_captures() && !store.captures_input();
    let keys_shown = hooks.keys_shown.clone();
    let retry_active_keys = retry_active.clone();
    let retry_keys = move || keys_shown() && retry_active_keys();
    let any_overlay_hidden = hooks.any_overlay_open.clone();
    let rect_x = hooks.video_rect.clone();
    let rect_y = hooks.video_rect.clone();
    let rect_w = hooks.video_rect.clone();
    let rect_h = hooks.video_rect.clone();
    let on_demand_full = hooks.on_demand_active.clone();
    let on_demand_title = hooks.on_demand_active.clone();
    let on_demand_msg = hooks.on_demand_active.clone();
    let on_demand_btn = hooks.on_demand_active.clone();
    let on_demand_press = hooks.on_demand_active.clone();
    let toggle_pause = hooks.toggle_pause.clone();
    let retry_playback = hooks.retry_playback.clone();
    let size_waiting = size.clone();
    let size_cast = size.clone();
    let cast_compact = compact.clone();
    let size_card = size;
    view()
        .accessibility_elements_hidden(move || any_overlay_hidden())
        .absolute()
        .left(move || px(rect_x().0))
        .top(move || px(rect_y().1))
        .w(move || px(rect_w().2))
        .h(move || px(rect_h().3))
        .items_center()
        .justify_center()
        .pointer_events(PointerEvents::BoxNone)
        .child(when(cast_visible, move || {
            let size_text = size_cast.clone();
            let compact = cast_compact.clone();
            announce_for_accessibility(tr("Casting ended."));
            text(|| tr("Casting ended."))
                .test_id("cast-ended-status")
                .absolute()
                .left(px(12.0))
                .bottom(move || px(if compact() { 8.0 } else { cast_inset() }))
                .max_w(percentage(90.0))
                .px(size_cast(14.0))
                .py(size_cast(8.0))
                .rounded(px(RADIUS_LARGE))
                .bg(panel)
                .text_size(move || size_text(OSD_TEXT))
                .text_color(rgb(WHITE))
                .pointer_events(PointerEvents::None)
        }))
        .child(when(waiting, move || {
            let size_px = size_waiting.clone();
            let size_py = size_waiting.clone();
            let size_text = size_waiting.clone();
            text(move || match status.get() {
                Status::Waiting(t) => t,
                _ => String::new(),
            })
            .px(size_px(18.0))
            .py(size_py(8.0))
            .rounded(px(RADIUS_LARGE))
            .bg(panel)
            .text_size(move || size_text(OSD_TEXT))
            .text_color(rgb(WHITE))
            // Taps go through to the video (the play bar).
            .pointer_events(PointerEvents::None)
        }))
        .child(when(card, move || {
            let failed = move || matches!(status.get(), Status::Failed { .. });
            let on_demand_full = on_demand_full.clone();
            let compact = compact.clone();
            let full = move || (failed() || on_demand_full()) && !compact();
            let on_demand_title = on_demand_title.clone();
            let on_demand_msg = on_demand_msg.clone();
            let on_demand_btn = on_demand_btn.clone();
            let on_demand_press = on_demand_press.clone();
            let retry_keys = retry_keys.clone();
            let retry_active = retry_active.clone();
            let toggle_pause = toggle_pause.clone();
            let retry_playback = retry_playback.clone();
            let size_gap = size_card.clone();
            let size_px = size_card.clone();
            let size_py = size_card.clone();
            let size_title = size_card.clone();
            let size_msg = size_card.clone();
            view()
                .items_center()
                .gap(size_gap(10.0))
                .px(size_px(28.0))
                .py(size_py(20.0))
                .rounded(px(RADIUS_LARGE))
                .bg(panel)
                .pointer_events(PointerEvents::Auto)
                .child(
                    text(move || match status.get() {
                        Status::Failed { title, .. } => title,
                        Status::Over {
                            fixture_replay: true,
                        } => tr("The replay has ended").into(),
                        _ if on_demand_title() => tr("Playback finished").into(),
                        _ => tr("The program has ended").to_owned(),
                    })
                    .text_size(move || size_title(OSD_TITLE))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(WHITE)),
                )
                .child(
                    text(move || match status.get() {
                        Status::Failed { message, .. } => message,
                        Status::Over {
                            fixture_replay: true,
                        } => String::new(),
                        _ if on_demand_msg() => String::new(),
                        _ => tr("Next (⏭) returns to live.").to_owned(),
                    })
                    .text_size(move || size_msg(OSD_TEXT))
                    .text_color(secondary()),
                )
                .child(when(full.clone(), move || {
                    text(move || match status.get() {
                        Status::Failed { detail, .. } => detail,
                        _ => String::new(),
                    })
                    .text_size(px(OSD_BADGE))
                    .text_color(secondary())
                }))
                .child(when(full, move || {
                    let on_demand_btn = on_demand_btn.clone();
                    let on_demand_press = on_demand_press.clone();
                    let retry_keys_label = retry_keys.clone();
                    let retry_keys_state = retry_keys.clone();
                    let retry_active_bg = retry_active.clone();
                    let retry_active_border = retry_active.clone();
                    let toggle_pause = toggle_pause.clone();
                    let retry_playback = retry_playback.clone();
                    let allow_downgrade = move || {
                        matches!(
                            status.get(),
                            Status::Failed {
                                allow_downgrade: true,
                                ..
                            }
                        )
                    };
                    text(move || {
                        if on_demand_btn() && !failed() {
                            tr("Play again").to_owned()
                        } else if allow_downgrade() {
                            if retry_keys_label() {
                                tr("OK  Allow HTTPS to HTTP redirects").to_owned()
                            } else {
                                tr("Allow HTTPS to HTTP redirects").to_owned()
                            }
                        } else if let Status::Failed {
                            try_channel: Some(channel),
                            ..
                        } = status.get()
                        {
                            trf("Try {channel}", &[("channel", channel.as_str().into())])
                        } else if retry_keys_label() {
                            tr("OK  Try again").to_owned()
                        } else {
                            tr("Try again").to_owned()
                        }
                    })
                    .test_id("player-retry")
                    .role(AccessibilityRole::Button)
                    .accessibility_state(move || AccessibilityState {
                        selected: retry_keys_state(),
                        ..Default::default()
                    })
                    .mt(px(6.0))
                    .px(px(20.0))
                    .py(px(8.0))
                    .rounded(px(RADIUS))
                    .text_size(px(OSD_TEXT))
                    .text_color(rgb(WHITE))
                    .bg(move || {
                        kit.with_theme(|t| {
                            tint(
                                t.accent.main,
                                if retry_active_bg() {
                                    FOCUS_ALPHA
                                } else {
                                    crate::theme::RESTING_ALPHA
                                },
                            )
                        })
                    })
                    .border(px(2.0))
                    .border_color(move || {
                        kit.with_theme(|t| {
                            tint(t.accent.light, if retry_active_border() { 255 } else { 0 })
                        })
                    })
                    .on_press(move || {
                        touch.notify();
                        if on_demand_press() && !failed() {
                            toggle_pause();
                        } else {
                            retry_playback();
                        }
                    })
                }))
        }))
}
