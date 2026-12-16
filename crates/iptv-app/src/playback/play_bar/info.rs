//! Compact single-line program metadata above the transport controls. A
//! game (Sports) shows its matchup as the title.

use iptv_core::guide::Listing;
use iptv_presentation::tracks::fps_label;
use nsh_core::platform::Idiom;
use nsh_core::prelude::*;

use crate::kit::fonts::{
    OSD_BADGE, OSD_COMPACT_DETAIL, OSD_COMPACT_TITLE, OSD_COMPACT_TV_TITLE, OSD_DETAIL, SANS,
    fit_text_size, unscaled_text_width,
};
use crate::kit::i18n::tr;
use crate::kit::scale::font_px;
use crate::stores::play_bar::PlayBarStore;
use crate::theme::{RADIUS, RESTING_ALPHA, TEXT_SECONDARY_ALPHA};
use crate::wiring::schedule_clock::clock;
use crate::{Playback, tint};
use iptv_presentation::sports::{
    looks_scored,
    watching::{GameOnScreen, Sure},
};

use super::{WHITE, progress};

/// Estimated single-line header height including vertical padding.
pub(super) const ESTIMATED_HEIGHT: f32 = 30.0;
const LIVE_BG: u32 = 0xA93D42;
/// Minimum viewport width to show the "Next" preview.
const NEXT_MIN_WIDTH: f32 = 720.0;
/// Minimum viewport width to show secondary stream quality badges (resolution, fps).
const QUALITY_MIN_WIDTH: f32 = 480.0;

#[derive(Clone, PartialEq, Eq)]
struct ProgramInfo {
    channel: String,
    channel_number: Option<u32>,
    title: String,
    next: Option<(String, String)>,
}

fn program_info(
    store: PlayBarStore,
    game: Option<&GameOnScreen>,
    compact: bool,
) -> Option<ProgramInfo> {
    let hooks = store.hooks();
    if (hooks.on_demand_active)() || (hooks.playing_channel)().is_none() {
        return None;
    }
    let (channel, program) = progress::program(store);
    let catalog = (hooks.catalog)();
    let replay = (hooks.replay_labels)();
    let privacy = (hooks.score_privacy)();
    let channel_label = game
        .map(|game| game.channel.as_str())
        .or_else(|| replay.as_ref().map(|replay| replay.channel.as_str()));
    let next = if (hooks.playback_kind)() == Playback::Live {
        let next = catalog.program_at(channel, program.end);
        match catalog.listing(channel, next) {
            Some(Listing::Title(title) | Listing::Live(title))
                if next.start >= program.end
                    && !title.trim().is_empty()
                    && privacy.playback_title_visible(&title) =>
            {
                Some((clock(next.start), title))
            }
            _ => None,
        }
    } else {
        None
    };
    let number = (hooks.channel_number)(channel);
    let name = (hooks.channel_name)(channel);
    let (channel_number, display_channel) = if compact && number.is_some() {
        (number, compact_channel_name(name, privacy))
    } else if channel_label.is_some() {
        (
            None,
            crate::kit::listing_labels::playback_channel(number, &name, channel_label, privacy),
        )
    } else {
        (
            None,
            crate::kit::listing_labels::channel_label(&name, number, privacy),
        )
    };
    Some(ProgramInfo {
        channel_number,
        channel: display_channel,
        title: game.map_or_else(
            || {
                let listing = (hooks.playback_kind)().listing(&*catalog, channel, program);
                match &replay {
                    Some(replay) => replay.listing(listing),
                    None => {
                        crate::kit::listing_labels::listing_with_privacy(listing, false, privacy)
                    }
                }
            },
            |game| game.title.clone(),
        ),
        next,
    })
}

pub(super) fn header(store: PlayBarStore) -> impl IntoElement {
    let hooks = store.hooks();
    // A game (Sports): the matchup is the title, and a channel nobody
    // verified shows a grey NOT VERIFIED in LIVE's place.
    let game_hook = hooks.game.clone();
    let game = computed(move || game_hook());
    let compact_game = move || crate::kit::layout::sports_agenda() && game.with(Option::is_some);
    let program = computed(move || {
        let compact = compact_game();
        game.with(|game| program_info(store, game.as_ref(), compact))
    });
    let compact_matchup = move || {
        compact_game() && game.with(|game| game.as_ref().is_some_and(|game| game.matchup.is_some()))
    };
    let title_width = signal(0.0_f32);
    let number = computed(move || {
        program.with(|program| program.as_ref()?.channel_number.map(|n| n.to_string()))
    });
    let has_channel_name =
        move || program.with(|p| p.as_ref().is_some_and(|p| !p.channel.is_empty()));
    let unsure = move || game.with(|g| g.as_ref().is_some_and(|g| g.sure == Sure::Unsure));
    let next = computed(move || program.with(|p| p.as_ref().and_then(|p| p.next.clone())));
    let video_size_a = hooks.video_size.clone();
    let video_size_b = hooks.video_size.clone();
    let stream_fps = hooks.stream_fps.clone();
    let fps = computed(move || fps_label(stream_fps()));
    let is_paused_live = hooks.is_paused.clone();
    let playback_kind = hooks.playback_kind.clone();
    let live = move || !is_paused_live() && playback_kind() == Playback::Live;
    let is_paused_badge = hooks.is_paused.clone();
    let show_paused_verification = {
        let is_paused_badge = is_paused_badge.clone();
        move || is_paused_badge() && unsure() && program.with(Option::is_some)
    };
    let show_quality = move || {
        let width = crate::kit::viewport::size().width.0;
        let minimum = if compact_game() {
            crate::kit::scale::text_room(QUALITY_MIN_WIDTH)
        } else {
            QUALITY_MIN_WIDTH
        };
        width >= minimum && !crate::kit::scale::phone()
    };
    let show_next = move || {
        next.with(Option::is_some) && crate::kit::viewport::size().width.0 >= NEXT_MIN_WIDTH
    };
    let on_demand_title_a = hooks.on_demand_title.clone();
    let has_title = move || {
        on_demand_title_a()
            .or_else(|| program.with(|p| p.as_ref().map(|p| p.title.clone())))
            .is_some_and(|title| !title.trim().is_empty())
    };
    let on_demand_title_b = hooks.on_demand_title.clone();
    let on_demand_active = hooks.on_demand_active.clone();
    let playing_channel = hooks.playing_channel.clone();
    let channel_name = hooks.channel_name.clone();
    let score_privacy = hooks.score_privacy.clone();
    let title_size = if idiom() == Idiom::Tv {
        OSD_COMPACT_TV_TITLE
    } else {
        OSD_COMPACT_TITLE
    };
    let detail_size = if idiom() == Idiom::Tv {
        OSD_DETAIL
    } else {
        OSD_COMPACT_DETAIL
    };
    let secondary = tint(WHITE, TEXT_SECONDARY_ALPHA);
    let full_title = move || {
        on_demand_title_b()
            .or_else(|| program.with(|p| p.as_ref().map(|p| p.title.clone())))
            .filter(|title| !title.trim().is_empty())
            .or_else(|| {
                (!on_demand_active() && program.with(Option::is_none))
                    .then(|| {
                        playing_channel().map(|ch| {
                            crate::kit::listing_labels::channel_label(
                                &channel_name(ch),
                                None,
                                score_privacy(),
                            )
                        })
                    })
                    .flatten()
            })
            .unwrap_or_default()
    };
    let accessible_title = full_title.clone();
    let measure = move || unscaled_text_width(title_size, SANS, 700);
    let fitted_title = computed(move || {
        if compact_matchup() {
            let width = title_width.get();
            let measure = measure();
            return game.with(|game| {
                game.as_ref()
                    .and_then(|game| game.matchup.as_ref())
                    .map_or_else(&full_title, |matchup| {
                        matchup.compact_title(|text| measure(text) <= width)
                    })
            });
        }
        full_title()
    });
    let next_label = move || {
        text(move || {
            next.with(|p| {
                p.as_ref().map_or_else(String::new, |(time, title)| {
                    format!("{} {time} · {title}", tr("Next"))
                })
            })
        })
        .test_id("bar-next")
        .role(AccessibilityRole::Text)
        .number_of_lines(1)
        .text_right()
        .text_size(px(detail_size))
        .text_color(secondary)
    };
    let row = view()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .px(px(4.0))
        .py(px(1.0))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(when(
                    move || number.with(Option::is_some),
                    move || {
                        text(move || number.get().unwrap_or_default())
                            .test_id("bar-channel-number")
                            .flex_shrink_0()
                            .text_size(px(detail_size))
                            .text_color(secondary)
                    },
                ))
                .child(when(has_channel_name, move || {
                    text(move || {
                        program.with(|p| p.as_ref().map_or_else(String::new, |p| p.channel.clone()))
                    })
                    .test_id("bar-channel-name")
                    .flex_shrink(2.0)
                    .min_w(px(0.0))
                    .max_w(percentage(0.35))
                    .number_of_lines(1)
                    .text_size(px(detail_size))
                    .text_color(secondary)
                }))
                .child(when(
                    move || program.with(Option::is_some) && has_title(),
                    move || {
                        text("·")
                            .flex_shrink_0()
                            .text_size(px(detail_size))
                            .text_color(secondary)
                    },
                ))
                .child(
                    text(move || fitted_title.get())
                        .test_id("bar-title")
                        .label(accessible_title)
                        .min_w(px(0.0))
                        .flex_shrink(1.0)
                        .style_when(compact_matchup, |style| style.flex_1())
                        .on_layout(move |bounds: &Bounds<Points>| {
                            title_width.set(bounds.size.width.0)
                        })
                        .number_of_lines(1)
                        .font_family(SANS)
                        .text_overflow(move || {
                            if compact_matchup() {
                                nsh_core::EllipsizeMode::Clip
                            } else {
                                nsh_core::EllipsizeMode::default()
                            }
                        })
                        .text_size(move || {
                            if compact_matchup() {
                                fitted_title.with(|text| {
                                    fit_text_size(
                                        font_px(title_size),
                                        text,
                                        title_width.get(),
                                        measure(),
                                    )
                                })
                            } else {
                                px(title_size)
                            }
                        })
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(WHITE)),
                )
                .child(when(
                    move || program.with(Option::is_some),
                    move || {
                        let is_paused_badge = is_paused_badge.clone();
                        let live_a = live.clone();
                        let live_b = live.clone();
                        badge(
                            move || {
                                let label = if is_paused_badge() {
                                    tr("PAUSED")
                                } else if live_a() && unsure() {
                                    tr("NOT VERIFIED")
                                } else if live_a() {
                                    tr("LIVE")
                                } else {
                                    tr("CATCH-UP")
                                };
                                label.to_owned()
                            },
                            move || {
                                if live_b() && !unsure() {
                                    rgb(LIVE_BG)
                                } else {
                                    quality_bg()
                                }
                            },
                        )
                    },
                ))
                .child(when(show_paused_verification, move || {
                    badge(|| tr("NOT VERIFIED").to_owned(), quality_bg)
                }))
                .child(when(
                    move || show_quality() && video_size_a().is_some(),
                    move || {
                        let video_size_b = video_size_b.clone();
                        badge(
                            move || {
                                video_size_b()
                                    .map(|(_, h)| format!("{h}p"))
                                    .unwrap_or_default()
                            },
                            quality_bg,
                        )
                    },
                ))
                .child(when(
                    move || show_quality() && fps.with(Option::is_some),
                    move || {
                        text(move || fps.get().unwrap_or_default())
                            .flex_shrink_0()
                            .text_size(px(OSD_BADGE))
                            .text_color(secondary)
                    },
                )),
        )
        .child(when(
            move || !compact_game() && show_next(),
            move || {
                next_label()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .max_w(percentage(0.28))
            },
        ));
    view().flex_col().child(row).child(when(
        move || compact_game() && show_next(),
        move || next_label().px(px(4.0)),
    ))
}

fn quality_bg() -> Rgba {
    tint(WHITE, RESTING_ALPHA * 3)
}

fn badge(
    label: impl Fn() -> String + 'static,
    bg: impl Fn() -> Rgba + 'static,
) -> impl IntoElement {
    text(label)
        .flex_shrink_0()
        .px(px(5.0))
        .py(px(1.0))
        .rounded(px(RADIUS))
        .text_size(px(OSD_BADGE))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(WHITE))
        .bg(bg)
}

/// The compact bar has room for a channel name only when it gives nothing
/// away: a scored name is blanked whenever scores are hidden.
fn compact_channel_name(name: String, privacy: crate::kit::listing_labels::ScorePrivacy) -> String {
    if privacy.hides_history() && looks_scored(&name) {
        String::new()
    } else {
        name
    }
}

#[cfg(test)]
mod compact_name_tests {
    use super::compact_channel_name;
    use crate::kit::listing_labels::ScorePrivacy;

    #[test]
    fn a_scored_channel_name_is_blanked_whenever_scores_are_hidden() {
        let scored = "Local Sports 24-17";
        for hidden in [ScorePrivacy::HiddenHistory, ScorePrivacy::HiddenPlayback] {
            assert_eq!(
                compact_channel_name(scored.into(), hidden),
                "",
                "{hidden:?}"
            );
        }
        assert_eq!(
            compact_channel_name(scored.into(), ScorePrivacy::Visible),
            scored
        );
        for privacy in [
            ScorePrivacy::Visible,
            ScorePrivacy::HiddenHistory,
            ScorePrivacy::HiddenPlayback,
        ] {
            assert_eq!(
                compact_channel_name("Local Sports 5".into(), privacy),
                "Local Sports 5"
            );
        }
    }
}
