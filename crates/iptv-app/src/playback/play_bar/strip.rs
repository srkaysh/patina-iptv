//! The recently watched strip (#770) in the play bar's place: TV Guide,
//! the live channels watched before this one, each a logo over its name
//! (without a logo, its number, whether or not numbers show), and Clear,
//! scrolled sideways
//! (`iptv_presentation::play_bar::strip`). A TV's Long OK over live video
//! opens it, as does the play bar's Live games; the remote moves along it
//! and OK acts on its focus. A press (a screen reader's) acts as OK on
//! that item. While a game is live (Sports), the Sports hub and the live
//! games come first, under a line that counts the live games no channel
//! of the viewer's lists.

use iptv_core::sports::leagues::GameNoun;
use iptv_presentation::play_bar::strip::{Item, Row, clear_enabled};
use nsh_core::EllipsizeMode;
use nsh_core::prelude::*;

use super::{BAR_BOTTOM_MARGIN, PANEL_ALPHA, PANEL_PAD_Y, PANEL_PADDING, WHITE, bar_margin};
use crate::kit::content_image::no_logo;
use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::{
    OSD_COMPACT_DETAIL, SANS, fit_text_size, roboto_font, unscaled_text_width,
};
use crate::kit::i18n::{tr, trf};
use crate::kit::scale::{font_px, tv_hint_size};
use crate::kit::ui_kit::icons::{self, Icon};
use crate::stores::play_bar::{PlayBarCommand, PlayBarStore};
use crate::theme::{
    RADIUS, RADIUS_LARGE, RESTING_ALPHA, TEXT_DISABLED_ALPHA, TEXT_SECONDARY_ALPHA,
};
use crate::tint;
use iptv_presentation::sports::watching::{LiveGame, LiveGames, Sure};

/// An item's size: its logo (or icon) over one line of its name.
const TILE_WIDTH: f32 = 112.0;
/// Clear: its icon alone.
const CLEAR_WIDTH: f32 = 64.0;
const LOGO_HEIGHT: f32 = 48.0;
const ICON_SIZE: f32 = 28.0;
const TILE_PADDING: f32 = 6.0;
const TILE_GAP: f32 = 8.0;
const NAME_GAP: f32 = 2.0;
/// The name's line at the default text size; larger text (the app's text
/// size, the system's font scale) grows it, and the tile with it.
const NAME_HEIGHT: f32 = 20.0;

fn name_height() -> f32 {
    crate::kit::scale::text_room(NAME_HEIGHT).ceil()
}

/// A tile's height (reactive): the logo, the name's line, padding.
fn tile_height() -> f32 {
    TILE_PADDING * 2.0 + LOGO_HEIGHT + NAME_GAP + name_height()
}

/// The strip at the bottom of the video, where the bar shows.
pub(super) fn strip(store: PlayBarStore, kit: Kit, touch: TouchHook) -> impl IntoElement {
    // Hidden, the strip is unmounted: forget its height, as the bar's.
    cleanup(move || {
        store.clear_size_if_live();
    });
    let entries = computed(move || store.strip_entries());
    let games = computed(move || store.strip_games());
    let height = move || {
        if games.with(|games| games.as_ref().is_some_and(|games| !games.games.is_empty())) {
            tile_height() + name_height()
        } else {
            tile_height()
        }
    };
    let row = computed(move || store.strip_row());
    let focus = computed(move || row.with(|row| store.strip_index(row)));
    let focused_channel = computed(move || {
        let game_index = focus.get()?.checked_sub(1)?;
        games.with(|games| games.as_ref()?.games.get(game_index).map(game_channel_name))
    });
    let handle = element_ref();
    let offset = signal(0.0_f32);
    let width = signal(0.0_f32);
    // Keeps the remote's item in view.
    effect(move || {
        let Some(at) = focus.get() else {
            return;
        };
        let viewport = width.get();
        if viewport <= 0.0 {
            return;
        }
        let left = at as f32 * (TILE_WIDTH + TILE_GAP);
        let right = left + TILE_WIDTH;
        let now = offset.get_untracked();
        let to = if left < now {
            left
        } else if right > now + viewport {
            right - viewport
        } else {
            return;
        };
        offset.set(to);
        handle.scroll_to(Point::new(px(to), px(0.0)), false);
    });
    let focused = move |at: usize| focus.get() == Some(at);
    let panel = move || kit.with_theme(|t| tint(t.background.panel, PANEL_ALPHA));
    view()
        .absolute()
        .left(px(0.0))
        .right(px(0.0))
        .bottom(px(0.0))
        .px(move || px(bar_margin()))
        .pb_safe_area_plus(px(BAR_BOTTOM_MARGIN))
        .on_layout(move |b: &Bounds<Points>| {
            store.set_size(Some(b.size));
        })
        .pointer_events(PointerEvents::BoxNone)
        .child(
            view()
                .test_id("recent-strip")
                .px(px(PANEL_PADDING))
                .py(px(PANEL_PAD_Y * 2.0))
                .rounded(px(RADIUS_LARGE))
                .bg(panel)
                .child(when(
                    move || games.with(Option::is_some),
                    move || {
                        view()
                            .flex_row()
                            .gap(px(TILE_GAP))
                            .pb(px(PANEL_PAD_Y))
                            .child(
                                text(move || {
                                    let available = width.get();
                                    let channel_focused = focused_channel.with(Option::is_some);
                                    games.with(|games| {
                                        heading_summary(games.as_ref(), available, channel_focused)
                                    })
                                })
                                .test_id("recent-strip-games-summary")
                                .flex_shrink_0()
                                .max_w(percentage(1.0))
                                .text_size(move || tv_hint_size(px(OSD_COMPACT_DETAIL)))
                                .text_color(tint(WHITE, TEXT_SECONDARY_ALPHA)),
                            )
                            .child(when(
                                move || focused_channel.with(Option::is_some),
                                move || {
                                    text(move || focused_channel.get().unwrap_or_default())
                                        .test_id("recent-strip-focused-channel")
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .number_of_lines(1)
                                        .text_overflow(EllipsizeMode::Middle)
                                        .text_right()
                                        .text_size(move || tv_hint_size(px(OSD_COMPACT_DETAIL)))
                                        .text_color(rgb(WHITE))
                                },
                            ))
                    },
                ))
                .child(
                    scroll()
                        .horizontal()
                        .element_ref(&handle)
                        .label(move || tr("Recently watched"))
                        .optional_accessibility_description(move || {
                            games.with(|games| {
                                games
                                    .as_ref()
                                    .map(|games| SharedString::from(summary(Some(games))))
                            })
                        })
                        .h(move || px(height()))
                        .on_layout(move |b: &Bounds<Points>| width.set(b.size.width.0))
                        .on_scroll(move |e: &ScrollEvent| offset.set(e.offset.x.0))
                        .child(
                            view()
                                .h_full()
                                .flex_row()
                                .gap(px(TILE_GAP))
                                .child(when(
                                    move || row.with(|row| row.hub),
                                    move || hub(store, kit, touch, move || focused(0)),
                                ))
                                .child(each(
                                    move || {
                                        games.with(|games| {
                                            games
                                                .as_ref()
                                                .map_or_else(Vec::new, |g| g.games.clone())
                                        })
                                    },
                                    |game| game.event.clone(),
                                    move |game, index| {
                                        game_tile(store, kit, touch, game, move || {
                                            focused(index.get() + 1)
                                        })
                                    },
                                ))
                                .child(guide(store, kit, touch, move || {
                                    row.with(|row| focused(row.guide_at()))
                                }))
                                .child(each(
                                    move || entries.get(),
                                    |(_, key)| key.clone(),
                                    move |entry, index| {
                                        channel(store, kit, touch, entry, move || {
                                            row.with(|row| {
                                                focused(row.guide_at() + index.get() + 1)
                                            })
                                        })
                                    },
                                ))
                                .child(clear(store, kit, touch, row, move || {
                                    row.with(|row| focused(row.guide_at() + row.keys.len() + 1))
                                })),
                        ),
                ),
        )
}

/// A tile's frame: focus ring, resting fill, a press acting on `item`.
fn tile(
    store: PlayBarStore,
    kit: Kit,
    touch: TouchHook,
    item: impl Fn() -> Item + 'static,
    focused: impl Fn() -> bool + Copy + 'static,
    width: f32,
) -> View {
    view()
        .role(AccessibilityRole::Button)
        .accessibility_state(move || AccessibilityState {
            selected: focused(),
            ..Default::default()
        })
        .flex_shrink_0()
        .w(px(width))
        .h_full()
        .p(px(TILE_PADDING))
        .gap(px(NAME_GAP))
        .rounded(px(RADIUS))
        .border(px(2.0))
        .border_color(move || {
            kit.with_theme(|t| tint(t.accent.light, if focused() { 255 } else { 0 }))
        })
        .bg(tint(WHITE, RESTING_ALPHA))
        .items_center()
        .on_press(move || {
            touch.notify();
            store.command(PlayBarCommand::PickStrip(Some(item())));
        })
}

/// The tile's upper part: a logo, a number or an icon, centred.
fn picture() -> View {
    view()
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .rounded(px(RADIUS))
        .items_center()
        .justify_center()
}

fn name(text_of: impl Fn() -> String + 'static) -> Text {
    text(text_of)
        .w_full()
        .h(move || px(name_height()))
        .number_of_lines(1)
        .text_center()
        .text_size(px(OSD_COMPACT_DETAIL))
        .text_color(rgb(WHITE))
}

fn guide(
    store: PlayBarStore,
    kit: Kit,
    touch: TouchHook,
    focused: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    tile(store, kit, touch, || Item::Guide, focused, TILE_WIDTH)
        .test_id("recent-strip-guide")
        .label(move || tr("TV guide"))
        .child(
            picture().child(
                svg(move || icons::src(Icon::Guide))
                    .size(px(ICON_SIZE))
                    .text_color(rgb(WHITE)),
            ),
        )
        .child(name(move || tr("TV guide").to_owned()))
}

fn channel(
    store: PlayBarStore,
    kit: Kit,
    touch: TouchHook,
    entry: ReadSignal<(usize, String)>,
    focused: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let hooks = store.hooks();
    let channel = move || entry.with(|(channel, _)| *channel);
    let number = hooks.tile_number.clone();
    let number = computed(move || number(channel()));
    let channel_name = hooks.channel_name.clone();
    let label_number = hooks.channel_number.clone();
    let score_privacy = hooks.score_privacy.clone();
    let safe_title = computed(move || {
        let title = channel_name(channel());
        if let Some(label) = crate::kit::listing_labels::history_channel_label(
            &title,
            Some(number.get()),
            score_privacy(),
        ) {
            return (label, true);
        }
        (title, false)
    });
    let catalog = hooks.catalog.clone();
    let logo = computed(move || crate::kit::content_image::channel_logo(&*catalog(), channel()));
    tile(
        store,
        kit,
        touch,
        move || Item::Channel(entry.with(|(_, key)| key.clone())),
        focused,
        TILE_WIDTH,
    )
    .test_id("recent-strip-channel")
    .label(move || {
        safe_title.with(|(title, masked)| {
            crate::kit::listing_labels::numbered(
                (!*masked).then(|| label_number(channel())).flatten(),
                title,
            )
        })
    })
    .child(
        // A channel without a logo shows its number in the logo's place,
        // whether or not channel numbers show beside names
        // (`guide.show_channel_numbers`), so the tiles keep one shape and
        // tell apart channels that have no picture.
        picture()
            .child(when(
                move || logo.with(Option::is_some),
                move || {
                    image(crate::kit::content_image::source(move || {
                        logo.get().unwrap_or_else(no_logo)
                    }))
                    .w_full()
                    .h_full()
                    .object_fit(ResizeMode::Contain)
                },
            ))
            .child(when(
                move || logo.with(Option::is_none),
                move || {
                    text(move || number.get().to_string())
                        .text_size(px(OSD_COMPACT_DETAIL + 8.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(tint(WHITE, TEXT_SECONDARY_ALPHA))
                },
            )),
    )
    .child(
        name(move || {
            // The browser renderer only supports tail ellipsis. A logo
            // occupies the number's usual place, so lead with the number.
            let lead_number = crate::host::REMOTE_ONLY && logo.with(Option::is_some);
            safe_title.with(|(title, masked)| {
                crate::kit::listing_labels::numbered(
                    (lead_number && !*masked).then(|| number.get()),
                    title,
                )
            })
        })
        .text_overflow(EllipsizeMode::Middle),
    )
}

/// The live games section's line: what it holds, and how many live games
/// no channel of the viewer's lists. Scores never show.
fn summary(games: Option<&LiveGames>) -> String {
    let elsewhere = games.map_or(0, |games| games.elsewhere);
    if elsewhere == 0 {
        tr("Live games, then recently watched").to_owned()
    } else {
        format!(
            "{} · {}",
            tr("Live games, then recently watched"),
            crate::kit::sports_words::unavailable_live_count(
                games.map(|games| games.elsewhere_noun).unwrap_or_default(),
                elsewhere,
            )
        )
    }
}

/// Use the short count when the full summary crowds the strip header.
fn heading_summary(games: Option<&LiveGames>, available: f32, channel_focused: bool) -> String {
    let full = summary(games);
    let elsewhere = games.map_or(0, |games| games.elsewhere);
    if elsewhere == 0 || available <= 0.0 {
        return full;
    }
    let size = tv_hint_size(px(OSD_COMPACT_DETAIL)).0 * font_scale();
    // Leave room for the ellipsis and a character on either side.
    let channel_room = if channel_focused {
        TILE_GAP + 3.0 * size
    } else {
        0.0
    };
    if measure_text(&roboto_font(size), &full).0.ceil() + channel_room <= available {
        return full;
    }
    short_unavailable_count(
        games.map(|games| games.elsewhere_noun).unwrap_or_default(),
        elsewhere,
    )
}

fn short_unavailable_count(noun: GameNoun, count: usize) -> String {
    trf(
        match noun {
            GameNoun::Game => {
                "{count, plural, one {# more not on your channels} other {# more not on your channels}}"
            }
            GameNoun::Match => {
                "{count, plural, one {# more match not on your channels} other {# more matches not on your channels}}"
            }
        },
        &[("count", count.into())],
    )
}

/// The Sports hub, first in the live games section.
fn hub(
    store: PlayBarStore,
    kit: Kit,
    touch: TouchHook,
    focused: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    tile(store, kit, touch, || Item::Hub, focused, TILE_WIDTH)
        .test_id("recent-strip-hub")
        .label(move || tr("Sports hub"))
        .child(
            picture().child(
                svg(move || icons::rail(iptv_presentation::browse::RailItem::Sports))
                    .size(px(ICON_SIZE))
                    .text_color(rgb(WHITE)),
            ),
        )
        .child(name(move || tr("Sports hub").to_owned()))
}

/// What a game's tile says under its teams: playing, unverified, the
/// viewer's team, or live.
fn game_status(game: &LiveGame) -> &'static str {
    if game.playing {
        tr("Playing")
    } else if game.sure == Sure::Unsure {
        tr("Not verified")
    } else if game.mine {
        tr("Your team")
    } else {
        tr("Live")
    }
}

/// A live game: the teams' marks, its status, and the channel (an
/// unverified one with a question mark). The channel's name shows a score
/// only as `score_privacy` allows.
fn game_tile(
    store: PlayBarStore,
    kit: Kit,
    touch: TouchHook,
    game: ReadSignal<LiveGame>,
    focused: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    const TITLE_SIZE: f32 = OSD_COMPACT_DETAIL + 2.0;
    let width = signal(0.0_f32);
    let measure = move || unscaled_text_width(TITLE_SIZE, SANS, 700);
    let matchup = computed(move || {
        let width = width.get();
        let measure = measure();
        game.with(|game| {
            game.matchup.as_ref().map_or_else(
                || game.title.clone(),
                |matchup| {
                    matchup.tile_title(|text| {
                        width <= 0.0 || text.lines().all(|line| measure(line) <= width)
                    })
                },
            )
        })
    });
    tile(
        store,
        kit,
        touch,
        move || Item::Game(game.with(|game| game.event.0.clone())),
        focused,
        TILE_WIDTH,
    )
    .test_id("recent-strip-game")
    .label(move || game.with(game_label))
    .child(
        picture()
            .gap(px(2.0))
            .child(
                text(move || matchup.get())
                    .test_id("recent-strip-game-matchup")
                    .w_full()
                    .on_layout(move |bounds: &Bounds<Points>| width.set(bounds.size.width.0))
                    .number_of_lines(2)
                    .text_overflow(EllipsizeMode::Clip)
                    .text_center()
                    .font_family(SANS)
                    .text_size(move || {
                        matchup.with(|text| {
                            fit_text_size(font_px(TITLE_SIZE), text, width.get(), measure())
                        })
                    })
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(WHITE)),
            )
            .child(
                text(move || game.with(game_status).to_owned())
                    .number_of_lines(1)
                    .text_size(px(OSD_COMPACT_DETAIL))
                    .text_color(move || {
                        if game.with(|game| game.playing) {
                            kit.with_theme(|t| rgb(t.accent.light))
                        } else {
                            tint(WHITE, TEXT_SECONDARY_ALPHA)
                        }
                    }),
            ),
    )
    .child(name(move || game.with(game_channel_name)).text_overflow(EllipsizeMode::Middle))
}

fn game_channel_name(game: &LiveGame) -> String {
    if game.sure == Sure::Unsure {
        format!("{}?", game.channel)
    } else {
        game.channel.clone()
    }
}

/// A game tile for a screen reader: "Northport versus Lake City, Live,
/// Local B, Playing".
fn game_label(game: &LiveGame) -> String {
    let mut facts = vec![
        game.spoken_title.clone(),
        tr("Live").to_owned(),
        game.channel.clone(),
    ];
    match game.sure {
        Sure::Verified => {}
        Sure::Confirmed => facts.push(crate::kit::sports_words::channel_confirmed().to_owned()),
        Sure::Unsure => facts.push(tr("Not verified").to_owned()),
    }
    if game.playing {
        facts.push(tr("Playing").to_owned());
    }
    facts.join(", ")
}

/// Clear: an icon with its name for screen readers; with nothing left to
/// clear, it shows dimmed and the remote passes it by.
fn clear(
    store: PlayBarStore,
    kit: Kit,
    touch: TouchHook,
    row: Memo<Row>,
    focused: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let enabled = move || row.with(clear_enabled);
    tile(store, kit, touch, || Item::Clear, focused, CLEAR_WIDTH)
        .test_id("recent-strip-clear")
        .label(move || tr("Clear recently watched"))
        .disabled(move || !enabled())
        .justify_center()
        .child(
            svg(move || icons::src(Icon::Trash))
                .size(px(ICON_SIZE))
                .text_color(move || {
                    tint(WHITE, if enabled() { 0xFF } else { TEXT_DISABLED_ALPHA })
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kit::i18n::in_language;

    #[test]
    fn strip_counts_use_the_shared_noun_in_both_widths_and_locales() {
        for (language, noun, full, short) in [
            (
                "en",
                GameNoun::Game,
                "Live games, then recently watched · 2 more live games aren't on your channels",
                "2 more not on your channels",
            ),
            (
                "en",
                GameNoun::Match,
                "Live games, then recently watched · 2 more live matches aren't on your channels",
                "2 more matches not on your channels",
            ),
            (
                "fr",
                GameNoun::Game,
                "Matchs en direct, puis Regardés récemment · 2 autres matchs en direct ne sont pas disponibles sur vos chaînes",
                "2 autres matchs absents de vos chaînes",
            ),
            (
                "fr",
                GameNoun::Match,
                "Matchs en direct, puis Regardés récemment · 2 autres matchs en direct ne sont pas disponibles sur vos chaînes",
                "2 autres matchs absents de vos chaînes",
            ),
        ] {
            in_language(language, || {
                let games = LiveGames {
                    elsewhere: 2,
                    elsewhere_noun: noun,
                    ..LiveGames::default()
                };
                assert_eq!(summary(Some(&games)), full);
                assert_eq!(short_unavailable_count(noun, games.elsewhere), short);
            });
        }
    }
}
