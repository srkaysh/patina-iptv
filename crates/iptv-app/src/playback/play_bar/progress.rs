//! The play bar's interactive timeline (`line`) with start/end times for
//! catch-up and on-demand playback (press or drag seeks, `seek.rs`).

use crate::playback::archive_playback::PlaybackSchedule;
use iptv_presentation::play_bar::Control;
use nsh_core::platform::Idiom;
use nsh_core::prelude::*;
use nsh_core::{TouchEvent, TouchPhase};

use crate::PlayingKind;
use crate::kit::clock::hms;
use crate::kit::facts::Kit;
use crate::kit::i18n::tr;
use crate::stores::play_bar::{PlayBarCommand, PlayBarStore};
use crate::theme::{RADIUS, RESTING_ALPHA, TEXT_SECONDARY_ALPHA};
use crate::wiring::schedule_clock::clock;
use crate::{Playback, tint};

const WHITE: u32 = 0xFFFFFF;
pub(super) const TIMELINE_HEIGHT: f32 = 20.0;

/// The program shown on the bar: the pending zap target when a channel switch
/// is waiting to tune, otherwise the currently playing live or replayed program.
pub(super) fn program(store: PlayBarStore) -> (usize, iptv_core::guide::Program) {
    let hooks = store.hooks();
    (hooks.guide_data)();
    let catalog = (hooks.catalog)();
    if (hooks.playback_kind)() == Playback::Live
        && let Some(channel) = (hooks.pending_channel)()
    {
        return (channel, catalog.program_at(channel, (hooks.focus_now)()));
    }
    let channel = (hooks.playing_channel)().unwrap_or(0);
    let program = (hooks.playback_kind)().program(&*catalog, channel, || (hooks.focus_now)());
    (channel, program)
}

/// The progress line with its times; in catch-up a press or a drag on it
/// seeks.
pub(super) fn line(store: PlayBarStore, kit: Kit) -> impl IntoElement {
    let hooks = store.hooks();
    let width = signal(0.0_f32);
    let playing_kind = hooks.playing_kind.clone();
    let on_demand_seekable = hooks.on_demand_seekable.clone();
    let catch_up = move || playing_kind() == PlayingKind::CatchUp || on_demand_seekable();
    let seek_elapsed_frac = hooks.seek_elapsed.clone();
    let focus_now_frac = hooks.focus_now.clone();
    let fraction = move || match seek_elapsed_frac() {
        Some((at, length)) => {
            if length > 0 {
                at as f32 / length as f32
            } else {
                0.0
            }
        }
        None => {
            let (_, p) = program(store);
            p.progress(focus_now_frac())
        }
    };
    let seek_elapsed_ends = hooks.seek_elapsed.clone();
    let ends = move || match seek_elapsed_ends() {
        Some((at, length)) => (
            hms(at),
            if length > 0 {
                hms(length)
            } else {
                "–:––".into()
            },
        ),
        None => {
            let (_, p) = program(store);
            (clock(p.start), clock(p.end))
        }
    };
    let seek_span = hooks.seek_span.clone();
    let seek_to = hooks.seek_to.clone();
    let seek = move |e: &TouchEvent| {
        let Some(p) = e.points.iter().find(|p| p.changed) else {
            return;
        };
        let Some((length, limit)) = seek_span() else {
            return;
        };
        let target = seek_target(p.location.x.0, width.get_untracked(), length, limit);
        let done = matches!(e.phase, TouchPhase::End);
        if !matches!(e.phase, TouchPhase::Cancel) {
            seek_to(target, done);
        }
        store.command(PlayBarCommand::Used);
    };
    let accent = move || kit.with_theme(|t| rgb(t.accent.light));
    let time = move |s: Box<dyn Fn() -> String>| {
        text(s)
            .w(px(64.0))
            .number_of_lines(1)
            .text_center()
            .text_size(px(12.0))
            .text_color(tint(WHITE, TEXT_SECONDARY_ALPHA))
    };
    let touch_slop = if matches!(idiom(), Idiom::Desktop | Idiom::Tv) {
        0.0
    } else {
        8.0
    };
    let ends_start = ends.clone();
    let ends_label = ends.clone();
    let ends_end = ends;
    let fraction_w = fraction.clone();
    let fraction_left = fraction;
    let catch_up_dot = catch_up.clone();
    let catch_up_disabled = catch_up;
    let seek_timeline = hooks.seek_timeline.clone();
    view()
        .test_id("play-bar-time-line")
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .px(px(6.0))
        .child(time(Box::new(move || ends_start().0)))
        .child(
            view()
                .flex_1()
                .h(px(TIMELINE_HEIGHT))
                .justify_center()
                .on_layout(move |b: &Bounds<Points>| width.set(b.size.width.0))
                .child(
                    view()
                        .h(px(4.0))
                        .rounded(px(2.0))
                        .bg(tint(WHITE, RESTING_ALPHA * 2))
                        .child(
                            view()
                                .h_full()
                                .rounded(px(2.0))
                                .w(move || percentage(fraction_w()))
                                .bg(accent),
                        ),
                )
                .child(
                    // The playing place (catch-up: draggable).
                    view()
                        .absolute()
                        .top(px((TIMELINE_HEIGHT - 12.0) / 2.0))
                        .left(move || percentage(fraction_left()))
                        .ml(px(-6.0))
                        .w(px(12.0))
                        .h(px(12.0))
                        .rounded(px(6.0))
                        .bg(rgb(WHITE))
                        .opacity(move || if catch_up_dot() { 1.0_f32 } else { 0.0 }),
                )
                // On top, for presses and drags along the whole line.
                .child(
                    view()
                        .test_id("play-bar-seek")
                        .role(AccessibilityRole::Adjustable)
                        .label(move || {
                            let (a, b) = ends_label();
                            format!("{} · {a} / {b}", tr("Playback position"))
                        })
                        .accessibility_actions(vec![
                            nsh_core::AccessibilityActionDef {
                                name: "increment".into(),
                                label: None,
                            },
                            nsh_core::AccessibilityActionDef {
                                name: "decrement".into(),
                                label: None,
                            },
                        ])
                        .on_accessibility_action(move |action: &str| match action {
                            "increment" => seek_timeline(true),
                            "decrement" => seek_timeline(false),
                            _ => {}
                        })
                        .disabled(move || !catch_up_disabled())
                        .accessibility_state(move || AccessibilityState {
                            selected: super::focused(store, Control::Timeline),
                            ..Default::default()
                        })
                        .border(px(2.0))
                        .border_color(move || {
                            kit.with_theme(|t| {
                                tint(
                                    t.accent.light,
                                    if super::focused(store, Control::Timeline) {
                                        255
                                    } else {
                                        0
                                    },
                                )
                            })
                        })
                        .absolute()
                        .inset_0()
                        .hit_slop(EdgeInsets {
                            top: px(touch_slop),
                            bottom: px(touch_slop),
                            left: px(0.0),
                            right: px(0.0),
                        })
                        .rounded(px(RADIUS))
                        .on_touch(seek),
                ),
        )
        .child(time(Box::new(move || ends_end().1)))
}

/// Where a press `x` points into a progress bar `width` points wide seeks
/// to, in seconds into a program `length` seconds long, no further than
/// `limit` (what the archive holds so far).
fn seek_target(x: f32, width: f32, length: i32, limit: i32) -> i32 {
    // A NaN width seeks nowhere too.
    if width.is_nan() || width <= 0.0 || length <= 0 {
        return 0;
    }
    let fraction = (x / width).clamp(0.0, 1.0);
    ((fraction * length as f32).round() as i32).clamp(0, limit.clamp(0, length))
}

#[cfg(test)]
mod tests {
    use super::seek_target;

    #[test]
    fn a_press_on_the_progress_bar_seeks_within_the_archive() {
        // A 60-minute program, 600 px wide.
        assert_eq!(seek_target(300.0, 600.0, 3_600, 3_600), 1_800);
        assert_eq!(seek_target(-20.0, 600.0, 3_600, 3_600), 0);
        assert_eq!(seek_target(900.0, 600.0, 3_600, 3_600), 3_600);
        // Still airing: no further than what aired.
        assert_eq!(seek_target(540.0, 600.0, 3_600, 1_200), 1_200);
        // Nothing laid out yet, or no length.
        assert_eq!(seek_target(10.0, 0.0, 3_600, 3_600), 0);
        assert_eq!(seek_target(10.0, 600.0, 0, 0), 0);
    }
}
